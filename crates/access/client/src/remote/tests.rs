use oleaph_storage::Sure as _;
use oleaph_turns::Sender;
use oleaph_turns::Whose;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;

use futures_util::FutureExt as _;
use oleaph_consensus::{
    Accepted, Duty, FastId, FastPath, GivenUp, Members, NodeId, Reads, Recorded, Replicated, Route,
    Transaction, Wait, Watched, Witnessed,
};
use oleaph_feed::History;
use oleaph_graph::Partitions;
use oleaph_shard::{Applied, Epoch, Manifest, Missing, Shard, ShardId, ShardState, SpaceId};
use oleaph_storage::{
    Abort, Command, Deadline, End, Failure, KeyValue, KvState, Limit, Order, Outcome, Quota, Span,
    Stamp, Unreadable, Unsettled, Version, Window, WriteBatch,
};
use oleaph_watches::Watches;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::Chunk;
use super::Search;
#[cfg(feature = "bft")]
use super::Sought;
use super::{AsOf, Look, Mind, Sight};
use super::{
    Ask, Call, Indexed, Indexing, Place, Progress, Query, Ranked, Ranking, Reply, Request, answer,
};
use super::{Known, Sliced, Slicing};
use super::{Moved, Moving, Parting};

/// How calls and replies are encoded.
mod history;
mod live;
mod paying;
mod wire;

/// Of what a [`Fake`] has reads that take longer read.
#[derive(Debug, Clone, Copy)]
enum ReadApart {
    Copy,
    /// The state itself, as a replica that has no memory for another.
    State,
}

/// A replica of the keys before `m`, or of every key, led by node 1 or
/// not.
#[derive(Debug)]
pub(crate) struct Fake {
    state: Mutex<ShardState>,
    route: Route,
    shard: Shard,
    /// The moment its next command applies at.
    clock: Mutex<Deadline>,
    apart: ReadApart,
    /// How many reads were made apart from its state.
    reads: AtomicUsize,
    /// What nodes have it watch, if it does that.
    watches: Option<Arc<Watches>>,
    /// What it keeps of what it changed, if it does that.
    past: Option<oleaph_feed::Changes>,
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
    Shard::new(SpaceId::DEFAULT, ShardId::new(5), span, Epoch::new(1))
}

impl Fake {
    fn new(route: Route) -> Self {
        Self::of(left(), route)
    }

    /// A replica of every key.
    fn whole(route: Route) -> Self {
        Self::of(Shard::whole(SpaceId::DEFAULT, ShardId::new(5)), route)
    }

    pub(crate) fn of(shard: Shard, route: Route) -> Self {
        Self {
            state: Mutex::new(ShardState::new(shard.clone(), KvState::default())),
            route,
            shard,
            clock: Mutex::new(Deadline::ZERO),
            apart: ReadApart::Copy,
            reads: AtomicUsize::new(0),
            watches: None,
            past: None,
        }
    }

    /// It, as one that keeps what it changed: `past`, and nothing past its end.
    fn keeping(self, past: oleaph_feed::Changes) -> Self {
        let past = Some(past);
        Self { past, ..self }
    }

    /// It, as one that watches what nodes read.
    pub(crate) fn watching(self) -> Self {
        Self {
            watches: Some(Arc::default()),
            ..self
        }
    }

    /// It, as a replica that makes no copies of its state.
    pub(crate) fn without_copies(self) -> Self {
        let apart = ReadApart::State;
        Self { apart, ..self }
    }

    /// Has the commands from now on apply at `millis`.
    pub(crate) fn tick(&self, millis: u64) {
        *self.clock.lock().unwrap() = Deadline::from_millis(millis);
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
        let now = *self.clock.lock().unwrap();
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

    fn moment(&self) -> Deadline {
        Deadline::ZERO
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

    async fn read_apart<R: Send + 'static>(
        &self,
        _whose: Whose,
        read: impl FnOnce(oleaph_shard::Reading<'_, oleaph_storage::Memory>) -> R + Send + 'static,
    ) -> oleaph_consensus::Result<R> {
        self.leads()?;
        let _before = self.reads.fetch_add(1, Ordering::Relaxed);
        let state = self.state.lock().unwrap().clone();
        let reading = oleaph_shard::Reading::from(&state);
        Ok(read(match self.apart {
            ReadApart::Copy => reading.copied(),
            ReadApart::State => reading,
        }))
    }

    async fn pledge(&self, moment: Deadline) -> oleaph_consensus::Result<Deadline> {
        self.leads()?;
        Ok(moment.min(self.clock.lock().unwrap().before()))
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

impl Recorded for Fake {
    fn changed(
        &self,
        (after, until): (Deadline, Deadline),
        pledged: Deadline,
    ) -> Result<History, oleaph_feed::Error> {
        let Some(past) = &self.past else {
            return Ok(History::Unkept);
        };
        let until = until.min(past.until.max(pledged));
        let entries = past.entries.iter();
        let due = entries.filter(|entry| entry.moment > after && entry.moment <= until);
        let changes = oleaph_feed::Changes::new(due.cloned().collect(), until);
        Ok(History::Changed {
            shard: self.shard(),
            changes,
        })
    }
}

impl Watched for Fake {
    fn watches(&self) -> Option<Arc<Watches>> {
        self.watches.clone()
    }
}

impl FastPath for Fake {
    /// Appended in term 1 at index 9, with nodes 2 and 3 as witnesses, if
    /// it may answer before it applied; applied otherwise.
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
                witnesses: witnesses(),
                needed: 2,
            });
        }
        Ok(Accepted::Applied(self.propose(Command::Kv(batch)).await?))
    }

    /// Recorded in the term of the write's gateway, in the incarnation of
    /// its number, by way of a test.
    async fn witness(&self, id: FastId, _batch: WriteBatch) -> oleaph_consensus::Result<Witnessed> {
        Ok(Witnessed::Recorded {
            term: id.gate(),
            incarnation: id.seq(),
        })
    }
}

/// Nodes 2 and 3, in the incarnations 5 and 6.
fn witnesses() -> BTreeMap<NodeId, u64> {
    [(2, 5), (3, 6)]
        .map(|(node, incarnation)| (NodeId::new(node), incarnation))
        .into()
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
        window: Span::new("", End::Before(b"b".to_vec())).unwrap().into(),
    };
    assert_eq!(
        ask(&replica, scan),
        Reply::Entries(vec![(b"a".to_vec(), b"1".to_vec())]),
        "scan"
    );
    let newest = Call::LatestRange(Window::new(
        Span::new("", End::Before(b"b".to_vec())).unwrap(),
        Order::Descending,
        Limit::entries(1),
    ));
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
fn vertex(vgp: u32, node: u32) -> oleaph_graph::GlobalVertexId {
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
        Reply::Graph(Err(oleaph_graph::Refusal::Failed {
            vgp: oleaph_graph::Vgp::new(8),
            failure: oleaph_graph::Failure::Missing,
        })),
        "a partition without vertices"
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
fn as_of(millis: u64, vgp: u32) -> Call {
    let read = neighbors_of(
        vertex(vgp, 0),
        lara_graph::EdgeLabel::new(2),
        lara_graph::Direction::Outgoing,
    );
    Call::AsOf(AsOf::new(
        Deadline::from_millis(millis),
        vec![Look::Vertex(read)],
    ))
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
fn looks_at_vertices_find_each_in_its_place_among_others() {
    let replica = Fake::whole(Route::Here);
    replica.tick(10);
    add_vertex(&replica);
    replica.tick(20);
    let vertex_at = |node| {
        let labels = oleaph_graph::GraphRead::Labels(vertex(7, node));
        Look::Vertex(labels)
    };
    let looks = vec![
        vertex_at(0),
        vertex_at(1),
        Look::Value(b"key".to_vec()),
        vertex_at(0),
    ];
    let there = || Sight::Vertex(Ok(oleaph_graph::Found::Labels(Vec::new())));
    let missing = Sight::Vertex(Err(oleaph_graph::Refusal::Failed {
        vgp: oleaph_graph::Vgp::new(7),
        failure: oleaph_graph::Failure::Missing,
    }));
    assert_eq!(
        ask(
            &replica,
            Call::AsOf(AsOf::new(Deadline::from_millis(15), looks))
        ),
        Reply::AsOf(vec![there(), missing, Sight::Value(None), there()])
    );
}

#[test]
fn a_leader_pledges_only_for_a_moment_its_clock_is_not_past() {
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
    let closed = Deadline::from_millis(10).before();
    assert_eq!(
        ask(&replica, as_of(10, 7)),
        Reply::Unsettled(Unsettled::Open { closed }),
        "more may commit at it"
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
    let roster = |first, last| {
        let vgps = [first, last].map(oleaph_graph::Vgp::new);
        oleaph_graph::Roster::new(None, vgps[0]..=vgps[1], 9)
    };
    let list = |first, last| Look::Vertices(roster(first, last));
    let count = |first, last| Look::Count(roster(first, last));
    let looks = |moment| {
        let moment = Deadline::from_millis(moment);
        let value = |key: &str| Look::Value(key.into());
        Call::AsOf(AsOf::new(
            moment,
            vec![value("k"), count(0, 9), list(0, 9), Look::Start("k".into())],
        ))
    };
    let found = |value: Option<&str>, listed: Vec<_>, at| {
        Reply::AsOf(vec![
            Sight::Value(value.map(Into::into)),
            Sight::Count(u64::try_from(listed.len()).unwrap()),
            Sight::Vertices(listed),
            Sight::Start {
                shard: Shard::whole(SpaceId::DEFAULT, ShardId::new(5)),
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
    let alone = |look| Call::AsOf(AsOf::new(Deadline::from_millis(10), vec![look]));
    let (start, tied) = (Look::Start("z".into()), Look::Tied(roster(0, 9)));
    for unheld in [
        Look::Value("z".into()),
        list(0, 9),
        count(0, 9),
        tied,
        start,
    ] {
        assert_eq!(
            ask(&half, alone(unheld)),
            Reply::Misrouted(left()),
            "not its"
        );
    }
    assert_eq!(
        ask(&half, as_of(10, 7)),
        Reply::Misrouted(left()),
        "nor the vertex"
    );
}

#[test]
fn a_shard_tells_of_no_more_values_than_it_is_to() {
    let replica = Fake::whole(Route::Here);
    replica.tick(10);
    let _put = replica.apply(Command::Kv(WriteBatch::new().put("k", "four")));
    replica.tick(20);
    let weight = Quota::weigh(4);
    let asked = |bytes| {
        let looks = vec![Look::Value("k".into()); 3];
        let quota = Quota::of(bytes);
        Call::AsOf(AsOf::new(Deadline::from_millis(15), looks).within(quota))
    };
    let all = weight.strict_mul(3);
    let told = Reply::AsOf(vec![Sight::Value(Some("four".into())); 3]);
    assert_eq!(ask(&replica, asked(all)), told);
    for (bytes, came) in [(all - 1, all), (weight * 2 - 1, weight * 2), (0, weight)] {
        let refused = Reply::Refused(Abort::Failed(Failure::TooMuch(came)));
        assert_eq!(ask(&replica, asked(bytes)), refused, "{bytes}");
    }
}

#[test]
fn who_minds_keys_is_told_the_version_and_reads_none() {
    let replica = Fake::whole(Route::Here);
    replica.tick(10);
    let _put = replica.apply(Command::Kv(WriteBatch::new().put("k", "v")));
    let at = applied(&replica);
    replica.tick(20);
    let _later = replica.apply(Command::Kv(WriteBatch::new().put("k", "w")));
    let mind = |from: &str, past: &str| {
        let span = Span::new(from, End::Before(past.into())).unwrap();
        let look = Look::Mind(Mind::new(span, vec!["k".into()]));
        Call::AsOf(AsOf::new(Deadline::from_millis(15), vec![look]))
    };
    let minded = Reply::AsOf(vec![Sight::Minded(at)]);
    assert_eq!(ask(&replica, mind("k", "l")), minded);
    let half = Fake::new(Route::Here);
    half.tick(20);
    let apart = [mind("a", "zz"), mind("y", "z")];
    for unheld in apart {
        assert_eq!(ask(&half, unheld), Reply::Misrouted(left()), "not its all");
    }
}

#[test]
fn a_leader_that_pledges_reads_as_of_a_moment_and_moves_no_clock() {
    let replica = Fake::whole(Route::Here);
    replica.tick(10);
    add_vertex(&replica);
    replica.tick(16);
    let before = applied(&replica);
    let found = Reply::AsOf(vec![Sight::Vertex(Ok(oleaph_graph::Found::Neighbors(
        Vec::new(),
    )))]);
    for millis in [10, 15] {
        assert_eq!(ask(&replica, as_of(millis, 7)), found, "as of {millis}");
    }
    let start = Look::Start("k".into());
    let started = ask(
        &replica,
        Call::AsOf(AsOf::new(Deadline::from_millis(15), vec![start])),
    );
    let Reply::AsOf(sights) = started else {
        panic!("where a transaction starts: {started:?}")
    };
    assert!(matches!(sights[..], [Sight::Start { .. }]), "{sights:?}");
    assert_eq!(applied(&replica), before, "nothing written for it");
    let closed = Deadline::from_millis(16).before();
    assert_eq!(
        ask(&replica, as_of(16, 7)),
        Reply::Unsettled(Unsettled::Open { closed }),
        "further than it pledges"
    );
    assert_eq!(applied(&replica), before, "nor for that");
}

#[test]
fn a_read_as_of_a_moment_names_the_transaction_in_its_way() {
    let replica = Fake::whole(Route::Here);
    replica.tick(10);
    let (id, primary) = (
        oleaph_storage::TxnId::new(3),
        oleaph_storage::Primary::new(SpaceId::DEFAULT, "z"),
    );
    let deadline = Deadline::from_millis(50);
    let mut draft = oleaph_storage::Draft::new(Version::ZERO);
    draft.put("z", "1");
    let part = draft.into_part(SpaceId::DEFAULT);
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
        window: Span::FULL.into(),
    };
    assert_eq!(ask(&replica, scan), Reply::Misrouted(left()), "scan");
    let newest = Call::LatestRange(Span::FULL.into());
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
            witnesses: witnesses(),
            needed: 2,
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
        Reply::Witnessed(Witnessed::Recorded {
            term: 4,
            incarnation: 1,
        }),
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
fn a_command_that_no_log_takes_is_told_apart() {
    let large = oleaph_consensus::Error::Storage(oleaph_storage::Error::BatchTooLarge);
    assert_eq!(super::failed(large), Reply::TooLarge);
    let empty = oleaph_consensus::Error::Storage(oleaph_storage::Error::EmptyBatch);
    assert!(matches!(super::failed(empty), Reply::Failed(_)));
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
    let latest = Call::Latest(
        vec![b"m".to_vec(), b"c".to_vec(), b"x".to_vec()],
        Quota::MOST,
    );
    assert_eq!(reach(&latest), pair("c", "x"));
    let bounded = Call::LatestRange(Span::new("b", End::Before(b"d".to_vec())).unwrap().into());
    assert_eq!(reach(&bounded), pair("b", "d"));
    let open = Call::Scan {
        at: Version::ZERO,
        window: Span::new("b", End::Unbounded).unwrap().into(),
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
    let part = draft.into_part(SpaceId::DEFAULT);
    let primary = Primary::new(SpaceId::DEFAULT, "j");
    let prepare = Prepare::alone(TxnId::new(1), primary, Deadline::MAX, part).unwrap();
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
/// value, `set` writes its first argument there, `runs` tells what it is given
/// to run with, `fail` fails.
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
            b"runs" => oleaph_storage::Interpreted::Replied(crate::fixture::given(&body)),
            _ => oleaph_storage::Interpreted::Failed(b"-ERR\r\n".to_vec()),
        }
    }

    fn register(&self, _code: &[u8]) -> Result<oleaph_storage::Library, String> {
        Err("ERR no libraries".to_owned())
    }
}

fn script_call(body: &str, args: &[&str]) -> oleaph_storage::Call {
    let _given = oleaph_storage::interpret_with(oleaph_storage::Language::Lua, Arc::new(Words));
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
            at: Stamp::new(kept, Deadline::ZERO),
            reply: oleaph_storage::Interpreted::Replied(b"1".to_vec()),
            burned: 1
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

/// What a call that came to `reply` replied.
fn replied(reply: Reply) -> String {
    let Reply::Applied(Outcome::Called { reply, .. }) = reply else {
        panic!("not called: {reply:?}")
    };
    let oleaph_storage::Interpreted::Replied(bytes) = reply else {
        panic!("no reply: {reply:?}")
    };
    String::from_utf8(bytes).unwrap()
}

#[test]
fn a_call_that_only_reads_burns_more_where_only_its_caller_waits() {
    use oleaph_storage::{Access, Awaited};
    let replica = Fake::whole(Route::Here);
    let runs = |access| script_call("runs", &[]).with_access(access);
    let kept = runs(Access::Read).with_body(b"runs".to_vec());
    let asked = |call| replied(ask(&replica, Call::Propose(Command::Call(call))));
    assert_eq!(asked(kept), "1000000000 ByShard", "through the log");
    let logged = applied(&replica);
    let from = Some(Sender::new(7));
    let sent = |access| asked(runs(access).sent_from(from));
    let whose = Awaited::ByCaller(runs(Access::Read).sent_from(from).whose(0));
    assert_eq!(sent(Access::Read), format!("5000000000 {whose:?}"));
    assert_eq!(
        sent(Access::Write),
        format!("1000000000 {whose:?}"),
        "a try"
    );
    assert_eq!(applied(&replica), logged, "neither writes");
    let on_the_state = replica.read(|state| {
        let call = runs(Access::Read);
        super::answering::calling::unwritten_call(
            state,
            (
                &super::answering::Beside::default(),
                &super::answering::calling::Tracing::Untold,
            ),
            &call,
            (Deadline::ZERO, oleaph_storage::Chance::Call),
        )
    });
    let outcome = on_the_state.now_or_never().unwrap().unwrap();
    let super::answering::tried::Tried::Came(outcome) = outcome.sure() else {
        panic!("it only reads");
    };
    assert_eq!(
        replied(Reply::Applied(outcome)),
        "1000000000 ByShard",
        "the shard's writes wait for it"
    );
}

#[test]
fn a_call_that_only_reads_is_answered_beside_a_prepared_transaction() {
    use oleaph_storage::{Access, Draft, Prepare, Primary, TxnId};
    let replica = Fake::whole(Route::Here);
    let asked = |name: &str, body: Option<&str>| {
        let digest = oleaph_storage::Digest::of(b"get");
        let names = vec![name.as_bytes().to_vec()];
        let call = oleaph_storage::Call::new(digest, names, Vec::new()).with_access(Access::Read);
        let call = body
            .into_iter()
            .fold(call, |call, body| call.with_body(body.into()));
        ask(&replica, Call::Propose(Command::Call(call)))
    };
    let _registered = script_call("get", &[]);
    // Names of one slot, where the body is kept.
    let _kept = asked("{k}held", Some("get"));
    let key = oleaph_storage::group::key(b"{k}held", b"");
    let mut draft = Draft::new(applied(&replica));
    draft.put(key, "x");
    let part = draft.into_part(SpaceId::DEFAULT);
    let primary = Primary::new(SpaceId::DEFAULT, "{k}held");
    let prepare = Prepare::alone(TxnId::new(1), primary, Deadline::MAX, part).unwrap();
    let _prepared = ask(&replica, Call::Propose(Command::Prepare(prepare)));
    let held = applied(&replica);
    let free = replied(asked("{k}free", None));
    assert_eq!(free, "", "a key the transaction leaves alone");
    let refused = asked("{k}held", None);
    assert!(
        matches!(
            refused,
            Reply::Applied(Outcome::Aborted(Abort::Locked { .. }))
        ),
        "{refused:?}"
    );
    assert_eq!(applied(&replica), held, "neither wrote");
    let is_answered = |access| {
        let call = script_call("get", &["{k}free"]).with_access(access);
        let on_the_state = replica.read(move |state| {
            super::answering::calling::unwritten_call(
                state,
                (
                    &super::answering::Beside::default(),
                    &super::answering::calling::Tracing::Untold,
                ),
                &call,
                (Deadline::ZERO, oleaph_storage::Chance::Call),
            )
        });
        let outcome = on_the_state.now_or_never().unwrap().unwrap();
        matches!(outcome.sure(), super::answering::tried::Tried::Came(_))
    };
    assert!(is_answered(Access::Read), "without the log");
    assert!(!is_answered(Access::Write), "it may write what is locked");
}

#[test]
fn a_query_burns_what_a_call_that_only_reads_may() {
    let replica = with_app(Fake::whole(Route::Here), b"shop");
    let at = applied(&replica);
    let given = queried(&replica, at, NOW, ("given", &[]));
    let given = replied(given);
    assert!(given.starts_with("5000000000 ByCaller"), "{given}");
}

#[test]
fn a_call_that_its_leader_alone_answers_draws_what_nobody_knows() {
    let replica = with_app(Fake::whole(Route::Here), b"shop");
    let before = applied(&replica);
    let call = crate::fixture::call("draw", &[]);
    let drawn = ask(&replica, Call::Propose(Command::Call(call)));
    assert_eq!(replied(drawn), "Drawn");
    assert_eq!(applied(&replica), before, "nothing went through the log");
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
    let query = Query::new(at, Deadline::from_millis(now), call).unwrap();
    query
        .answer(
            replica,
            oleaph_storage::Searched::NONE,
            Deadline::from_millis(NOW),
        )
        .now_or_never()
        .unwrap()
}

#[test]
fn a_query_draws_of_what_whoever_asks_it_chose() {
    let replica = with_app(Fake::whole(Route::Here), b"shop");
    let drawn = |chance| {
        let call = crate::fixture::call("draw", &[]).with_access(oleaph_storage::Access::Read);
        let now = Deadline::from_millis(NOW);
        let query = Query::new(applied(&replica), now, call).unwrap();
        let query = query.drawing_from(chance);
        let answer = query.answer(&replica, oleaph_storage::Searched::NONE, now);
        match answer.now_or_never().unwrap() {
            Reply::Applied(Outcome::Called { reply, .. }) => Ok(reply.into_bytes()),
            Reply::Applied(Outcome::Aborted(abort)) => Err(abort),
            other @ (Reply::Map { .. } | _) => panic!("{other:?}"),
        }
    };
    let chosen = oleaph_storage::Chance::Drawn([7; 32]);
    assert_eq!(drawn(chosen), Ok(b"Drawn".to_vec()));
    let none = oleaph_storage::Chance::Missing;
    assert_eq!(drawn(none), Err(Abort::Undrawn));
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
            at: Stamp::new(at, Deadline::from_millis(now)),
            reply: oleaph_storage::Interpreted::Replied(reply.into_bytes()),
            burned: value.len().try_into().unwrap(),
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
            at: Stamp::new(at, Deadline::from_millis(NOW)),
            reply,
            burned: 0,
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
    let half = Shard::new(SpaceId::DEFAULT, ShardId::new(5), start, Epoch::new(1));
    let half = with_app(Fake::of(half, Route::Here), b"shop");
    assert_eq!(
        queried(&half, applied(&half), NOW, get),
        Reply::Misrouted(half.shard()),
        "another shard may hold some of its keys"
    );
}

#[test]
fn a_replica_tells_how_an_app_it_installed_meets_the_web() {
    use crate::Faced;
    use oleaph_storage::{Bodies, Face, Install, Reads};
    // The process knows how to run the app from here on.
    let _known = crate::fixture::call("get", &[]);
    let faced = |replica: &Fake| ask(replica, Call::Face(crate::fixture::shop().into()));
    let bare = Fake::whole(Route::Here);
    assert_eq!(faced(&bare), Reply::Refused(Abort::Uninstalled));
    assert_eq!(
        faced(&with_app(bare, b"procedures")),
        Reply::Face(
            oleaph_storage::Digest::component(b"procedures"),
            Faced::new(Face::Procedures, Bodies::DEFAULT)
        )
    );
    let handler = with_app(Fake::whole(Route::Here), b"handler");
    let met = Faced::new(Face::Handler, Bodies::DEFAULT);
    let digest = oleaph_storage::Digest::component(b"handler");
    assert_eq!(faced(&handler), Reply::Face(digest, met.clone()));
    let _chosen = handler.apply(Command::Install(Install::Reads {
        app: crate::fixture::shop(),
        reads: Reads::OneNode,
    }));
    let met = met.read_by(Reads::OneNode);
    assert_eq!(met.reads(), Reads::OneNode);
    assert_eq!(
        faced(&handler),
        Reply::Face(digest, met),
        "and how many nodes answer its reads"
    );
    let pause = Install::Pause {
        app: crate::fixture::shop(),
        pausing: "paused:/login@9".parse().unwrap(),
    };
    let _paused = handler.apply(Command::Install(pause));
    let paused = Faced::new(Face::Handler, Bodies::DEFAULT)
        .read_by(Reads::OneNode)
        .paused("/login@9".parse().unwrap());
    assert_eq!(faced(&handler), Reply::Face(digest, paused));
}

#[test]
fn a_replica_tells_what_an_app_was_built_of() {
    let bodies = oleaph_storage::Bodies::DEFAULT;
    let silent = crate::Faced::new(oleaph_storage::Face::Handler, bodies);
    assert_eq!(silent.built(), None);
    let made = silent.made(Some(b"{}".to_vec()));
    assert_eq!(made.built(), Some(b"{}".as_slice()));
}

#[test]
fn a_replica_tells_which_versions_of_an_app_it_keeps() {
    let kept = |replica: &Fake| ask(replica, Call::Editions(crate::fixture::shop()));
    let bare = Fake::whole(Route::Here);
    assert_eq!(kept(&bare), Reply::Refused(Abort::Uninstalled));
    let body = oleaph_storage::Digest::component(b"procedures");
    assert_eq!(
        kept(&with_app(bare, b"procedures")),
        Reply::Editions(
            Box::new(oleaph_storage::Editions::new(body)),
            oleaph_meta::Left::Nothing
        )
    );
}

#[test]
fn a_replica_tells_what_an_app_of_a_space_has_left_to_rewrite() {
    use oleaph_meta::Left;
    use oleaph_storage::Install;

    // The process knows how to run apps from here on.
    let _known = crate::fixture::call("get", &[]);
    let area = oleaph_storage::Prefix::new("t/");
    let app = crate::fixture::shop;
    let within = |install| Command::Install(install).under(&area).unwrap();
    let replica = Fake::whole(Route::Here);
    let first = Install::App {
        app: app(),
        body: b"procedures".to_vec(),
    };
    let _installed = replica.apply(within(first));
    let asked = || {
        let told = super::answering::query::editions(&replica, Some(&area), app());
        let Reply::Editions(_, left) = told.now_or_never().unwrap() else {
            panic!("no versions");
        };
        left
    };
    assert_eq!(asked(), Left::Nothing);
    let anew = Install::Leaving {
        app: app(),
        body: crate::fixture::ANEW.to_vec(),
        format: oleaph_data::Format::FIRST,
    };
    let _anew = replica.apply(within(anew));
    assert_eq!(asked(), Left::Some);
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
fn a_replica_of_no_committee_tells_of_no_parts_of_apps() {
    let replica = with_app(Fake::whole(Route::Here), b"handler");
    let part = oleaph_storage::Digest::component(b"handler");
    let lacking = Parting::Lacking {
        app: Some(crate::fixture::shop()),
        parts: vec![part],
    };
    for call in [lacking, Parting::Held(part)] {
        assert!(matches!(
            ask(&replica, Call::Parting(call)),
            Reply::Failed(_)
        ));
    }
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
fn who_waits_for_a_value_is_told_that_it_is_there_and_no_more() {
    let replica = Fake::whole(Route::Here);
    let keys = vec![b"list".to_vec(), b"none".to_vec()];
    let waits = Call::Await {
        keys: keys.clone(),
        within: Duration::ZERO,
    };
    let values = |call: &Call| {
        let told = ask(&replica, call.clone());
        let Reply::Values(_, values) = told else {
            panic!("{told:?}");
        };
        values
    };
    assert_eq!(values(&waits), [None, None]);
    let _put = replica.apply(Command::Kv(WriteBatch::new().put("list", "long")));
    assert_eq!(values(&waits), [Some(Vec::new()), None]);
    let latest = Call::Latest(keys, Quota::MOST);
    assert_eq!(values(&latest), [Some(b"long".to_vec()), None]);
}

#[test]
fn only_what_reads_may_be_given_up_midway() {
    let put = || Command::Kv(WriteBatch::new().put("k", "v"));
    let get = Call::Get {
        at: Version::ZERO,
        key: b"k".to_vec(),
    };
    for (call, only_reads) in [
        (get.clone(), true),
        (Call::Latest(vec![b"k".to_vec()], Quota::MOST), true),
        (Call::Certified(Box::new(get)), true),
        (Call::Propose(put()), false),
        (Call::Submit(vec![1]), false),
        (Call::Certified(Box::new(Call::Begin)), false),
    ] {
        assert_eq!(call.only_reads(), only_reads, "{call:?}");
        let request = Request::Shard(ShardId::new(3), call);
        assert_eq!(request.only_reads(), only_reads, "{request:?}");
    }
    assert!(!Request::Map.only_reads());
}

#[test]
fn a_replica_alone_keeps_no_chunks() {
    let replica = Fake::new(Route::Here);
    let chunk = Chunk::new(b"abc".to_vec()).unwrap();
    let any = Call::Share(crate::Sharing::Any(chunk.name()));
    assert_eq!(ask(&replica, any), Reply::NoReplica);
}

#[test]
fn only_a_read_or_a_status_is_certified() {
    let certified = |call: Call| Request::Shard(ShardId::new(3), Call::Certified(Box::new(call)));
    let scan = Call::Scan {
        at: Version::new(1),
        window: Span::FULL.into(),
    };
    for call in [
        Call::Begin,
        scan,
        Call::Latest(vec![b"k".to_vec()], Quota::MOST),
    ] {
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
        Call::Mails(Sought::past(None, &"bot".parse().unwrap(), None)),
        Call::Propose(Command::Kv(WriteBatch::new().put("k", "v"))),
        Call::Latest(vec![b"j".to_vec(), b"k".to_vec()], Quota::MOST),
    ] {
        assert!(!call.is_provable(), "{call:?}");
        let bytes = certified(call.clone()).encode().unwrap();
        assert!(Request::decode(&bytes).is_err(), "{call:?}");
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
        ask(&replica, Call::Deliver([message].into(), Vec::new())),
        Reply::Failed(_)
    ));
    assert!(matches!(
        ask(
            &replica,
            Call::Mails(Sought::past(None, &"bot".parse().unwrap(), None))
        ),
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
        .missing(&none.sure().unwrap().unwrap())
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
    for moved in [Moved::Piece(None), Moved::Unready] {
        let reply = Reply::Moved(Box::new(moved));
        assert_eq!(Reply::decode(&reply.encode().unwrap()), Ok(reply));
    }
}

#[test]
fn how_well_texts_go_with_words_reads_back() {
    let fits = [(7, 2.5), (3, 0.25)].map(|(node, score)| crate::Fit::new(vertex(1, node), score));
    let fits = crate::Fits::new(vec![fits.to_vec(), Vec::new()]);
    for told in [None, Some(crate::Fits::default()), Some(fits.by([1; 32]))] {
        let reply = Reply::Worded(told);
        assert_eq!(Reply::decode(&reply.encode().unwrap()), Ok(reply));
    }
}
