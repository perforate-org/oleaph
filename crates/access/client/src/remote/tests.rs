use oleaph_storage::Sure as _;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;

use futures_util::FutureExt as _;
use oleaph_consensus::{
    Accepted, Duty, FastId, FastPath, GivenUp, Members, NodeId, Reads, Replicated, Route,
    Transaction, Wait, Witnessed,
};
use oleaph_graph::Partitions;
use oleaph_shard::{Applied, Epoch, Manifest, Missing, NamespaceId, Shard, ShardId, ShardState};
use oleaph_storage::{
    Abort, Command, Deadline, End, KeyValue, KvState, Outcome, Span, Stamp, Unreadable, Unsettled,
    Version, WriteBatch,
};
use std::sync::Mutex;

use super::Search;
use super::{AsOf, Look, Sight};
use super::{
    Ask, Call, Indexed, Indexing, Place, Progress, Query, Ranked, Ranking, Reply, Request, answer,
};
use super::{Chunk, ChunkName, MOST_CHUNK};
use super::{Known, Sliced, Slicing};
use super::{Moved, Moving};

/// How calls and replies are encoded.
mod wire;

/// A replica of the keys before `m`, or of every key, led by node 1 or
/// not.
#[derive(Debug)]
pub(crate) struct Fake {
    state: Mutex<ShardState>,
    route: Route,
    shard: Shard,
    /// The moment its next command applies at.
    clock: Mutex<Deadline>,
    /// How many commands apply before its clock moves on by one, if it
    /// does.
    moves: Mutex<Option<u64>>,
    /// How far it pledges.
    pledges: Mutex<Deadline>,
}

/// No transactions: a client builds its own.
#[derive(Debug)]
pub(crate) struct None_;

impl Transaction for None_ {
    fn get(&mut self, _key: &[u8]) -> oleaph_consensus::Result<Option<Vec<u8>>> {
        Ok(None)
    }

    fn range(
        &mut self,
        _start: Bound<&[u8]>,
        _end: Bound<&[u8]>,
    ) -> oleaph_consensus::Result<Vec<KeyValue>> {
        Ok(Vec::new())
    }

    fn put(&mut self, _key: impl Into<Vec<u8>>, _value: impl Into<Vec<u8>>) {}

    fn delete(&mut self, _key: impl Into<Vec<u8>>) {}

    async fn commit(self) -> oleaph_consensus::Result<Version> {
        Ok(Version::ZERO)
    }
}

fn left() -> Shard {
    let span = Span::new("", End::Before(b"m".to_vec())).unwrap();
    Shard::new(NamespaceId::DEFAULT, ShardId::new(5), span, Epoch::new(1))
}

impl Fake {
    fn new(route: Route) -> Self {
        Self::of(left(), route)
    }

    /// A replica of every key.
    fn whole(route: Route) -> Self {
        Self::of(Shard::whole(NamespaceId::DEFAULT, ShardId::new(5)), route)
    }

    pub(crate) fn of(shard: Shard, route: Route) -> Self {
        Self {
            state: Mutex::new(ShardState::new(shard.clone(), KvState::default())),
            route,
            shard,
            clock: Mutex::new(Deadline::new(0)),
            moves: Mutex::new(None),
            pledges: Mutex::new(Deadline::new(0)),
        }
    }

    /// Has it pledge up to `millis` from now on.
    fn pledge_up_to(&self, millis: u64) {
        *self.pledges.lock().unwrap() = Deadline::new(millis);
    }

    /// Has the commands from now on apply at `millis`.
    pub(crate) fn tick(&self, millis: u64) {
        *self.clock.lock().unwrap() = Deadline::new(millis);
    }

    /// Has the clock move on by one once `commands` applied from now on.
    fn move_on_after(&self, commands: u64) {
        *self.moves.lock().unwrap() = Some(commands);
    }

    /// Applies `command` as the next version.
    pub(crate) fn apply(&self, command: Command) -> Outcome {
        let applied = self.applied(command);
        let Applied::Data(outcome) = applied else {
            panic!("not applied: {applied:?}")
        };
        outcome
    }

    /// What `command` comes to as the next version, whether the shard holds
    /// its keys or not.
    fn applied(&self, command: Command) -> Applied {
        let mut state = self.state.lock().unwrap();
        let next = Version::new(state.kv().version().get().checked_add(1).unwrap());
        let mut moves = self.moves.lock().unwrap();
        let mut clock = self.clock.lock().unwrap();
        if *moves == Some(0) {
            *clock = clock.next();
        }
        *moves = moves.and_then(|left| left.checked_sub(1));
        let now = *clock;
        drop((clock, moves));
        state.apply_noting(next, now, command, |_| {}).sure()
    }

    fn leads(&self) -> oleaph_consensus::Result<()> {
        match self.route {
            Route::Here => Ok(()),
            Route::Leader(leader) => Err(oleaph_consensus::Error::NotLeader {
                leader: Some(leader),
            }),
            Route::Unknown | _ => Err(oleaph_consensus::Error::NotLeader { leader: None }),
        }
    }
}

impl Replicated for Fake {
    type Medium = oleaph_storage::Memory;
    type Txn<'replica> = None_;

    fn node(&self) -> NodeId {
        NodeId::new(1)
    }

    fn shard(&self) -> Shard {
        self.shard.clone()
    }

    const READS: Reads = Reads::Linearizable;

    fn route(&self) -> Route {
        self.route
    }

    fn duty(&self) -> Duty {
        Duty::Others
    }

    fn members(&self) -> Members {
        Members::new(BTreeSet::default(), BTreeMap::new(), 0)
    }

    async fn begin(&self) -> oleaph_consensus::Result<None_> {
        Ok(None_)
    }

    async fn read<R: Send>(
        &self,
        read: impl FnOnce(oleaph_shard::Reading<'_, oleaph_storage::Memory>) -> R + Send,
    ) -> oleaph_consensus::Result<R> {
        self.leads()?;
        Ok(read(oleaph_shard::Reading::from(
            &*self.state.lock().unwrap(),
        )))
    }

    async fn pledge(&self, moment: Deadline) -> oleaph_consensus::Result<Deadline> {
        self.leads()?;
        Ok(moment.min(*self.pledges.lock().unwrap()))
    }

    async fn propose(&self, command: Command) -> oleaph_consensus::Result<Outcome> {
        self.leads()?;
        match self.applied(command) {
            Applied::Data(outcome) => Ok(outcome),
            Applied::Misrouted(shard) => Err(oleaph_consensus::Error::Misrouted {
                shard: Box::new(shard),
            }),
            applied @ (Applied::Split(_) | Applied::Locked | _) => {
                panic!("not applied: {applied:?}")
            }
        }
    }
}

impl FastPath for Fake {
    /// Appended in term 1 at index 9 among nodes 1 to 3, if it may
    /// answer before it applied; applied otherwise.
    async fn accept(
        &self,
        _id: FastId,
        _given_up: GivenUp,
        batch: WriteBatch,
        wait: Wait,
    ) -> oleaph_consensus::Result<Accepted> {
        if wait == Wait::Appended {
            self.leads()?;
            return Ok(Accepted::Appended {
                term: 1,
                index: 9,
                voters: (1..=3).map(NodeId::new).collect(),
                needed: 3,
            });
        }
        Ok(Accepted::Applied(self.propose(Command::Kv(batch)).await?))
    }

    /// Recorded in the term of the write's gateway, by way of a test.
    async fn witness(&self, id: FastId, _batch: WriteBatch) -> oleaph_consensus::Result<Witnessed> {
        Ok(Witnessed::Recorded(id.gate()))
    }
}

fn put(key: &str, value: &str) -> Call {
    Call::Propose(Command::Kv(WriteBatch::new().put(key, value)))
}

fn ask(replica: &Fake, call: Call) -> Reply {
    answer(replica, call).now_or_never().unwrap()
}

#[test]
fn a_leader_writes_and_reads_at_the_version_asked() {
    let replica = Fake::new(Route::Here);
    assert_eq!(
        ask(&replica, put("a", "1")),
        Reply::Applied(Outcome::Committed(Version::new(1))),
        "first write"
    );
    assert_eq!(
        ask(&replica, put("a", "2")),
        Reply::Applied(Outcome::Committed(Version::new(2))),
        "second write"
    );
    assert_eq!(
        ask(&replica, Call::Begin),
        Reply::Begun {
            shard: left(),
            at: Version::new(2)
        },
        "begin"
    );
    let get = |at| Call::Get {
        at: Version::new(at),
        key: b"a".to_vec(),
    };
    assert_eq!(
        ask(&replica, get(1)),
        Reply::Value(Some(b"1".to_vec())),
        "old"
    );
    assert_eq!(
        ask(&replica, get(2)),
        Reply::Value(Some(b"2".to_vec())),
        "new"
    );
    assert_eq!(
        ask(&replica, get(3)),
        Reply::Refused(Abort::Unreadable(Unreadable::Ahead {
            at: Version::new(3),
            newest: Version::new(2)
        })),
        "not applied yet"
    );
    let scan = Call::Scan {
        at: Version::new(1),
        span: Span::new("", End::Before(b"b".to_vec())).unwrap(),
    };
    assert_eq!(
        ask(&replica, scan),
        Reply::Entries(vec![(b"a".to_vec(), b"1".to_vec())]),
        "scan"
    );
    let newest = Call::LatestRange(Span::new("", End::Before(b"b".to_vec())).unwrap());
    assert_eq!(
        ask(&replica, newest),
        Reply::Entries(vec![(b"a".to_vec(), b"2".to_vec())]),
        "the newest"
    );
    let parcel = |start: &str| Call::Parcel {
        at: Version::new(1),
        span: Span::new(start, End::Before(b"b".to_vec())).unwrap(),
    };
    let Reply::Parcel(Some(first)) = ask(&replica, parcel("")) else {
        panic!("a parcel");
    };
    let entries: Vec<_> = first
        .entries()
        .map(|(key, stored)| (key, stored.value()))
        .collect();
    assert_eq!(entries, vec![(&b"a"[..], &b"1"[..])], "the value then");
    assert_eq!(
        ask(&replica, parcel("a\0")),
        Reply::Parcel(None),
        "none after"
    );
    let digests =
        |start: &str| Call::Digests(Span::new(start, End::Before(b"b".to_vec())).unwrap());
    let now = Call::Parcel {
        at: Version::new(2),
        span: Span::new("", End::Before(b"b".to_vec())).unwrap(),
    };
    let Reply::Parcel(Some(now)) = ask(&replica, now) else {
        panic!("the parcel now");
    };
    assert_ne!(now.digest().unwrap(), first.digest().unwrap(), "it changed");
    assert_eq!(
        ask(&replica, digests("")),
        Reply::Digests(vec![now.digest().unwrap()]),
        "the parcel's digest as it is now"
    );
    assert_eq!(
        ask(&replica, digests("a\0")),
        Reply::Digests(Vec::new()),
        "none after"
    );
}

#[test]
fn a_leader_reads_a_sorted_set_as_it_is_now() {
    let replica = Fake::new(Route::Here);
    let _written = ask(&replica, put("a", "2"));
    let ranked = |ask| Call::LatestRanking(Ranking::new(oleaph_storage::Scores::new("a"), ask));
    assert_eq!(
        ask(&replica, ranked(Ask::Rank(b"m".to_vec()))),
        Reply::Ranked(Ranked::Rank(None)),
        "a set of two that does not hold the member"
    );
    assert_eq!(
        ask(
            &replica,
            ranked(Ask::Count {
                low: Bound::Unbounded,
                high: Bound::Unbounded
            })
        ),
        Reply::Ranked(Ranked::Count(0)),
        "nothing in score order"
    );
}

#[test]
fn a_leader_counts_with_what_the_client_knows() {
    let replica = Fake::new(Route::Here);
    for key in ["a", "b", "c", "d"] {
        let _put = ask(&replica, put(key, "1"));
    }
    let span = Span::new("b", End::Before(b"m".to_vec())).unwrap();
    let known = [
        (b"b".to_vec(), Known::Gone),
        (b"bb".to_vec(), Known::Held),
        (b"a".to_vec(), Known::Gone),
    ];
    let slicing = Slicing::new(Place::Ahead(0), 2).knowing(known);
    let Reply::Slice(slice) = ask(&replica, Call::LatestSlice(span, slicing)) else {
        panic!("no slice");
    };
    assert_eq!(slice.count(), 3, "bb, c and d");
    let stored = Sliced::Stored {
        key: b"c".to_vec(),
        value: b"1".to_vec(),
        lifetime: oleaph_storage::Lifetime::Lasting,
    };
    assert_eq!(slice.into_keys(), [Sliced::Known(b"bb".to_vec()), stored]);
}

#[test]
fn a_leader_reads_a_list_as_it_is_now() {
    let replica = Fake::new(Route::Here);
    let list = oleaph_storage::Members::new("a");
    let _head = ask(&replica, put("a", "2"));
    let _first = ask(&replica, put_member(&list, 1, "x"));
    let _second = ask(&replica, put_member(&list, 2, "y"));
    let indexing = Indexing::new(list, Place::Behind(0), Place::Behind(0));
    assert_eq!(
        ask(&replica, Call::LatestIndexing(indexing)),
        Reply::Indexed(Indexed::Window {
            length: 2,
            values: vec![b"y".to_vec()]
        }),
        "the last of two"
    );
}

/// Vertex `node` of partition `vgp`.
fn vertex(vgp: u16, node: u32) -> oleaph_graph::GlobalVertexId {
    oleaph_graph::GlobalVertexId::new(oleaph_graph::Vgp::new(vgp), lara_graph::NodeId::new(node))
}

#[test]
fn a_leader_reads_a_vertexs_neighbors_as_the_graph_is_now() {
    let replica = Fake::whole(Route::Here);
    let label = lara_graph::EdgeLabel::new(2);
    let graph = |change| {
        let outcome = replica.apply(Command::Graph(change));
        let Outcome::Graphed {
            answer: oleaph_graph::Answer::Applied(applied),
            ..
        } = outcome
        else {
            panic!("not applied: {outcome:?}")
        };
        applied
    };
    let add = || {
        let applied = graph(oleaph_graph::Change::AddNode {
            vgp: oleaph_graph::Vgp::new(7),
            labels: Vec::new(),
        });
        let oleaph_graph::Applied::Added(vertex) = applied else {
            panic!("not added: {applied:?}")
        };
        vertex
    };
    let (from, to) = (add(), add());
    assert_eq!(
        graph(oleaph_graph::Change::AddEdge(oleaph_graph::Ends::new(
            from, label, to,
        ))),
        oleaph_graph::Applied::Linked,
        "linked"
    );
    let read =
        |vertex| Call::LatestGraph(neighbors_of(vertex, label, lara_graph::Direction::Outgoing));
    assert_eq!(
        ask(&replica, read(from)),
        Reply::Graph(Ok(oleaph_graph::Found::Neighbors(vec![to]))),
        "the other end"
    );
    assert_eq!(
        ask(&replica, read(vertex(8, 0))),
        Reply::Graph(Err(oleaph_graph::Refusal::Unheld(oleaph_graph::Vgp::new(
            8
        )))),
        "a partition the replica does not hold"
    );
    // The left half holds no slot: every slot's keys start past it.
    let half = Fake::new(Route::Here);
    assert_eq!(ask(&half, read(from)), Reply::Misrouted(left()));
    let follower = Fake::whole(Route::Leader(NodeId::new(2)));
    assert_eq!(
        ask(&follower, read(from)),
        Reply::NotLeader(Some(NodeId::new(2)))
    );
}

/// A read of the neighbors of `vertex`.
const fn neighbors_of(
    vertex: oleaph_graph::GlobalVertexId,
    label: lara_graph::EdgeLabel,
    direction: lara_graph::Direction,
) -> oleaph_graph::GraphRead {
    oleaph_graph::GraphRead::Neighbors(oleaph_graph::Neighbors::new(vertex, label, direction))
}

/// The neighbors of vertex 0 of `vgp` as of `millis`.
fn as_of(millis: u64, vgp: u16) -> Call {
    let read = neighbors_of(
        vertex(vgp, 0),
        lara_graph::EdgeLabel::new(2),
        lara_graph::Direction::Outgoing,
    );
    Call::AsOf(AsOf::new(Deadline::new(millis), vec![Look::Vertex(read)]))
}

/// Adds a vertex to partition 7 of `replica`.
fn add_vertex(replica: &Fake) {
    let added = replica.apply(Command::Graph(oleaph_graph::Change::AddNode {
        vgp: oleaph_graph::Vgp::new(7),
        labels: Vec::new(),
    }));
    assert!(matches!(added, Outcome::Graphed { .. }), "{added:?}");
}

#[test]
fn a_leader_moves_an_idle_shards_clock_on_to_read_as_of_a_moment() {
    let replica = Fake::whole(Route::Here);
    replica.tick(10);
    add_vertex(&replica);
    let at = applied(&replica);
    assert_eq!(
        ask(&replica, as_of(9, 7)),
        Reply::AsOf(vec![Sight::Vertex(Err(oleaph_graph::Refusal::Failed {
            vgp: oleaph_graph::Vgp::new(7),
            failure: oleaph_graph::Failure::Missing,
        }))]),
        "before it was added"
    );
    assert_eq!(applied(&replica), at, "nothing written for it");
    replica.tick(11);
    assert_eq!(
        ask(&replica, as_of(10, 7)),
        Reply::AsOf(vec![Sight::Vertex(Ok(oleaph_graph::Found::Neighbors(
            Vec::new()
        )))]),
        "once the clock moved past it"
    );
    assert!(applied(&replica) > at, "by a tick");
    let closed = Deadline::new(11).before();
    assert_eq!(
        ask(&replica, as_of(11, 7)),
        Reply::Unsettled(Unsettled::Open { closed }),
        "the moment has not passed yet"
    );
    let half = Fake::new(Route::Here);
    half.tick(20);
    assert_eq!(ask(&half, as_of(10, 7)), Reply::Misrouted(left()));
    let follower = Fake::whole(Route::Leader(NodeId::new(2)));
    assert_eq!(
        ask(&follower, as_of(10, 7)),
        Reply::NotLeader(Some(NodeId::new(2)))
    );
}

#[test]
fn a_shard_lists_vertices_and_reads_keys_as_of_a_moment() {
    let replica = Fake::whole(Route::Here);
    replica.tick(10);
    add_vertex(&replica);
    let _put = replica.apply(Command::Kv(WriteBatch::new().put("k", "v")));
    replica.tick(20);
    let _later = replica.apply(Command::Kv(WriteBatch::new().put("k", "w")));
    replica.tick(30);
    let _latest = replica.apply(Command::Kv(WriteBatch::new().put("other", "x")));
    let list = |first, last| {
        let vgps = [first, last].map(oleaph_graph::Vgp::new);
        Look::Vertices(oleaph_graph::Roster::new(None, vgps[0]..=vgps[1], 9))
    };
    let looks = |moment| {
        let moment = Deadline::new(moment);
        let value = |key: &str| Look::Value(key.into());
        Call::AsOf(AsOf::new(
            moment,
            vec![
                value("k"),
                list(0, 9),
                Look::Start(oleaph_graph::Vgp::new(7)),
            ],
        ))
    };
    let found = |value: Option<&str>, listed, at| {
        Reply::AsOf(vec![
            Sight::Value(value.map(Into::into)),
            Sight::Vertices(listed),
            Sight::Start {
                shard: Shard::whole(NamespaceId::DEFAULT, ShardId::new(5)),
                at: Version::new(at),
            },
        ])
    };
    assert_eq!(
        ask(&replica, looks(9)),
        found(None, vec![], 0),
        "before both"
    );
    let vertices = vec![vertex(7, 0)];
    assert_eq!(
        ask(&replica, looks(15)),
        found(Some("v"), vertices.clone(), 2)
    );
    assert_eq!(ask(&replica, looks(25)), found(Some("w"), vertices, 3));
    let half = Fake::new(Route::Here);
    half.tick(20);
    let alone = |look| Call::AsOf(AsOf::new(Deadline::new(10), vec![look]));
    let start = Look::Start(oleaph_graph::Vgp::new(9));
    for unheld in [Look::Value("z".into()), list(0, 9), start] {
        assert_eq!(
            ask(&half, alone(unheld)),
            Reply::Misrouted(left()),
            "not its"
        );
    }
}

#[test]
fn a_leader_ticks_until_the_moment_the_clock_is_at_closes() {
    let read = |moves: Option<u64>, millis| {
        let replica = Fake::whole(Route::Here);
        replica.tick(10);
        add_vertex(&replica);
        if let Some(commands) = moves {
            replica.move_on_after(commands);
        }
        let before = applied(&replica);
        let reply = ask(&replica, as_of(millis, 7));
        (reply, applied(&replica).get() - before.get())
    };
    let found = Reply::AsOf(vec![Sight::Vertex(Ok(oleaph_graph::Found::Neighbors(
        Vec::new(),
    )))]);
    let open = |millis| {
        let closed = Deadline::new(millis).before();
        Reply::Unsettled(Unsettled::Open { closed })
    };
    assert_eq!(read(Some(0), 10), (found.clone(), 1), "at once");
    assert_eq!(read(Some(3), 10), (found, 4), "once the next one began");
    assert_eq!(
        read(Some(3), 11),
        (open(10), 1),
        "too far ahead to wait for"
    );
    assert_eq!(read(None, 10), (open(10), 32), "a clock that stands still");
}

#[test]
fn a_leader_that_pledges_reads_as_of_a_moment_and_moves_no_clock() {
    let replica = Fake::whole(Route::Here);
    replica.tick(10);
    add_vertex(&replica);
    replica.pledge_up_to(15);
    let before = applied(&replica);
    let found = Reply::AsOf(vec![Sight::Vertex(Ok(oleaph_graph::Found::Neighbors(
        Vec::new(),
    )))]);
    for millis in [10, 15] {
        assert_eq!(ask(&replica, as_of(millis, 7)), found, "as of {millis}");
    }
    let start = Look::Start(oleaph_graph::Vgp::new(7));
    let started = ask(
        &replica,
        Call::AsOf(AsOf::new(Deadline::new(15), vec![start])),
    );
    let Reply::AsOf(sights) = started else {
        panic!("where a transaction starts: {started:?}")
    };
    assert!(matches!(sights[..], [Sight::Start { .. }]), "{sights:?}");
    assert_eq!(applied(&replica), before, "nothing written for it");
    let closed = Deadline::new(10).before();
    assert_eq!(
        ask(&replica, as_of(16, 7)),
        Reply::Unsettled(Unsettled::Open { closed }),
        "further than it pledges"
    );
    assert!(applied(&replica) > before, "it tried a tick");
}

#[test]
fn a_read_as_of_a_moment_names_the_transaction_in_its_way() {
    let replica = Fake::whole(Route::Here);
    replica.tick(10);
    let (id, primary) = (
        oleaph_storage::TxnId::new(3),
        oleaph_storage::Primary::new(NamespaceId::DEFAULT, "z"),
    );
    let deadline = Deadline::new(50);
    let mut draft = oleaph_storage::Draft::new(Version::ZERO);
    draft.put("z", "1");
    let part = draft.into_part(NamespaceId::DEFAULT);
    let prepare = oleaph_storage::Prepare::alone(id, primary.clone(), deadline, part).unwrap();
    let _prepared = replica.apply(Command::Prepare(prepare));
    replica.tick(20);
    let _later = replica.apply(Command::Kv(WriteBatch::new().put("k", "v")));
    let at = applied(&replica);
    assert_eq!(
        ask(&replica, as_of(11, 7)),
        Reply::Refused(Abort::Held {
            by: id,
            primary,
            deadline
        }),
        "it may commit at 11"
    );
    assert_eq!(applied(&replica), at, "no write would help");
    assert!(
        matches!(ask(&replica, as_of(10, 7)), Reply::AsOf(_)),
        "it commits past 10"
    );
}

/// A write of `value` to the member of `list` at `place`.
fn put_member(list: &oleaph_storage::Members, place: u8, value: &str) -> Call {
    let key = list.member(&[place]).key().to_vec();
    Call::Propose(Command::Kv(WriteBatch::new().put(key, value)))
}

#[test]
fn what_the_shard_does_not_hold_is_misrouted() {
    let replica = Fake::new(Route::Here);
    let get = Call::Get {
        at: Version::ZERO,
        key: b"x".to_vec(),
    };
    assert_eq!(ask(&replica, get), Reply::Misrouted(left()), "get");
    let scan = Call::Scan {
        at: Version::ZERO,
        span: Span::FULL,
    };
    assert_eq!(ask(&replica, scan), Reply::Misrouted(left()), "scan");
    let newest = Call::LatestRange(Span::FULL);
    assert_eq!(ask(&replica, newest), Reply::Misrouted(left()), "newest");
    let ranking = Call::LatestRanking(Ranking::new(
        oleaph_storage::Scores::new("x"),
        Ask::Rank(Vec::new()),
    ));
    assert_eq!(ask(&replica, ranking), Reply::Misrouted(left()), "ranking");
    let indexing = Call::LatestIndexing(Indexing::new(
        oleaph_storage::Members::new("x"),
        Place::Ahead(0),
        Place::Ahead(0),
    ));
    assert_eq!(
        ask(&replica, indexing),
        Reply::Misrouted(left()),
        "indexing"
    );
    let parcel = Call::Parcel {
        at: Version::ZERO,
        span: Span::FULL,
    };
    assert_eq!(ask(&replica, parcel), Reply::Misrouted(left()), "parcel");
    let digests = Call::Digests(Span::FULL);
    assert_eq!(ask(&replica, digests), Reply::Misrouted(left()), "digests");
    assert_eq!(
        ask(&replica, put("x", "1")),
        Reply::Misrouted(left()),
        "write"
    );
}

#[test]
fn a_write_on_the_fast_path_is_appended_applied_or_witnessed() {
    let replica = Fake::new(Route::Here);
    let batch = WriteBatch::new().put("a", "1");
    let accept = |wait| Call::Accept {
        id: FastId::new(7, 1),
        given_up: GivenUp::default(),
        batch: batch.clone(),
        wait,
    };
    assert_eq!(
        ask(&replica, accept(Wait::Appended)),
        Reply::Appended {
            term: 1,
            index: 9,
            voters: (1..=3).map(NodeId::new).collect(),
            needed: 3,
        },
        "appended"
    );
    assert_eq!(
        ask(&replica, accept(Wait::Applied)),
        Reply::Applied(Outcome::Committed(Version::new(1))),
        "applied"
    );
    let witness = Call::Witness {
        id: FastId::new(4, 1),
        batch: batch.clone(),
    };
    assert_eq!(
        ask(&replica, witness),
        Reply::Witnessed(Witnessed::Recorded(4)),
        "witnessed"
    );
    let follower = Fake::new(Route::Leader(NodeId::new(2)));
    assert_eq!(
        ask(&follower, accept(Wait::Appended)),
        Reply::NotLeader(Some(NodeId::new(2))),
        "a follower names the leader"
    );
    let elsewhere = Call::Accept {
        id: FastId::new(7, 3),
        given_up: GivenUp::default(),
        batch: WriteBatch::new().put("x", "1"),
        wait: Wait::Applied,
    };
    assert_eq!(
        ask(&replica, elsewhere),
        Reply::Misrouted(left()),
        "misrouted"
    );
}

#[test]
fn a_follower_names_the_leader() {
    let replica = Fake::new(Route::Leader(NodeId::new(2)));
    for call in [Call::Begin, put("a", "1")] {
        assert_eq!(
            ask(&replica, call),
            Reply::NotLeader(Some(NodeId::new(2))),
            "not leader"
        );
    }
}

#[test]
fn a_read_reaches_the_keys_it_reads_and_a_write_none() {
    let reach = |call: &Call| {
        call.reads()
            .map(|reach| (reach.first().to_vec(), reach.last().map(<[u8]>::to_vec)))
    };
    let pair =
        |first: &str, last: &str| Some((first.as_bytes().to_vec(), Some(last.as_bytes().to_vec())));
    let get = Call::Get {
        at: Version::ZERO,
        key: b"k".to_vec(),
    };
    assert_eq!(reach(&get), pair("k", "k"));
    let latest = Call::Latest(vec![b"m".to_vec(), b"c".to_vec(), b"x".to_vec()]);
    assert_eq!(reach(&latest), pair("c", "x"));
    let bounded = Call::LatestRange(Span::new("b", End::Before(b"d".to_vec())).unwrap());
    assert_eq!(reach(&bounded), pair("b", "d"));
    let open = Call::Scan {
        at: Version::ZERO,
        span: Span::new("b", End::Unbounded).unwrap(),
    };
    assert_eq!(reach(&open), pair("b", "b"), "from its start only");
    let ranking = Call::LatestRanking(Ranking::new(
        oleaph_storage::Scores::new("z"),
        Ask::Rank(b"m".to_vec()),
    ));
    assert_eq!(
        reach(&ranking).map(|(first, last)| Some(first) == last),
        Some(true)
    );
    let indexing = Call::LatestIndexing(Indexing::new(
        oleaph_storage::Members::new("l"),
        Place::Ahead(0),
        Place::Ahead(0),
    ));
    assert_eq!(reach(&indexing), pair("l", "l"), "by the list's head");
    assert_eq!(reach(&Call::Begin), None);
    assert_eq!(
        reach(&Call::Propose(Command::Kv(WriteBatch::new().put("k", "v")))),
        None
    );
}

/// The version `replica` applied last.
pub(crate) fn applied(replica: &Fake) -> Version {
    replica.state.lock().unwrap().kv().version()
}

#[test]
fn a_script_that_writes_nothing_is_answered_as_a_read() {
    use oleaph_storage::{Bounds, Script, Watch, When};
    let replica = Fake::new(Route::Here);
    let _put = ask(
        &replica,
        Call::Propose(Command::Kv(WriteBatch::new().put("k", "1"))),
    );
    let once = applied(&replica);
    let set = Script::new().put("k", "2", When::Absent);
    let Reply::Applied(Outcome::Ran { at, .. }) =
        ask(&replica, Call::Propose(Command::Script(set)))
    else {
        panic!("ran");
    };
    assert_eq!((at, applied(&replica)), (once, once), "no new version");
    let spend = Script::new().add_within("k", -5, Bounds::new(0, i64::MAX).unwrap());
    assert!(
        matches!(
            ask(&replica, Call::Propose(Command::Script(spend))),
            Reply::Applied(Outcome::Aborted(Abort::Failed(_)))
        ),
        "fails on the value"
    );
    assert_eq!(applied(&replica), once, "a failure writes nothing");
    let watched = Script::new()
        .get("k")
        .watching(Watch::new(once, [b"k".to_vec()]));
    let _watched = ask(&replica, Call::Propose(Command::Script(watched)));
    let twice = applied(&replica);
    assert!(twice > once, "a watch goes through the log");
    let write = Script::new().put("j", "1", When::Absent);
    let Reply::Applied(Outcome::Ran { at: written, .. }) =
        ask(&replica, Call::Propose(Command::Script(write)))
    else {
        panic!("ran");
    };
    assert!(written > twice, "a write goes through the log");
    let Reply::NotLeader(None) = ask(
        &Fake::new(Route::Unknown),
        Call::Propose(Command::Script(Script::new().get("k"))),
    ) else {
        panic!("only the leader answers");
    };
}

#[test]
fn a_script_meeting_a_prepared_transaction_or_another_shard_is_proposed() {
    use oleaph_storage::{Deadline, Draft, Prepare, Primary, Script, TxnId, When};
    let replica = Fake::new(Route::Here);
    let _put = ask(
        &replica,
        Call::Propose(Command::Kv(WriteBatch::new().put("k", "1"))),
    );
    let mut draft = Draft::new(applied(&replica));
    draft.put("j", "x");
    let part = draft.into_part(NamespaceId::DEFAULT);
    let primary = Primary::new(NamespaceId::DEFAULT, "j");
    let prepare = Prepare::alone(TxnId::new(1), primary, Deadline::new(u64::MAX), part).unwrap();
    let _prepared = ask(&replica, Call::Propose(Command::Prepare(prepare)));
    let held = applied(&replica);
    let set = Script::new().put("k", "2", When::Absent);
    let _set = ask(&replica, Call::Propose(Command::Script(set)));
    assert!(applied(&replica) > held, "the log decides it");
    let far = Script::new().put("z", "2", When::Present);
    assert_eq!(
        ask(&Fake::new(Route::Here), Call::Propose(Command::Script(far))),
        Reply::Misrouted(left()),
        "not this shard's key"
    );
}

/// Scripts of one word on the key of the call's first name: `get` replies its
/// value, `set` writes its first argument there, `fail` fails.
struct Words;

impl oleaph_storage::Interpret for Words {
    fn interpret(
        &self,
        body: oleaph_storage::Body<'_>,
        call: &oleaph_storage::Call,
        session: &mut oleaph_storage::Calling<'_, '_>,
    ) -> oleaph_storage::Interpreted {
        let name = call.keys().iter().next().cloned().unwrap_or_default();
        let key = oleaph_storage::group::key(&name, b"");
        match body.bytes() {
            b"set" => {
                let value = call.args().first().cloned().unwrap_or_default();
                session.write(WriteBatch::new().put(key, value));
                oleaph_storage::Interpreted::Replied(b"+OK\r\n".to_vec())
            }
            b"get" => {
                let value = session.value(&key).ok().flatten().unwrap_or_default();
                oleaph_storage::Interpreted::Replied(value)
            }
            _ => oleaph_storage::Interpreted::Failed(b"-ERR\r\n".to_vec()),
        }
    }

    fn register(&self, _code: &[u8]) -> Result<oleaph_storage::Library, String> {
        Err("ERR no libraries".to_owned())
    }
}

fn script_call(body: &str, args: &[&str]) -> oleaph_storage::Call {
    let _given =
        oleaph_storage::interpret_with(oleaph_storage::Language::Lua, std::sync::Arc::new(Words));
    oleaph_storage::Call::new(
        oleaph_storage::Digest::of(body.as_bytes()),
        vec![b"k".to_vec()],
        args.iter().map(|arg| arg.as_bytes().to_vec()).collect(),
    )
}

#[test]
fn a_call_that_writes_nothing_is_answered_as_a_read() {
    let replica = Fake::whole(Route::Here);
    let unscripted = ask(
        &replica,
        Call::Propose(Command::Call(script_call("get", &[]))),
    );
    assert_eq!(
        unscripted,
        Reply::Applied(Outcome::Aborted(Abort::Unscripted)),
        "a body the shard lacks is asked for at once"
    );
    assert_eq!(
        applied(&replica),
        Version::ZERO,
        "nothing went through the log"
    );
    for body in ["get", "set", "fail"] {
        let carried = script_call(body, &["1"]).with_body(body.as_bytes().to_vec());
        let _kept = ask(&replica, Call::Propose(Command::Call(carried)));
    }
    let kept = applied(&replica);
    assert!(kept > Version::ZERO, "a body goes through the log");
    let read = ask(
        &replica,
        Call::Propose(Command::Call(script_call("get", &[]))),
    );
    assert_eq!(
        read,
        Reply::Applied(Outcome::Called {
            at: Stamp::new(kept, Deadline::new(0)),
            reply: oleaph_storage::Interpreted::Replied(b"1".to_vec())
        })
    );
    let failed = ask(
        &replica,
        Call::Propose(Command::Call(script_call("fail", &[]))),
    );
    assert!(matches!(
        failed,
        Reply::Applied(Outcome::Called {
            reply: oleaph_storage::Interpreted::Failed(_),
            ..
        })
    ));
    assert_eq!(applied(&replica), kept, "reads and failures write nothing");
    let _set = ask(
        &replica,
        Call::Propose(Command::Call(script_call("set", &["2"]))),
    );
    assert!(applied(&replica) > kept, "a write goes through the log");
    let tried = applied(&replica);
    let _again = ask(
        &replica,
        Call::Propose(Command::Call(script_call("set", &["3"]))),
    );
    assert!(
        applied(&replica) > tried,
        "a script that wrote goes through the log at once"
    );
    assert!(
        matches!(
            ask(
                &Fake::new(Route::Here),
                Call::Propose(Command::Call(script_call("get", &[])))
            ),
            Reply::Misrouted(_)
        ),
        "not this shard's key"
    );
}

/// `replica`, with the app installed, whose body is `body`.
pub(crate) fn with_app(replica: Fake, body: &[u8]) -> Fake {
    let install = oleaph_storage::Install::App {
        app: crate::fixture::shop(),
        body: body.to_vec(),
    };
    let _installed = replica.apply(Command::Install(install));
    replica
}

/// The moment it is by a replica's clock as it answers a query.
pub(crate) const NOW: u64 = 1_000_000;

/// What a query of the app's procedure `name` with `args` comes to on
/// `replica` as of `at`, told that it is `now`.
fn queried(replica: &Fake, at: Version, now: u64, (name, args): (&str, &[&str])) -> Reply {
    let call = crate::fixture::call(name, args).with_access(oleaph_storage::Access::Read);
    let query = Query::new(at, Deadline::new(now), call).unwrap();
    query
        .answer(replica, Deadline::new(NOW))
        .now_or_never()
        .unwrap()
}

#[test]
fn a_query_runs_as_of_its_version_and_its_moment() {
    let replica = with_app(Fake::whole(Route::Here), b"shop");
    let before = applied(&replica);
    replica.tick(NOW + 5);
    let write = crate::fixture::call("put", &["app/shop/a"]);
    let _wrote = replica.apply(Command::Call(write));
    let after = applied(&replica);
    let told = |at: Version, value: &str, now: u64| {
        let reply = format!("{value}@{now}");
        Reply::Applied(Outcome::Called {
            at: Stamp::new(at, Deadline::new(now)),
            reply: oleaph_storage::Interpreted::Replied(reply.into_bytes()),
        })
    };
    let get = ("get", ["app/shop/a"].as_slice());
    assert_eq!(
        queried(&replica, before, NOW, get),
        told(before, "", NOW),
        "before the write"
    );
    assert_eq!(
        queried(&replica, after, NOW + 9, get),
        told(after, "1", NOW + 9)
    );
    assert_eq!(
        queried(&replica, after, NOW, get),
        told(after, "1", NOW + 5),
        "no earlier than the version was made"
    );
    assert_eq!(applied(&replica), after, "a query writes nothing");
    let ahead = Version::new(after.get() + 1);
    assert!(matches!(
        queried(&replica, ahead, NOW, get),
        Reply::Refused(Abort::Unreadable(Unreadable::Ahead { .. }))
    ));
    assert!(
        matches!(queried(&replica, after, 0, get), Reply::Failed(why) if why.contains("clock")),
        "a client far behind"
    );
}

/// A call that changes the graph goes through the log, one that reads it, or
/// failed, does not; and a query sees it as of its version.
#[test]
fn a_call_reads_the_graph_and_changes_it_through_the_log() {
    let replica = with_app(Fake::whole(Route::Here), b"shop");
    let grant = oleaph_storage::Install::Grants {
        app: crate::fixture::shop(),
        grants: "write-graph".parse().unwrap(),
    };
    let _granted = replica.apply(Command::Install(grant));
    let before = applied(&replica);
    let called = |name: &str, args: &[&str]| {
        let call = crate::fixture::call(name, args);
        let Reply::Applied(Outcome::Called { reply, .. }) =
            ask(&replica, Call::Propose(Command::Call(call)))
        else {
            panic!("called");
        };
        reply
    };
    let failed = called("node", &["fail"]);
    assert!(matches!(failed, oleaph_storage::Interpreted::Failed(_)));
    assert_eq!(applied(&replica), before, "nothing went through the log");
    let added = called("node", &[]);
    let after = applied(&replica);
    assert!(after > before, "the vertex did");
    let vertex = String::from_utf8(added.into_bytes()).unwrap();
    let there = called("there", &[&vertex]);
    assert_eq!(there.into_bytes(), b"true");
    assert_eq!(applied(&replica), after, "a read does not");
    for (at, found) in [(before, "false"), (after, "true")] {
        let reply = oleaph_storage::Interpreted::Replied(found.into());
        let told = Outcome::Called {
            at: Stamp::new(at, Deadline::new(NOW)),
            reply,
        };
        assert_eq!(
            queried(&replica, at, NOW, ("there", &[&vertex])),
            Reply::Applied(told)
        );
    }
}

#[test]
fn a_query_asks_for_nothing_and_strays_nowhere() {
    let bare = Fake::whole(Route::Here);
    let get = ("get", ["app/shop/a"].as_slice());
    assert_eq!(
        queried(&bare, applied(&bare), NOW, get),
        Reply::Applied(Outcome::Aborted(Abort::Uninstalled))
    );
    let replica = with_app(bare, b"shop");
    let at = applied(&replica);
    assert!(
        matches!(queried(&replica, at, NOW, ("say", &[])), Reply::Failed(why) if why.contains("reads")),
        "it published"
    );
    assert_eq!(
        queried(&replica, at, NOW, ("get", &["elsewhere"])),
        Reply::Applied(Outcome::Aborted(Abort::Undeclared(b"elsewhere".to_vec())))
    );
    let start = Span::new("", End::Before(b"app/shop/m".to_vec())).unwrap();
    let half = Shard::new(NamespaceId::DEFAULT, ShardId::new(5), start, Epoch::new(1));
    let half = with_app(Fake::of(half, Route::Here), b"shop");
    assert_eq!(
        queried(&half, applied(&half), NOW, get),
        Reply::Misrouted(half.shard()),
        "another shard may hold some of its keys"
    );
}

#[test]
fn a_replica_tells_how_an_app_it_installed_meets_the_web() {
    use oleaph_storage::Face;
    // The process knows how to run the app from here on.
    let _known = crate::fixture::call("get", &[]);
    let faced = |replica: &Fake| ask(replica, Call::Face(crate::fixture::shop()));
    let bare = Fake::whole(Route::Here);
    assert_eq!(faced(&bare), Reply::Refused(Abort::Uninstalled));
    assert_eq!(
        faced(&with_app(bare, b"procedures")),
        Reply::Face(Face::Procedures)
    );
    let handler = with_app(Fake::whole(Route::Here), b"handler");
    assert_eq!(faced(&handler), Reply::Face(Face::Handler));
}

#[test]
fn a_replica_tells_how_ready_its_process_is_to_run_a_body() {
    // The process knows how to run apps from here on.
    let _known = crate::fixture::call("get", &[]);
    let replica = Fake::whole(Route::Here);
    let readiness = |body: &[u8]| {
        let digest = oleaph_storage::Digest::component(body);
        ask(&replica, Call::Readiness(digest))
    };
    let ready = Some(oleaph_storage::Readiness::Ready);
    assert_eq!(readiness(b"procedures"), Reply::Readiness(ready));
    assert_eq!(readiness(crate::fixture::UNTOLD), Reply::Readiness(None));
}

#[test]
fn a_replica_alone_keeps_no_index_to_search() {
    let replica = Fake::new(Route::Here);
    assert_eq!(
        ask(&replica, Call::Search(Search::new("tea", 3))),
        Reply::NoReplica,
        "the node beside it searches"
    );
}

#[test]
fn a_chunk_holds_one_byte_to_a_mebibyte() {
    assert_eq!(Chunk::new(Vec::new()), None, "none");
    assert!(
        Chunk::new(vec![0; MOST_CHUNK]).is_some(),
        "as many as may be"
    );
    assert_eq!(Chunk::new(vec![0; MOST_CHUNK + 1]), None, "one too many");
    let hold = |len: usize| {
        let mut bytes = Request::Shard(ShardId::new(1), Call::Hold(Chunk::new(vec![7]).unwrap()))
            .encode()
            .unwrap();
        // The tags, the shard, the chunk's length, its byte.
        bytes.truncate(bytes.len() - 5);
        bytes.extend_from_slice(&u32::try_from(len).unwrap().to_le_bytes());
        bytes.resize(bytes.len() + len, 7);
        Request::decode(&bytes)
    };
    assert!(hold(MOST_CHUNK).is_ok(), "a whole chunk decodes");
    assert_eq!(
        hold(MOST_CHUNK + 1),
        Err(oleaph_codec::DecodeError::Invalid)
    );
    assert_eq!(hold(0), Err(oleaph_codec::DecodeError::Invalid));
}

#[test]
fn a_chunk_is_named_by_its_blake3_hash() {
    let chunk = Chunk::new(b"abc".to_vec()).unwrap();
    assert_eq!(
        chunk.name().to_string(),
        "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85"
    );
    assert_eq!(chunk.name(), ChunkName::of(b"abc"));
    assert_eq!(chunk.name().to_string().parse(), Ok(chunk.name()));
    assert_eq!("6437".parse::<ChunkName>(), Err(crate::NotAChunkName));
    assert_eq!(
        format!("{:?}", chunk.name()),
        "ChunkName(6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85)"
    );
    assert_eq!(
        format!("{chunk:?}"),
        "Chunk { name: ChunkName(6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85), len: 3 }"
    );
    assert_eq!(chunk.clone().into_bytes(), b"abc");
    assert_eq!(chunk.as_bytes(), b"abc");
}

#[test]
fn a_replica_alone_keeps_no_chunks() {
    let replica = Fake::new(Route::Here);
    let chunk = Chunk::new(b"abc".to_vec()).unwrap();
    assert_eq!(ask(&replica, Call::Chunk(chunk.name())), Reply::NoReplica);
    assert_eq!(ask(&replica, Call::Hold(chunk)), Reply::NoReplica);
}

#[test]
fn only_a_read_or_a_status_is_certified() {
    let certified = |call: Call| Request::Shard(ShardId::new(3), Call::Certified(Box::new(call)));
    let scan = Call::Scan {
        at: Version::new(1),
        span: Span::FULL,
    };
    for call in [Call::Begin, scan, Call::Latest(vec![b"k".to_vec()])] {
        assert!(call.is_provable(), "{call:?}");
        let request = certified(call);
        assert_eq!(
            Request::decode(&request.encode().unwrap()),
            Ok(request),
            "provable"
        );
    }
    for call in [
        Call::Submit(vec![1]),
        Call::Grounded(
            Box::new(Command::Kv(WriteBatch::new().put("k", "v"))),
            Vec::new(),
        ),
        Call::Certified(Box::new(Call::Begin)),
        Call::Propose(Command::Kv(WriteBatch::new().put("k", "v"))),
        Call::Latest(vec![b"j".to_vec(), b"k".to_vec()]),
    ] {
        assert!(!call.is_provable(), "{call:?}");
        let bytes = certified(call.clone()).encode().unwrap();
        assert_eq!(
            Request::decode(&bytes),
            Err(oleaph_codec::DecodeError::Invalid),
            "{call:?}"
        );
    }
}

#[test]
fn a_crash_fault_tolerant_shard_takes_a_grounded_command_alone() {
    let replica = Fake::new(Route::Here);
    let command = Command::Kv(WriteBatch::new().put("k", "v"));
    let grounded = Call::Grounded(Box::new(command.clone()), vec![vec![1]]);
    assert_eq!(
        ask(&replica, grounded),
        ask(&Fake::new(Route::Here), Call::Propose(command)),
        "as proposed"
    );
    assert!(
        matches!(
            ask(
                &replica,
                Call::Txn(oleaph_storage::TxnId::new(1), Progress::Decided)
            ),
            Reply::Failed(_)
        ),
        "proves nothing"
    );
    let message = oleaph_storage::MessageId::new([1; 20]);
    assert!(matches!(
        ask(&replica, Call::Deliver(message, Vec::new())),
        Reply::Failed(_)
    ));
}

#[test]
fn what_a_carrier_asks_and_hears_reads_back() {
    let replica = Fake::new(Route::Here);
    let batch = WriteBatch::new().put("a", "1").put("b", "2");
    let _put = ask(&replica, Call::Propose(Command::Kv(batch)));
    let span = left().keys().iter().next().unwrap();
    let back = |call: Call| {
        let request = Request::Shard(ShardId::new(5), call.clone());
        assert_eq!(Request::decode(&request.encode().unwrap()), Ok(request));
        let reply = ask(&replica, call);
        assert_eq!(Reply::decode(&reply.encode().unwrap()), Ok(reply.clone()));
        let Reply::Moved(moved) = reply else {
            panic!("{reply:?}");
        };
        *moved
    };
    let Moved::Manifest(manifest) = back(Call::Moving(Moving::Manifest(span.clone()))) else {
        panic!("a manifest");
    };
    let none = Manifest::of((&KvState::default(), &Partitions::default()), &span);
    let cuttings: Vec<_> = manifest
        .missing(&none.sure().unwrap())
        .into_iter()
        .filter_map(|missing| match missing {
            Missing::Cut(cutting) => Some(cutting),
            Missing::Whole(_) => None,
        })
        .collect();
    assert!(!cuttings.is_empty(), "the keys");
    for cutting in &cuttings {
        let moved = back(Call::Moving(Moving::Piece(cutting.clone())));
        assert!(matches!(moved, Moved::Piece(Some(_))), "{moved:?}");
    }
    let gone = Reply::Moved(Box::new(Moved::Piece(None)));
    assert_eq!(Reply::decode(&gone.encode().unwrap()), Ok(gone));
}
