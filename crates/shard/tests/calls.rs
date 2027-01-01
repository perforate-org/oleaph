//! Calls that read and change the graph of the shard they run on, beside
//! its keys.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test code: a failure should panic with context"
)]

use std::collections::BTreeMap;
use std::ops::Bound;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use blake3 as _;
use lara_graph::{Direction, EdgeLabel, NodeLabel};
use oleaph_codec as _;
use oleaph_graph::{
    Answer, Applied as GraphApplied, Change, Common, EdgeIntent, EdgeIntents, Ends, Finding, Found,
    GlobalVertexId, GraphRead, Neighbors, Place, Spot, Spots, Step, Vgp,
};
use oleaph_shard::{Applied, Glance, Reading, Shard, ShardId, ShardState, SpaceId, Split};
use oleaph_storage::group::beside;
use oleaph_storage::{
    Abort, Access, AppName, Body, Call, Calling, Command, Curb, Deadline, Digest, Draft, Duty,
    Graphing as _, Hand, Install, Interpret, Interpreted, KvState, Language, Library, Memory,
    Noted, Outcome, Passage, Prepare, Primary, Span, Spans, Stamp, Sure as _, TxnId, Unread,
    Unreadable, Version, Witness, WriteBatch, interpret_with,
};
use proptest as _;
use tempfile as _;
use thiserror as _;

#[path = "calls/across.rs"]
mod across;

const SPACE: SpaceId = SpaceId::DEFAULT;
const FOLLOWS: EdgeLabel = EdgeLabel::new(3);

/// What a call does on its session: its reply, or how it fails.
type Does = Arc<dyn Fn(&mut Calling<'_, '_>) -> Result<Interpreted, Unread> + Send + Sync>;

/// What the procedure of each name does.
static DOES: LazyLock<Mutex<BTreeMap<Vec<u8>, Does>>> = LazyLock::new(Mutex::default);

/// Runs a procedure as [`DOES`] says.
struct Doing;

impl Interpret for Doing {
    fn interpret(
        &self,
        _body: Body<'_>,
        call: &Call,
        session: &mut Calling<'_, '_>,
    ) -> Interpreted {
        let name = call.procedure_name().unwrap();
        let does = Arc::clone(DOES.lock().unwrap().get(name).unwrap());
        does(session).unwrap_or_else(|unread| Interpreted::Failed(unread.to_string().into()))
    }

    /// The body of an app names what its setup does.
    fn own(
        &self,
        duty: Duty,
        body: Body<'_>,
        _call: &Call,
        session: &mut Calling<'_, '_>,
    ) -> Option<Interpreted> {
        if duty != Duty::Setup {
            return None;
        }
        let does = Arc::clone(DOES.lock().unwrap().get(body.bytes())?);
        let done = does(session);
        Some(done.unwrap_or_else(|unread| Interpreted::Failed(unread.to_string().into())))
    }

    fn register(&self, _code: &[u8]) -> Result<Library, String> {
        Err("no libraries".to_owned())
    }
}

/// A new procedure that does `does`: its name.
fn procedure(
    does: impl Fn(&mut Calling<'_, '_>) -> Result<Interpreted, Unread> + Send + Sync + 'static,
) -> Vec<u8> {
    let _given = interpret_with(Language::Wasm, Arc::new(Doing));
    let mut all = DOES.lock().unwrap();
    let name = all.len().to_string().into_bytes();
    let _none = all.insert(name.clone(), Arc::new(does));
    name
}

/// A call that does `does`, by no app.
fn call(
    does: impl Fn(&mut Calling<'_, '_>) -> Result<Interpreted, Unread> + Send + Sync + 'static,
) -> Call {
    let body = b"doing".to_vec();
    let digest = Digest::component(&body);
    Call::procedure(digest, procedure(does), Vec::new(), Vec::new()).with_body(body)
}

const fn done() -> Interpreted {
    Interpreted::Replied(Vec::new())
}

/// A shard and the clock its commands are stamped with.
struct Side {
    state: ShardState,
    /// The place of its last command in its log.
    applied: u64,
    clock: u64,
}

impl Side {
    fn new() -> Self {
        let state = ShardState::new(Shard::whole(SPACE, ShardId::new(1)), KvState::default());
        Self {
            state,
            applied: 0,
            clock: 0,
        }
    }

    /// Applies `command` a moment after the last.
    fn apply(&mut self, command: Command) -> Outcome {
        self.clock = self.clock.checked_add(1).unwrap();
        self.apply_now(command)
    }

    /// Applies `command` at the moment of the last, so that the clock alone
    /// makes no version.
    fn apply_now(&mut self, command: Command) -> Outcome {
        self.apply_telling(command).0
    }

    /// Applies `command` as [`Side::apply_now`] does: its outcome, and the
    /// partitions it is told to have changed.
    fn apply_telling(&mut self, command: Command) -> (Outcome, Vec<Vgp>) {
        self.applied = self.applied.checked_add(1).unwrap();
        let version = Version::new(self.applied);
        let moment = Deadline::from_millis(self.clock);
        let mut changed = Vec::new();
        let noted = |noted: Noted<'_>| {
            if let Noted::Partition(vgp) = noted {
                changed.push(vgp);
            }
        };
        let applied = self.state.apply_noting(version, moment, command, noted);
        let Applied::Data(outcome) = applied.sure() else {
            panic!("the shard holds what it is told of");
        };
        (outcome, changed)
    }

    /// Runs a call that replies nothing.
    fn call(&mut self, call: Call) -> Outcome {
        self.apply(Command::Call(call))
    }

    /// A new vertex of `vgp`.
    fn vertex(&mut self, vgp: u32) -> GlobalVertexId {
        let change = Change::AddNode {
            vgp: Vgp::new(vgp),
            labels: Vec::new(),
        };
        let outcome = self.apply(Command::Graph(change));
        let Outcome::Graphed {
            answer: Answer::Applied(GraphApplied::Added(vertex)),
            ..
        } = outcome
        else {
            panic!("{outcome:?}");
        };
        vertex
    }

    /// The outcome of a call that just replied nothing.
    const fn replied(&self) -> Outcome {
        self.burning(0)
    }

    /// The same of one that burned `burned`.
    const fn burning(&self, burned: u64) -> Outcome {
        Outcome::Called {
            at: Stamp::new(self.state.kv().version(), Deadline::from_millis(self.clock)),
            reply: done(),
            burned,
        }
    }

    /// What `vertex` leads to.
    fn followed(&self, vertex: GlobalVertexId) -> Finding {
        self.state.graph().read(&leaving(vertex))
    }
}

const fn leaving(vertex: GlobalVertexId) -> GraphRead {
    GraphRead::Neighbors(Neighbors::new(vertex, FOLLOWS, Direction::Outgoing))
}

const fn found(vertices: Vec<GlobalVertexId>) -> Found {
    Found::Neighbors(vertices)
}

/// The call that adds an edge from `a` to `b`.
fn linking(a: GlobalVertexId, b: GlobalVertexId) -> Call {
    call(move |session| {
        let answer = session.change_graph(Change::AddEdge(Ends::new(a, FOLLOWS, b)))?;
        assert_eq!(answer, Answer::Applied(GraphApplied::Linked), "linked");
        assert_eq!(
            session.read_graph(&leaving(a))?,
            Ok(found(vec![b])),
            "its own"
        );
        Ok(done())
    })
}

/// A transaction not decided yet that adds an edge from `a` to `b`.
fn prepared(side: &Side, a: GlobalVertexId, b: GlobalVertexId) -> Command {
    let edges: EdgeIntents = EdgeIntent::link(Ends::new(a, FOLLOWS, b)).into();
    let part = Draft::new(side.state.kv().version()).into_part(SPACE);
    let primary = Primary::new(SPACE, Vec::new());
    let expires = Deadline::from_millis(1_000_000);
    let prepare = Prepare::alone(TxnId::new(1), primary, expires, part.changing(edges));
    Command::Prepare(prepare.unwrap())
}

#[test]
fn a_call_changes_the_graph_at_its_version() {
    let mut side = Side::new();
    let (a, b) = (side.vertex(1), side.vertex(2));
    let linked = side.apply_now(Command::Call(linking(a, b)));
    assert_eq!(linked, side.replied());
    assert_eq!(side.followed(a), Ok(found(vec![b])));
    assert_eq!(side.state.kv().version(), Version::new(3), "it moved on");
    let _later = side.vertex(5);
    let reading = Reading::from(&side.state);
    let as_of = |moment| reading.graph_as_of(Deadline::from_millis(moment), &leaving(a));
    assert_eq!(as_of(1), Ok(Ok(found(Vec::new()))), "before the call");
    assert_eq!(as_of(2), Ok(Ok(found(vec![b]))), "with it");
    let reads = [leaving(a), leaving(b)];
    let each = reading.graph_each_as_of(Deadline::from_millis(2), &reads);
    let both = vec![Ok(found(vec![b])), Ok(found(Vec::new()))];
    assert_eq!(each, Ok(both), "each in its place");
    let common = Common::new([a, a], Step::new(FOLLOWS, Direction::Outgoing));
    let shared = |moment| reading.common_as_of(Deadline::from_millis(moment), &common);
    assert_eq!(shared(1), Ok(Ok(Vec::new())), "nothing before the call");
    assert_eq!(shared(2), Ok(Ok(vec![b])), "all, with itself");
}

#[test]
fn a_call_that_only_reads_the_graph_makes_no_version() {
    let mut side = Side::new();
    let a = side.vertex(1);
    let read = side.apply_now(Command::Call(call(move |session| {
        assert_eq!(session.read_graph(&leaving(a))?, Ok(found(Vec::new())));
        Ok(done())
    })));
    assert_eq!(read, side.replied());
    assert_eq!(side.state.kv().version(), Version::new(1));
}

#[test]
fn a_call_that_failed_changes_nothing() {
    let mut side = Side::new();
    let (a, b) = (side.vertex(1), side.vertex(2));
    let linked = side.apply_now(Command::Call(call(move |session| {
        let _linked = session.change_graph(Change::AddEdge(Ends::new(a, FOLLOWS, b)))?;
        Ok(Interpreted::Failed(b"no".to_vec()))
    })));
    assert!(matches!(
        linked,
        Outcome::Called {
            reply: Interpreted::Failed(_),
            ..
        }
    ));
    assert_eq!(side.followed(a), Ok(found(Vec::new())));
    assert_eq!(side.state.kv().version(), Version::new(2), "nor a version");
}

/// Installs `app` on `side`, granted `grants`.
fn install(side: &mut Side, app: &AppName, grants: &str) {
    let _installed = side.apply(Command::Install(Install::App {
        app: app.clone(),
        body: b"doing".to_vec(),
    }));
    let _granted = side.apply(Command::Install(Install::Grants {
        app: app.clone(),
        grants: grants.parse().unwrap(),
    }));
}

/// An app that stores more than it may reads the graph and changes it no
/// more.
#[test]
fn an_app_that_is_full_only_reads_the_graph() {
    let mut side = Side::new();
    let (a, b) = (side.vertex(1), side.vertex(2));
    let app: AppName = "notes".parse().unwrap();
    install(&mut side, &app, "write-graph");
    let _curbed = side.apply(Command::Install(Install::Curb {
        app: app.clone(),
        curb: Curb::Full,
    }));
    let run = |name| Call::app(app.clone(), name, Vec::new(), Vec::new());
    let read = side.call(run(procedure(move |session| {
        let _found = session.read_graph(&leaving(a))?;
        Ok(done())
    })));
    assert_eq!(read, side.replied());
    let changed = side.call(run(procedure(move |session| {
        let _linked = session.change_graph(Change::AddEdge(Ends::new(a, FOLLOWS, b)))?;
        Ok(done())
    })));
    assert_eq!(changed, Outcome::Aborted(Abort::Full));
    assert_eq!(side.followed(a), Ok(found(Vec::new())));
}

/// An app reaches the graph as its grants say.
#[test]
fn an_app_reaches_the_graph_it_is_granted() {
    let ungranted = Outcome::Aborted(Abort::Ungranted);
    // What it may be granted, and whether it then reads and changes it.
    for (grants, reads, changes) in [
        ("read:users/", false, false),
        ("read-graph", true, false),
        ("write-graph", true, true),
    ] {
        let mut side = Side::new();
        let (a, b) = (side.vertex(1), side.vertex(2));
        let app: AppName = "notes".parse().unwrap();
        install(&mut side, &app, grants);
        let reading = procedure(move |session| {
            let _found = session.read_graph(&leaving(a))?;
            Ok(done())
        });
        let changing = procedure(move |session| {
            let _linked = session.change_graph(Change::AddEdge(Ends::new(a, FOLLOWS, b)));
            // What it does once it was stopped does not matter.
            Ok(done())
        });
        let run = |name| Call::app(app.clone(), name, Vec::new(), Vec::new());
        let read = side.call(run(reading));
        let expected = if reads {
            side.replied()
        } else {
            ungranted.clone()
        };
        assert_eq!(read, expected, "{grants}");
        let changed = side.call(run(changing.clone()));
        let then = if changes {
            side.replied()
        } else {
            ungranted.clone()
        };
        assert_eq!(changed, then, "{grants}");
        let edges = if changes { vec![b] } else { Vec::new() };
        assert_eq!(side.followed(a), Ok(found(edges)), "{grants}");
        let query = side.call(run(changing).with_access(Access::Read));
        assert_eq!(query, ungranted, "one that may not write, {grants}");
    }
}

/// A call waits for a transaction not decided yet that changes an edge of a
/// vertex it read, or that a vertex it changed has.
#[test]
fn a_call_waits_for_an_edge_not_decided_yet() {
    let mut side = Side::new();
    let (a, b, c) = (side.vertex(1), side.vertex(2), side.vertex(3));
    let prepare = prepared(&side, a, b);
    assert!(matches!(side.apply(prepare), Outcome::Prepared { .. }));
    let read = side.call(call(move |session| {
        let _found = session.read_graph(&leaving(a))?;
        Ok(done())
    }));
    assert!(
        matches!(read, Outcome::Aborted(Abort::Held { .. })),
        "{read:?}"
    );
    let elsewhere = side.call(call(move |session| {
        let _found = session.read_graph(&leaving(c))?;
        Ok(done())
    }));
    assert_eq!(elsewhere, side.replied(), "no edge of its own");
}

/// While a span is held still to be handed over, no call touches its
/// partitions.
#[test]
fn a_call_waits_for_a_partition_held_still() {
    let mut side = Side::new();
    let (a, b) = (side.vertex(1), side.vertex(2));
    let slot = |slot| beside(Vgp::new(slot)).to_vec();
    let span = Span::new(slot(1), oleaph_storage::End::Before(slot(2))).unwrap();
    let passage = Passage::new(
        TxnId::new(7),
        Primary::new(SPACE, slot(5000)),
        Deadline::from_millis(1_000_000),
        span,
    );
    let still = side.apply(Command::Hand(Hand::Still(passage)));
    assert!(!matches!(still, Outcome::Aborted(_)), "{still:?}");
    let linked = side.call(linking(a, b));
    assert!(matches!(linked, Outcome::Aborted(_)), "{linked:?}");
    assert_eq!(side.followed(a), Ok(found(Vec::new())));
    let looped = side.call(linking(b, b));
    assert_eq!(looped, side.replied(), "the other partition");
}

/// A call reaches the partitions of its shard alone.
#[test]
fn a_call_that_reaches_past_its_shard_stops() {
    let mut side = Side::new();
    let (a, b) = (side.vertex(1), side.vertex(9000));
    let at = beside(Vgp::new(8192)).to_vec();
    let split = Split::new(at, ShardId::new(2), side.state.shard().epoch());
    let halves = side.state.split(&split, Memory::default());
    let (_halves, _right) = halves.sure().unwrap();
    let ungraphed = Outcome::Aborted(Abort::Ungraphed);
    let read = side.call(call(move |session| {
        let _found = session.read_graph(&leaving(b))?;
        Ok(done())
    }));
    assert_eq!(read, ungraphed);
    let linked = side.call(call(move |session| {
        let _linked = session.change_graph(Change::AddEdge(Ends::new(a, FOLLOWS, b)));
        Ok(done())
    }));
    assert_eq!(linked, ungraphed, "nor halfway");
    let listed = side.call(call(|session| {
        let _listed = session.list_graph(None)?;
        Ok(done())
    }));
    assert_eq!(listed, ungraphed, "nor the vertices of all");
    let beside = [1, 9000].map(|vgp| [&beside(Vgp::new(vgp))[..], b"R"].concat());
    let records = side.call(call(move |session| {
        let _values = session.read_beside(&beside)?;
        Ok(done())
    }));
    assert_eq!(records, ungraphed, "nor what is beside them");
    assert_eq!(side.followed(a), Ok(found(Vec::new())));
}

/// What a graph has beside its edges: the vertices, and the keys beside them.
#[test]
fn an_app_lists_vertices_and_reads_beside_them_as_it_is_granted() {
    let beside = [&beside(Vgp::new(1))[..], b"R"].concat();
    let put = |value: &str| Command::Kv(WriteBatch::new().put(beside.as_slice(), value));
    for (grants, may) in [("read:users/", false), ("read-graph", true)] {
        let mut side = Side::new();
        let (a, b) = (side.vertex(1), side.vertex(2));
        assert!(matches!(side.apply(put("1")), Outcome::Committed(_)));
        let app: AppName = "notes".parse().unwrap();
        install(&mut side, &app, grants);
        let run = |name| Call::app(app.clone(), name, Vec::new(), Vec::new());
        let listing = run(procedure(move |session| {
            assert_eq!(session.list_graph(None)?, Some(vec![a, b]));
            Ok(done())
        }));
        let keys = [beside.clone()];
        let reading = run(procedure(move |session| {
            assert_eq!(session.read_beside(&keys)?, [Some(b"1".to_vec())]);
            Ok(done())
        }));
        // The value that it read is a byte long.
        for (call, burned) in [(listing, 0), (reading, 1)] {
            let outcome = side.call(call);
            let ungranted = Outcome::Aborted(Abort::Ungranted);
            let expected = if may { side.burning(burned) } else { ungranted };
            assert_eq!(outcome, expected, "{grants}");
        }
    }
}

/// A transaction not decided yet holds back a call that lists what it adds,
/// or reads beside a vertex what it writes.
#[test]
fn a_call_waits_for_what_is_beside_edges_not_decided_yet() {
    let mut side = Side::new();
    let (a, _) = (side.vertex(1), side.vertex(2));
    let [one, two] = [1, 2].map(|vgp| [&beside(Vgp::new(vgp))[..], b"R"].concat());
    let mut draft = Draft::new(side.state.kv().version());
    draft.put(one.clone(), "1");
    let tag = NodeLabel::new(2);
    let label = Change::AddNodeLabel {
        vertex: a,
        label: tag,
    };
    let part = draft.into_part(SPACE);
    let part = part.changing(EdgeIntents::of(&label).unwrap());
    let primary = Primary::new(SPACE, Vec::new());
    let prepare = Prepare::alone(
        TxnId::new(1),
        primary,
        Deadline::from_millis(1_000_000),
        part,
    );
    let prepared = side.apply(Command::Prepare(prepare.unwrap()));
    assert!(matches!(prepared, Outcome::Prepared { .. }), "{prepared:?}");
    let mut reads = |key: Vec<u8>| {
        side.call(call(move |session| {
            let _value = session.read_beside(std::slice::from_ref(&key))?;
            Ok(done())
        }))
    };
    let locked = reads(one);
    assert!(
        matches!(locked, Outcome::Aborted(Abort::Locked { .. })),
        "{locked:?}"
    );
    let another = reads(two);
    assert_eq!(another, side.replied(), "another key");
    let mut lists = |of| {
        side.call(call(move |session| {
            let _listed = session.list_graph(Some(of))?;
            Ok(done())
        }))
    };
    let held = lists(tag);
    assert!(
        matches!(held, Outcome::Aborted(Abort::Held { .. })),
        "{held:?}"
    );
    let other = lists(NodeLabel::new(3));
    assert_eq!(other, side.replied(), "another label");
}

/// The edges of several vertices are read if they are no more than so many
/// between them.
#[test]
fn a_call_reads_as_many_edges_as_it_says() {
    let mut side = Side::new();
    let (a, b) = (side.vertex(1), side.vertex(2));
    for (from, to) in [(a, b), (a, a), (b, a)] {
        let _linked = side.apply(Command::Graph(Change::AddEdge(Ends::new(
            from, FOLLOWS, to,
        ))));
    }
    let read = side.call(call(move |session| {
        let reads = [leaving(a), leaving(b)];
        let mut within = |most| session.read_graph_within(&reads, most);
        assert_eq!(within(2)?, None);
        assert_eq!(within(1)?, None, "of the first alone");
        let found = within(3)?.map(|found| found.len());
        assert_eq!(found, Some(2));
        let between = [GraphRead::Between(Ends::new(a, FOLLOWS, b))];
        assert_eq!(session.read_graph_within(&between, 0)?, None);
        assert!(session.read_graph_within(&between, 1)?.is_some());
        Ok(done())
    }));
    assert_eq!(read, side.replied());
}

#[test]
fn a_look_lists_the_vertices_there_were() {
    let mut side = Side::new();
    let a = side.vertex(1);
    let before = side.state.kv().version();
    let b = side.vertex(2);
    let listed = |at| Reading::from(&side.state).look(at).list(None);
    assert_eq!(listed(before), Ok(Some(vec![a])));
    assert_eq!(listed(side.state.kv().version()), Ok(Some(vec![a, b])));
    let look = Reading::from(&side.state).look(before);
    let holds = |keys: &Spans| keys.contains(b"a");
    assert!(look.keys().is_some_and(holds), "it says whose graph it is");
}

/// Adds a vertex near `near`: where it went.
fn add(session: &mut Calling<'_, '_>, near: &[GlobalVertexId]) -> Vgp {
    let place = session.place(near).unwrap();
    let labels = Vec::new();
    let answer = session.change_graph(Change::PlaceNode { place, labels });
    let Ok(Answer::Applied(GraphApplied::Added(vertex))) = answer else {
        panic!("{answer:?}");
    };
    vertex.vgp()
}

#[test]
fn a_call_puts_its_vertices_together_and_near_their_neighbors() {
    let mut side = Side::new();
    let at = beside(Vgp::new(8192)).to_vec();
    let split = Split::new(at, ShardId::new(2), side.state.shard().epoch());
    let halves = side.state.split(&split, Memory::default());
    let (_halves, right) = halves.sure().unwrap();
    side.state = right;
    let neighbor = side.vertex(9000);
    let elsewhere = GlobalVertexId::new(Vgp::new(5), lara_graph::NodeId::new(0));
    for _ in 0..32 {
        let added = side.call(call(move |session| {
            let first = add(session, &[]);
            assert!((8192..Vgp::COUNT).contains(&first.get()), "of its shard");
            assert_eq!(add(session, &[]), first, "with the one before");
            assert_eq!(add(session, &[neighbor]), neighbor.vgp());
            assert_eq!(add(session, &[elsewhere, neighbor]), neighbor.vgp());
            assert_eq!(
                add(session, &[elsewhere]),
                neighbor.vgp(),
                "near none it may be"
            );
            Ok(Interpreted::Replied(first.get().to_be_bytes().to_vec()))
        }));
        assert!(
            matches!(
                added,
                Outcome::Called {
                    reply: Interpreted::Replied(_),
                    ..
                }
            ),
            "{added:?}"
        );
    }
    let used: Vec<_> = side
        .state
        .graph()
        .footprints()
        .map(|(vgp, _)| vgp.get())
        .collect();
    let quarter = 1 << 19;
    assert_eq!(
        used,
        [9000, quarter, 2 * quarter, 3 * quarter],
        "few while they are small: the shard's three of the first four, and the neighbor's"
    );
}

/// The spots of the graph that a read looked at.
#[derive(Debug, Default)]
struct Looked(Mutex<Vec<Spots>>);

impl Witness for Looked {
    fn key(&self, _key: &[u8]) {}

    fn keys(&self, _start: Bound<&[u8]>, _end: Bound<&[u8]>) {}

    fn spots(&self, spots: Spots) {
        self.0.lock().unwrap().push(spots);
    }

    fn expires(&self, _deadline: Deadline) {}
}

#[test]
fn a_witness_is_told_what_of_the_graph_a_look_looks_at() {
    let mut side = Side::new();
    let (a, b) = (side.vertex(1), side.vertex(2));
    let _linked = side.call(linking(a, b));
    let looked = Looked::default();
    let mut look = { Reading::from(&side.state).witnessed(Some(&looked)) }.look(Version::new(3));
    let of = |read: &GraphRead| Spot::read_by(read).unwrap();
    let _found = look.read(&leaving(a)).unwrap();
    let _each = look.read_each(&[leaving(b), leaving(a)]).unwrap();
    let told = looked.0.lock().unwrap().split_off(0);
    assert_eq!(told, [of(&leaving(a)), of(&leaving(b)), of(&leaving(a))]);
    assert_eq!(look.list(None), Ok(Some(vec![a, b])));
    assert!(!looked.0.lock().unwrap().is_empty(), "a list");
}

/// A call that only reads as of a version sees the graph of it, if the
/// replica remembers, and changes nothing.
#[test]
fn a_look_sees_the_graph_as_of_its_version() {
    let mut side = Side::new();
    let (a, b) = (side.vertex(1), side.vertex(2));
    let _linked = side.call(linking(a, b));
    let reading = Reading::from(&side.state);
    let read = |at, vertex| reading.look(Version::new(at)).read(&leaving(vertex));
    assert_eq!(read(2, a), Ok(Ok(found(Vec::new()))));
    assert_eq!(read(3, a), Ok(Ok(found(vec![b]))));
    let each = [leaving(a), leaving(b)];
    let read_each = |at| reading.look(Version::new(at)).read_each(&each);
    let nothing = || Ok(found(Vec::new()));
    assert_eq!(read_each(2), Ok(vec![nothing(), nothing()]));
    assert_eq!(read_each(3), Ok(vec![Ok(found(vec![b])), nothing()]));
    let sketched = reading.sketch().read_each(&each);
    assert_eq!(sketched, Ok(vec![Ok(found(vec![b])), nothing()]));
    let mut look = reading.look(Version::new(3));
    let change = Change::AddEdge(Ends::new(a, FOLLOWS, b));
    assert_eq!(look.make(change), Err(Abort::Ungranted));
    assert_eq!(look.place(&[a]), Err::<Place, _>(Abort::Ungranted));
    assert!(look.touched().is_read_only());

    let chunks: Result<Vec<_>, _> = side.state.chunks_after(None).collect();
    let chunks = chunks.unwrap();
    let restored = ShardState::assemble(chunks.iter().map(|(chunk, _)| chunk.as_slice()));
    let mut restored = restored.unwrap();
    let looked = Reading::from(&restored)
        .look(Version::new(2))
        .read(&leaving(a));
    assert_eq!(
        looked,
        Err(Abort::Unreadable(Unreadable::Forgotten {
            at: Version::new(2),
            horizon: Version::new(3),
        }))
    );
    let at = beside(Vgp::new(1)).to_vec();
    let split = Split::new(at, ShardId::new(2), restored.shard().epoch());
    let halves = restored.split(&split, Memory::default());
    let (_halves, _right) = halves.sure().unwrap();
    let each = Reading::from(&restored)
        .look(Version::new(3))
        .read_each(&each);
    assert_eq!(each, Err(Abort::Ungraphed), "one of them given away");
    let away = Reading::from(&restored)
        .look(Version::new(3))
        .read(&leaving(a));
    assert_eq!(away, Err(Abort::Ungraphed), "given away");
}

/// So does one as of a moment, which a client asks for.
#[test]
fn a_glance_sees_the_graph_as_of_its_moment() {
    let mut side = Side::new();
    let (a, b) = (side.vertex(1), side.vertex(2));
    let _linked = side.call(linking(a, b));
    let _after = side.vertex(3);
    let at = |millis| Glance::new(Reading::from(&side.state), Deadline::from_millis(millis));
    let each = [leaving(a), leaving(b)];
    let nothing = || Ok(found(Vec::new()));
    let followed = || Ok(found(vec![b]));
    assert_eq!(at(2).read(&leaving(a)), Ok(nothing()));
    assert_eq!(at(3).read(&leaving(a)), Ok(followed()));
    assert_eq!(at(2).read_each(&each), Ok(vec![nothing(), nothing()]));
    assert_eq!(at(3).read_each(&each), Ok(vec![followed(), nothing()]));
    assert_eq!(at(1).list(None), Ok(Some(vec![a])));
    assert_eq!(at(3).list(None), Ok(Some(vec![a, b])));
    assert_eq!(at(3).keys(), Some(side.state.shard().keys()));
    assert_eq!(at(3).place(&[a]), Err::<Place, _>(Abort::Ungranted));
    assert!(at(3).touched().is_read_only());
}

/// The app whose setup does `does`, as `app` to install.
fn set_up_by(
    app: &AppName,
    does: impl Fn(&mut Calling<'_, '_>) -> Result<Interpreted, Unread> + Send + Sync + 'static,
) -> Command {
    Command::Install(Install::App {
        app: app.clone(),
        body: procedure(does),
    })
}

/// Has `side` grant `app` that it may write the graph.
fn granting(side: &mut Side, app: &AppName) {
    let grants = Install::Grants {
        app: app.clone(),
        grants: "write-graph".parse().unwrap(),
    };
    let granted = side.apply(Command::Install(grants));
    assert!(matches!(granted, Outcome::Committed(_)), "{granted:?}");
}

#[test]
fn a_setup_changes_the_graph_only_when_it_ends() {
    let app: AppName = "shop".parse().unwrap();
    let mut side = Side::new();
    let (a, b) = (side.vertex(1), side.vertex(1));
    granting(&mut side, &app);
    let links = move |session: &mut Calling<'_, '_>| {
        session.change_graph(Change::AddEdge(Ends::new(a, FOLLOWS, b)))
    };
    let failed = side.apply(set_up_by(&app, move |session| {
        let _linked = links(session)?;
        Ok(Interpreted::Failed(b"no".to_vec()))
    }));
    assert_eq!(failed, Outcome::Aborted(Abort::Unstarted(b"no".to_vec())));
    assert_eq!(side.followed(a), Ok(found(Vec::new())));
    let set_up = side.apply(set_up_by(&app, move |session| {
        let _linked = links(session)?;
        Ok(done())
    }));
    assert!(matches!(set_up, Outcome::Committed(_)), "{set_up:?}");
    assert_eq!(side.followed(a), Ok(found(vec![b])));
}

#[test]
fn only_the_shard_of_an_apps_first_key_sets_it_up() {
    let app: AppName = "shop".parse().unwrap();
    let ran = Arc::new(AtomicU32::new(0));
    let counts = Arc::clone(&ran);
    let install = set_up_by(&app, move |_session| {
        let _before = counts.fetch_add(1, Ordering::Relaxed);
        Ok(done())
    });
    let mut left = Side::new();
    let whole = Shard::whole(SPACE, ShardId::new(1));
    let split = Split::new(b"b".to_vec(), ShardId::new(2), whole.epoch());
    let halves = whole.split(&split).unwrap();
    let mut right = Side::new();
    left.state = ShardState::new(halves.left().clone(), KvState::default());
    right.state = ShardState::new(halves.right().clone(), KvState::default());
    let _right = right.apply(install.clone());
    assert_eq!(
        ran.load(Ordering::Relaxed),
        0,
        "it holds none of the app's keys"
    );
    let _left = left.apply(install.clone());
    let _again = left.apply(install);
    assert_eq!(ran.load(Ordering::Relaxed), 1);
}
