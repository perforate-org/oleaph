//! Edges between two shards, changed in two phases, against one list of
//! the changes in the order of the moments they committed at: whatever
//! order the shards hear in, each end shows the edges of that list as of
//! every moment its shard closed, and a shard that says an edge or a
//! vertex is not there is right.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "test code: a failure should panic with context"
)]

use lara_graph::{Direction, EdgeLabel};
use oleaph_codec as _;
use oleaph_graph::{
    Answer, AnyProperty, Applied as GraphApplied, Change, EdgeIntent, EdgeIntents, EdgeValue, Ends,
    Failure, Found, GlobalVertexId, GraphRead, Neighbors, PropertyType, PropertyValue, Refusal,
    Removal, Vgp,
};
use oleaph_shard::{Applied, Reading, Shard, ShardId, ShardState, SpaceId, Split};
use oleaph_storage::group::beside;
use oleaph_storage::{
    Abort, AppName, Collect, Command, Deadline, Decide, Decided, Decision, Digest, Draft, Install,
    KvState, Memory, Moments, Noted, Outcome, Outline, Part, Prepare, Primary, Sure as _, TxnId,
    Version, Whole,
};
use proptest::prelude::*;
use tempfile as _;
use thiserror as _;

const SPACE: SpaceId = SpaceId::DEFAULT;
const FOLLOWS: EdgeLabel = EdgeLabel::new(3);
const EXPIRES: Deadline = Deadline::from_millis(1_000_000);

/// A shard and the clock its commands are stamped with.
struct Side {
    state: ShardState,
    /// The place of its last command in its log.
    applied: u64,
    clock: u64,
}

impl Side {
    fn apply(&mut self, command: Command) -> Outcome {
        self.applied += 1;
        let version = Version::new(self.applied);
        let moment = Deadline::from_nanos(self.clock);
        let applied = self.state.apply_noting(version, moment, command, |_| {});
        let Applied::Data(outcome) = applied.sure() else {
            panic!("the shard holds what it is told of");
        };
        outcome
    }

    /// What the graph answers to a change on this shard alone.
    fn change(&mut self, change: Change) -> Answer {
        let outcome = self.apply(Command::Graph(change));
        let Outcome::Graphed { answer, .. } = outcome else {
            panic!("{outcome:?}");
        };
        answer
    }

    /// How many labels more `vertex` takes for certain.
    fn room(&self, vertex: GlobalVertexId) -> u32 {
        let graph = self.state.graph().graph(vertex.vgp()).unwrap();
        graph.label_room(vertex.node())
    }

    /// What `vertex` is next to as of `moment`, sorted: nothing when it is
    /// not there.
    fn read(
        &self,
        vertex: GlobalVertexId,
        way: Direction,
        moment: u64,
    ) -> Option<Vec<GlobalVertexId>> {
        let read = GraphRead::Neighbors(Neighbors::new(vertex, FOLLOWS, way));
        match Reading::from(&self.state).graph_as_of(Deadline::from_nanos(moment), &read) {
            Ok(Ok(Found::Neighbors(mut found))) => {
                found.sort_unstable();
                Some(found)
            }
            Ok(Err(refusal)) if refusal == missing(vertex) => None,
            other => panic!("{other:?}"),
        }
    }
}

/// Why a graph refuses what names `vertex`, which is not there.
const fn missing(vertex: GlobalVertexId) -> Refusal {
    Refusal::Failed {
        vgp: vertex.vgp(),
        failure: Failure::Missing,
    }
}

/// The first two vertices on the left shard, the others on the right.
struct Two {
    sides: [Side; 2],
    vertices: [GlobalVertexId; 4],
}

impl Two {
    fn new() -> Self {
        let mut state = ShardState::new(Shard::whole(SPACE, ShardId::new(1)), KvState::default());
        let vertices = [(1, 1), (2, 2), (3, 9000), (4, 9001)].map(|(version, vgp)| {
            let change = Change::AddNode {
                vgp: Vgp::new(vgp),
                labels: Vec::new(),
            };
            let applied = state
                .apply(Version::new(version), Command::Graph(change))
                .sure();
            let Applied::Data(Outcome::Graphed {
                answer: Answer::Applied(GraphApplied::Added(vertex)),
                ..
            }) = applied
            else {
                panic!("a vertex");
            };
            vertex
        });
        let at = beside(Vgp::new(8192)).to_vec();
        let split = Split::new(at, ShardId::new(2), state.shard().epoch());
        let (_halves, right) = state.split(&split, Memory::default()).sure().unwrap();
        let side = |held| Side {
            state: held,
            applied: 4,
            clock: 1,
        };
        Self {
            sides: [side(state), side(right)],
            vertices,
        }
    }
}

/// A transaction that changes one edge, from a vertex to another, or
/// removes the vertex the edge would lead to, and how far it came.
#[derive(Debug, Clone)]
struct Txn {
    act: Act,
    from: usize,
    to: usize,
    /// What each shard's part prepared as, once it did.
    prepared: [Option<Deadline>; 2],
    fate: Fate,
}

/// What it does to the edge, or to the vertex with all of its edges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Act {
    Link,
    Unlink,
    Vanish,
}

/// What became of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    Open,
    /// A shard refused its part.
    Refused,
    Decided(Decided),
}

/// The id of transaction `at`.
fn id(at: usize) -> TxnId {
    TxnId::new(u128::try_from(at).unwrap())
}

/// The shard of vertex `at` of [`Two`].
const fn side_of(at: usize) -> usize {
    if at < 2 { 0 } else { 1 }
}

impl Txn {
    fn sides(&self) -> Vec<usize> {
        if self.act == Act::Vanish {
            // Wherever an edge may lead.
            return vec![0, 1];
        }
        let mut sides = vec![side_of(self.from), side_of(self.to)];
        sides.sort_unstable();
        sides.dedup();
        sides
    }

    /// Whether it removes the vertex `at`.
    fn removes(&self, at: usize) -> bool {
        self.act == Act::Vanish && self.to == at
    }

    /// Whether it touches the vertex `at`.
    const fn names(&self, at: usize) -> bool {
        self.from == at || self.to == at
    }

    /// Whether it and `other` are in each other's way.
    fn contends(&self, other: &Self) -> bool {
        match (self.act, other.act) {
            (Act::Vanish, Act::Vanish) => true,
            (Act::Vanish, Act::Link | Act::Unlink) => other.names(self.to),
            (Act::Link | Act::Unlink, Act::Vanish) => self.names(other.to),
            (Act::Link, Act::Link) => false,
            (Act::Link | Act::Unlink, Act::Link | Act::Unlink) => {
                (self.from, self.to) == (other.from, other.to)
            }
        }
    }

    /// The part of `side`.
    fn part(&self, two: &Two, side: usize) -> Part {
        let version = two.sides[side].state.kv().version();
        let part = Draft::new(version).into_part(SPACE);
        part.changing(self.intents(two, side))
    }

    /// What it does on `side`.
    fn intents(&self, two: &Two, side: usize) -> EdgeIntents {
        let ends = Ends::new(two.vertices[self.from], FOLLOWS, two.vertices[self.to]);
        let whole = match self.act {
            Act::Link => EdgeIntent::link(ends),
            Act::Unlink => EdgeIntent::unlink(ends),
            Act::Vanish => {
                let reach = two.vertices.map(GlobalVertexId::vgp);
                let held = |vgp: Vgp| side_of(reach.iter().position(|each| *each == vgp).unwrap());
                let removal = Removal::new(two.vertices[self.to], reach);
                return removal.share(|vgp| held(vgp) == side).into();
            }
        };
        let [leaving, entering] = whole.halves();
        let edge = match self.sides().len() {
            1 => whole,
            _ if side_of(self.from) == side => leaving,
            _ => entering,
        };
        edge.into()
    }

    /// Whether it committed by `moment`.
    const fn by(&self, moment: u64) -> bool {
        matches!(self.fate, Fate::Decided(Decided::Committed(at)) if at.moment().nanos() <= moment)
    }

    fn primary(&self) -> Primary {
        let key = if self.sides()[0] == 0 {
            Vec::new()
        } else {
            beside(Vgp::new(9000)).to_vec()
        };
        Primary::new(SPACE, key)
    }

    fn decide(&self, id: TxnId, decision: Decision) -> Command {
        Command::Decide(Decide::new(id, self.primary(), EXPIRES, decision))
    }
}

/// What happens next.
#[derive(Debug, Clone, Copy)]
enum Step {
    Tick(usize),
    Prepare(usize, usize),
    /// All at once, if it is on one shard, and perhaps again.
    Settle(usize),
    Decide(usize),
    Tell(usize),
}

fn steps() -> impl Strategy<Value = Vec<Step>> {
    let step = prop_oneof![
        2 => (0..2_usize).prop_map(Step::Tick),
        6 => (0..8_usize, 0..2_usize).prop_map(|(txn, side)| Step::Prepare(txn, side)),
        3 => (0..8_usize).prop_map(Step::Settle),
        3 => (0..8_usize).prop_map(Step::Decide),
        2 => (0..8_usize).prop_map(Step::Tell),
    ];
    proptest::collection::vec(step, 0..80)
}

fn txns() -> impl Strategy<Value = Vec<Txn>> {
    let act = prop_oneof![
        4 => Just(Act::Link),
        2 => Just(Act::Unlink),
        1 => Just(Act::Vanish),
    ];
    let txn = (act, 0..2_usize, 1..4_usize).prop_map(|(act, from, to)| Txn {
        act,
        from,
        to,
        prepared: [None; 2],
        fate: Fate::Open,
    });
    proptest::collection::vec(txn, 8)
}

/// Whether the vertex `at` is still there once the commits by `moment` are.
fn there(txns: &[Txn], at: usize, moment: u64) -> bool {
    let gone = |txn: &Txn| txn.removes(at) && txn.by(moment);
    !txns.iter().any(gone)
}

/// How many edges `txn` changes are there once the commits by `moment` are.
fn edges(txns: &[Txn], from: usize, to: usize, moment: u64) -> usize {
    if !(there(txns, from, moment) && there(txns, to, moment)) {
        return 0;
    }
    let by = |act: Act| {
        let committed = |txn: &&Txn| txn.by(moment);
        let same = |txn: &&Txn| (txn.act, txn.from, txn.to) == (act, from, to);
        txns.iter().filter(same).filter(committed).count()
    };
    by(Act::Link).checked_sub(by(Act::Unlink)).unwrap()
}

/// Every end as of `moment`, as far as its shard closed it.
fn check(two: &Two, txns: &[Txn], moment: u64) {
    for (vertex, &at) in two.vertices.iter().enumerate() {
        let side = &two.sides[side_of(vertex)];
        if side.state.kv().closed().nanos() < moment {
            continue;
        }
        let expected = |edge: &dyn Fn(usize) -> (usize, usize)| {
            let times = |other: usize| {
                let (from, to) = edge(other);
                std::iter::repeat_n(two.vertices[other], edges(txns, from, to, moment))
            };
            there(txns, vertex, moment).then(|| (0..4).flat_map(times).collect::<Vec<_>>())
        };
        let leaving = expected(&|other| (vertex, other));
        assert_eq!(
            side.read(at, Direction::Outgoing, moment),
            leaving,
            "from {vertex} at {moment}"
        );
        let entering = expected(&|other| (other, vertex));
        assert_eq!(
            side.read(at, Direction::Incoming, moment),
            entering,
            "into {vertex} at {moment}"
        );
    }
}

/// `txns[at]` prepares its part on `side`.
fn prepare(two: &mut Two, txns: &mut [Txn], at: usize, side: usize) {
    let txn = &txns[at];
    let begun = txn.fate != Fate::Open || txn.prepared[side].is_some();
    if begun || !txn.sides().contains(&side) {
        return;
    }
    let part = txn.part(two, side);
    let outline = Outline::of(
        txn.sides()
            .iter()
            .map(|&each| txn.part(two, each).digest().unwrap()),
    );
    let prepare = Prepare::new(id(at), txn.primary(), EXPIRES, outline.unwrap(), part);
    let outcome = two.sides[side].apply(Command::Prepare(prepare));
    if let Outcome::Prepared { moments, .. } = outcome {
        let is_there = edges(txns, txn.from, txn.to, u64::MAX) > 0;
        assert!(txn.act != Act::Unlink || is_there, "it is there to remove");
        txns[at].prepared[side] = Some(moments.first().before());
    } else {
        refused(two, txns, at, outcome);
        txns[at].fate = Fate::Refused;
    }
}

/// `outcome`, what a part of `txns[at]` came to that a shard did not take, is
/// for a reason.
fn refused(two: &Two, txns: &[Txn], at: usize, outcome: Outcome) {
    let txn = &txns[at];
    let linked = edges(txns, txn.from, txn.to, u64::MAX) > 0;
    let gone = |vertex: usize| txn.names(vertex) && !there(txns, vertex, u64::MAX);
    match outcome {
        Outcome::Aborted(Abort::Graph(Refusal::Absent)) => {
            assert!(txn.act == Act::Unlink && !linked, "it was not there");
        }
        Outcome::Aborted(Abort::Graph(refusal)) => {
            let which =
                (0..4).find(|&vertex| gone(vertex) && refusal == missing(two.vertices[vertex]));
            assert!(which.is_some(), "a vertex not there: {refusal:?}");
        }
        Outcome::Aborted(Abort::Held { by, .. }) => {
            let holder = &txns[usize::try_from(by.get()).unwrap()];
            assert!(holder.contends(txn), "{holder:?} is in the way of {txn:?}");
        }
        other @ (Outcome::Committed(_) | _) => panic!("{other:?}"),
    }
}

/// `txns[at]`, if it is on one shard, prepares there and commits at once. One
/// decided or prepared already stays as it was.
fn settle(two: &mut Two, txns: &mut [Txn], at: usize) {
    let txn = &txns[at];
    let &[side] = txn.sides().as_slice() else {
        return;
    };
    let whole = Whole::new(id(at), txn.primary(), EXPIRES, txn.part(two, side));
    let outcome = two.sides[side].apply(Command::Whole(whole.unwrap().unwrap()));
    let told = if let Outcome::Decided(stamp) = outcome {
        Some(Decided::Committed(stamp))
    } else {
        let aborted = Outcome::Aborted(Abort::RolledBack(id(at)));
        (outcome == aborted).then_some(Decided::Aborted)
    };
    match (txn.fate, txn.prepared[side]) {
        (Fate::Decided(decided), _) => assert_eq!(told, Some(decided), "as it was"),
        (Fate::Open, Some(moment)) => {
            assert!(
                matches!(outcome, Outcome::Prepared { moments, .. } if moments.first() == moment.next()),
                "it is on its way: {outcome:?}"
            );
        }
        (Fate::Refused, Some(_)) => panic!("on one shard, refused after it was prepared"),
        (Fate::Open | Fate::Refused, None) => {
            let fate = told.unwrap_or(Decided::Aborted);
            if told.is_none() {
                refused(two, txns, at, outcome);
            }
            txns[at].fate = Fate::Decided(fate);
        }
    }
}

/// `txns[at]` is decided on its first shard.
fn decide(two: &mut Two, txns: &mut [Txn], at: usize) {
    let txn = &txns[at];
    let sides = txn.sides();
    let parts: Option<Vec<Deadline>> = sides.iter().map(|&side| txn.prepared[side]).collect();
    let decision = match (txn.fate, parts) {
        (Fate::Open, Some(parts)) => {
            Decision::Commit(Moments::since(parts.into_iter().max().unwrap().next()))
        }
        (Fate::Refused, _) => Decision::Abort,
        (Fate::Open, None) | (Fate::Decided(_), _) => return,
    };
    let command = txn.decide(id(at), decision);
    let outcome = two.sides[sides[0]].apply(command);
    txns[at].fate = Fate::Decided(match outcome {
        Outcome::Decided(stamp) => Decided::Committed(stamp),
        Outcome::Aborted(Abort::RolledBack(_)) => Decided::Aborted,
        other @ (Outcome::Committed(_) | _) => panic!("{other:?}"),
    });
}

/// The other shard of `txns[at]` is told how it was decided, perhaps again.
fn tell(two: &mut Two, txns: &[Txn], at: usize) {
    let txn = &txns[at];
    let (Fate::Decided(decided), Some(&side)) = (txn.fate, txn.sides().get(1)) else {
        return;
    };
    let decision = match decided {
        Decided::Committed(stamp) => Decision::Committed(stamp.moment()),
        Decided::Aborted | _ => Decision::Abort,
    };
    let _told = two.sides[side].apply(txn.decide(id(at), decision));
}

proptest! {
    #[test]
    fn both_ends_show_the_edges_of_one_order(mut txns in txns(), steps in steps()) {
        let mut two = Two::new();
        for step in steps {
            match step {
                Step::Tick(side) => two.sides[side].clock += 1,
                Step::Prepare(at, side) => prepare(&mut two, &mut txns, at, side),
                Step::Settle(at) => settle(&mut two, &mut txns, at),
                Step::Decide(at) => decide(&mut two, &mut txns, at),
                Step::Tell(at) => tell(&mut two, &txns, at),
            }
            for side in 0..2 {
                check(&two, &txns, two.sides[side].state.kv().closed().nanos());
            }
        }
        // Once all is told, both ends agree to the end, and on every
        // moment before it.
        for at in 0..txns.len() {
            if txns[at].fate == Fate::Open {
                txns[at].fate = Fate::Refused;
            }
            decide(&mut two, &mut txns, at);
            tell(&mut two, &txns, at);
        }
        for side in &mut two.sides {
            side.clock = 100;
            let _moved = side.apply(Command::Kv(oleaph_storage::WriteBatch::new()));
        }
        for moment in 1..100 {
            check(&two, &txns, moment);
        }
    }
}

/// An edge from the first vertex to the third, which both shards hold.
const fn follow(act: Act) -> Txn {
    Txn {
        act,
        from: 0,
        to: 2,
        prepared: [None; 2],
        fate: Fate::Open,
    }
}

#[test]
fn a_part_kept_in_a_snapshot_still_changes_its_edges() {
    let mut two = Two::new();
    let mut txns = vec![follow(Act::Link)];
    prepare(&mut two, &mut txns, 0, 0);
    prepare(&mut two, &mut txns, 0, 1);
    for side in &mut two.sides {
        let chunks = side.state.chunks_after(None);
        let chunks: Vec<_> = chunks.map(|chunk| chunk.unwrap().0).collect();
        side.state = ShardState::assemble(chunks.iter().map(Vec::as_slice)).unwrap();
        side.clock = 5;
    }
    decide(&mut two, &mut txns, 0);
    tell(&mut two, &txns, 0);
    let read = |side: usize, vertex: usize, way| {
        let graph = two.sides[side].state.graph();
        graph.neighbors(two.vertices[vertex], FOLLOWS, way)
    };
    assert_eq!(read(0, 0, Direction::Outgoing), Ok(vec![two.vertices[2]]));
    assert_eq!(read(1, 2, Direction::Incoming), Ok(vec![two.vertices[0]]));
}

#[test]
fn a_part_of_edges_elsewhere_is_misrouted() {
    let mut two = Two::new();
    let txn = follow(Act::Link);
    let part = txn.part(&two, 1);
    let prepare = Prepare::alone(TxnId::new(1), txn.primary(), EXPIRES, part).unwrap();
    let version = Version::new(100);
    let left = &mut two.sides[0].state;
    let applied = left.apply(version, Command::Prepare(prepare)).sure();
    assert!(matches!(applied, Applied::Misrouted(_)), "{applied:?}");
}

#[test]
fn a_change_on_one_shard_waits_for_a_part_that_removes_the_edge() {
    let mut two = Two::new();
    let [from, to] = [two.vertices[0], two.vertices[1]];
    let ends = Ends::new(from, FOLLOWS, to);
    let left = &mut two.sides[0];
    let linked = left.apply(Command::Graph(Change::AddEdge(ends)));
    assert!(matches!(linked, Outcome::Graphed { .. }), "{linked:?}");
    let part = Draft::new(left.state.kv().version()).into_part(SPACE);
    let part = part.changing(EdgeIntents::from(EdgeIntent::unlink(ends)));
    let primary = Primary::new(SPACE, Vec::new());
    let prepare = Prepare::alone(TxnId::new(1), primary, EXPIRES, part).unwrap();
    let prepared = left.apply(Command::Prepare(prepare));
    assert!(matches!(prepared, Outcome::Prepared { .. }), "{prepared:?}");
    for change in [Change::AddEdge(ends), Change::RemoveEdge(ends)] {
        let outcome = left.apply(Command::Graph(change));
        assert!(
            matches!(outcome, Outcome::Aborted(Abort::Held { .. })),
            "{outcome:?}"
        );
    }
    let other = Change::AddEdge(Ends::new(to, FOLLOWS, from));
    let outcome = left.apply(Command::Graph(other));
    assert!(matches!(outcome, Outcome::Graphed { .. }), "{outcome:?}");
}

/// `part`, prepared alone as transaction 1.
fn alone(part: Part) -> Command {
    let primary = Primary::new(SPACE, Vec::new());
    Command::Prepare(Prepare::alone(TxnId::new(1), primary, EXPIRES, part).unwrap())
}

#[test]
fn a_part_told_again_is_answered_as_it_was() {
    let mut two = Two::new();
    let ends = Ends::new(two.vertices[0], FOLLOWS, two.vertices[1]);
    let left = &mut two.sides[0];
    let linked = left.apply(Command::Graph(Change::AddEdge(ends)));
    assert!(matches!(linked, Outcome::Graphed { .. }), "{linked:?}");
    let part = Draft::new(left.state.kv().version()).into_part(SPACE);
    let part = part.changing(EdgeIntents::from(EdgeIntent::unlink(ends)));
    let prepared = left.apply(alone(part.clone()));
    let Outcome::Prepared { moments: at, .. } = prepared else {
        panic!("{prepared:?}");
    };
    let again = left.apply(alone(part.clone()));
    let Outcome::Prepared { moments: still, .. } = again else {
        panic!("not in its own way: {again:?}");
    };
    assert_eq!(still, at);
    let primary = Primary::new(SPACE, Vec::new());
    let decision = Decision::Commit(at);
    let decide = Command::Decide(Decide::new(TxnId::new(1), primary, EXPIRES, decision));
    let decided = left.apply(decide.clone());
    assert!(matches!(decided, Outcome::Decided(_)), "{decided:?}");
    assert_eq!(
        left.apply(alone(part.clone())),
        decided,
        "it removed the edge"
    );
    assert_eq!(left.apply(decide), decided, "once");
    // Once the decision may be forgotten, it says neither.
    let later = EXPIRES.next();
    for step in [Collect::Fence(later), Collect::Forget(later)] {
        let collected = left.apply(Command::Collect(step));
        assert!(matches!(collected, Outcome::Committed(_)), "{collected:?}");
    }
    let fenced = Outcome::Aborted(Abort::Fenced(TxnId::new(1)));
    assert_eq!(left.apply(alone(part)), fenced);
}

/// An app its coordinator says wrote a part changes edges only if the shard
/// has granted it that.
#[test]
fn a_part_an_app_wrote_changes_edges_it_is_granted() {
    let app: AppName = "shop".parse().unwrap();
    let body = b"shop".to_vec();
    let digest = Digest::component(&body);
    for (grants, changes) in [("read-graph", false), ("write-graph", true)] {
        let mut two = Two::new();
        let ends = Ends::new(two.vertices[0], FOLLOWS, two.vertices[1]);
        let left = &mut two.sides[0];
        let (app, body) = (app.clone(), body.clone());
        let _installed = left.apply(Command::Install(Install::App {
            app: app.clone(),
            body,
        }));
        let _granted = left.apply(Command::Install(Install::Grants {
            app: app.clone(),
            grants: grants.parse().unwrap(),
        }));
        let edges = EdgeIntents::from(EdgeIntent::link(ends));
        let part = Draft::new(left.state.kv().version()).into_part(SPACE);
        let part = part.changing(edges).by(app, digest);
        let linking = left.apply(alone(part));
        if changes {
            assert!(matches!(linking, Outcome::Prepared { .. }), "{linking:?}");
        } else {
            assert_eq!(linking, Outcome::Aborted(Abort::Ungranted));
        }
    }
}

/// The part of an edge of `label` from the first vertex to the third, on
/// the first one's shard, as transaction `txn`.
fn labelled(two: &Two, txn: usize, label: usize) -> Command {
    let label = EdgeLabel::new(u16::try_from(label).unwrap());
    let ends = Ends::new(two.vertices[0], label, two.vertices[2]);
    leaving(two, txn, EdgeIntent::link(ends))
}

/// The part of `edge` for the first shard, as transaction `txn`.
fn leaving(two: &Two, txn: usize, edge: EdgeIntent) -> Command {
    let [leaving, _] = edge.halves();
    let part = Draft::new(two.sides[0].state.kv().version()).into_part(SPACE);
    let part = part.changing(EdgeIntents::from(leaving));
    let primary = Primary::new(SPACE, Vec::new());
    Command::Prepare(Prepare::alone(id(txn), primary, EXPIRES, part).unwrap())
}

/// Commits transaction `txn` on `side`.
fn commit(side: &mut Side, txn: usize) {
    let moment = Deadline::from_nanos(side.clock).next();
    let primary = Primary::new(SPACE, Vec::new());
    let decide = Decide::new(
        id(txn),
        primary,
        EXPIRES,
        Decision::Commit(Moments::since(moment)),
    );
    let decided = side.apply(Command::Decide(decide));
    assert!(matches!(decided, Outcome::Decided(_)), "{decided:?}");
}

/// The first edge of a label to be prepared gives its values their type,
/// though none is added before it commits.
#[test]
fn an_edge_prepared_keeps_the_type_of_its_label() {
    let mut two = Two::new();
    let [from, to, far, _] = two.vertices;
    let one = EdgeValue::of(&1_u32).unwrap();
    let another = EdgeValue::of(&1_i32).unwrap();
    let across = |value| EdgeIntent::link_with_value(Ends::new(from, FOLLOWS, far), value);
    let first = leaving(&two, 0, across(one));
    let prepared = two.sides[0].apply(first);
    assert!(matches!(prepared, Outcome::Prepared { .. }), "{prepared:?}");
    let mistyped = Refusal::Failed {
        vgp: from.vgp(),
        failure: Failure::Mistyped,
    };
    let second = leaving(&two, 1, across(another));
    let aborted = two.sides[0].apply(second);
    assert_eq!(aborted, Outcome::Aborted(Abort::Graph(mistyped)));
    let ends = Ends::new(from, FOLLOWS, to);
    for change in [
        Change::AddEdge(ends),
        Change::AddEdgeWithValue {
            ends,
            value: another,
        },
    ] {
        let refused = two.sides[0].change(change);
        assert_eq!(refused, Answer::Refused(mistyped));
    }
    let alike = two.sides[0].change(Change::AddEdgeWithValue { ends, value: one });
    assert_eq!(alike, Answer::Applied(GraphApplied::Linked));
    commit(&mut two.sides[0], 0);
    let graph = two.sides[0].state.graph();
    let edges = graph.edges_directed(from, FOLLOWS, Direction::Outgoing);
    let mut edges = edges.unwrap();
    edges.sort_unstable();
    assert_eq!(edges, [(to, Some(one)), (far, Some(one))]);
}

#[test]
fn every_edge_prepared_has_room_when_it_commits() {
    let mut two = Two::new();
    let [from, to, far, _] = two.vertices;
    let link = |label: u16, ends: [GlobalVertexId; 2]| {
        let ends = Ends::new(ends[0], EdgeLabel::new(label), ends[1]);
        Change::AddEdge(ends)
    };
    let linked = Answer::Applied(GraphApplied::Linked);
    let failed = |vertex: GlobalVertexId, failure| Refusal::Failed {
        vgp: vertex.vgp(),
        failure,
    };
    // Labels downwards split a full leaf of them in half each time, so that
    // few of them fill the first vertex, but for a few.
    let mut labels = (0..=u16::MAX).rev();
    while two.sides[0].room(from) > 3 {
        let label = labels.next().unwrap();
        for ends in [[from, to], [to, from]] {
            assert_eq!(two.sides[0].change(link(label, ends)), linked);
        }
    }
    for txn in 0..3 {
        let command = labelled(&two, txn, txn);
        let prepared = two.sides[0].apply(command);
        assert!(matches!(prepared, Outcome::Prepared { .. }), "{prepared:?}");
    }
    let command = labelled(&two, 3, 3);
    let full = failed(from, Failure::Full);
    let refused = two.sides[0].apply(command);
    assert_eq!(refused, Outcome::Aborted(Abort::Graph(full)));
    // An edge changed on the shard alone leaves them their room too.
    assert_eq!(
        two.sides[0].change(link(4, [from, to])),
        Answer::Refused(full)
    );
    assert_eq!(
        two.sides[0].change(link(0, [from, to])),
        linked,
        "a label promised"
    );
    let missing = GlobalVertexId::new(to.vgp(), lara_graph::NodeId::new(77));
    let absent = Answer::Refused(failed(to, Failure::Missing));
    assert_eq!(two.sides[0].change(link(0, [missing, to])), absent);
    for txn in 0..3 {
        commit(&mut two.sides[0], txn);
        let label = EdgeLabel::new(u16::try_from(txn).unwrap());
        let graph = two.sides[0].state.graph();
        let next = graph.neighbors(from, label, Direction::Outgoing).unwrap();
        assert!(next.contains(&far), "edge {txn}");
    }
    // None promised, the shard's own edges take what is left.
    assert_eq!(two.sides[0].change(link(4, [from, to])), linked);
}

#[test]
fn a_part_leaves_room_for_its_own_edges() {
    let mut two = Two::new();
    let edges = (0..600).map(|label| {
        let ends = Ends::new(two.vertices[0], EdgeLabel::new(label), two.vertices[1]);
        EdgeIntent::link(ends)
    });
    let part = Draft::new(two.sides[0].state.kv().version()).into_part(SPACE);
    let part = part.changing(edges.collect());
    let refused = two.sides[0].apply(alone(part));
    assert!(
        matches!(refused, Outcome::Aborted(Abort::Graph(_))),
        "{refused:?}"
    );
}

/// Shares of the removal of `vertex`, whose edges lead to `reach`, for the
/// first shard, prepared as transaction `txn`.
fn vanishing(two: &Two, txn: usize, vertex: usize, reach: &[usize]) -> Command {
    let reach = reach.iter().map(|&at| two.vertices[at].vgp());
    let removal = Removal::new(two.vertices[vertex], reach);
    let part = Draft::new(two.sides[0].state.kv().version()).into_part(SPACE);
    let part = part.changing(removal.share(|vgp| vgp.get() < 8192).into());
    let primary = Primary::new(SPACE, Vec::new());
    Command::Prepare(Prepare::alone(id(txn), primary, EXPIRES, part).unwrap())
}

#[test]
fn a_vertex_goes_alone_only_when_no_edge_of_it_leads_elsewhere() {
    let mut two = Two::new();
    let [from, to, _, _] = two.vertices;
    let mut txns = vec![follow(Act::Link)];
    prepare(&mut two, &mut txns, 0, 0);
    let held = two.sides[0].apply(Command::Graph(Change::RemoveNode(from)));
    assert!(
        matches!(held, Outcome::Aborted(Abort::Held { .. })),
        "an edge of it is on its way: {held:?}"
    );
    prepare(&mut two, &mut txns, 0, 1);
    decide(&mut two, &mut txns, 0);
    let scattered = Refusal::Scattered(from);
    let alone = two.sides[0].change(Change::RemoveNode(from));
    assert_eq!(alone, Answer::Refused(scattered), "to the other shard");
    let short = vanishing(&two, 1, 0, &[1]);
    let aborted = two.sides[0].apply(short);
    let left_out = Outcome::Aborted(Abort::Graph(scattered));
    assert_eq!(aborted, left_out, "it names no such partition");

    let linked = two.sides[0].change(Change::AddEdge(Ends::new(to, FOLLOWS, to)));
    assert_eq!(linked, Answer::Applied(GraphApplied::Linked));
    let removed = two.sides[0].change(Change::RemoveNode(to));
    assert_eq!(removed, Answer::Applied(GraphApplied::Removed));
    let again = two.sides[0].change(Change::RemoveNode(to));
    assert_eq!(again, Answer::Refused(missing(to)), "once");
}

/// Every partition a vertex goes from is told of, though the command names
/// only the vertex: what proves the graph follows them.
#[test]
fn a_vertex_removed_tells_of_every_partition_it_leaves() {
    let mut two = Two::new();
    let [from, to, _, _] = two.vertices;
    let left = &mut two.sides[0];
    let linked = left.change(Change::AddEdge(Ends::new(from, FOLLOWS, to)));
    assert_eq!(linked, Answer::Applied(GraphApplied::Linked));
    let mut touched = std::collections::BTreeSet::new();
    let command = Command::Graph(Change::RemoveNode(from));
    let note = |noted: Noted<'_>| {
        if let Noted::Partition(vgp) = noted {
            let _new = touched.insert(vgp);
        }
    };
    let applied =
        left.state
            .apply_noting(Version::new(50), Deadline::from_millis(2), command, note);
    assert!(
        matches!(applied.sure(), Applied::Data(Outcome::Graphed { .. })),
        "it applied"
    );
    assert_eq!(touched, [from.vgp(), to.vgp()].into());
}

/// While a vertex is on its way out, nothing about it changes; what does
/// not touch it goes on.
#[test]
fn a_vertex_being_removed_is_left_as_it_is() {
    let mut two = Two::new();
    let [from, to, _, _] = two.vertices;
    let command = vanishing(&two, 0, 0, &[1, 2]);
    let prepared = two.sides[0].apply(command);
    assert!(matches!(prepared, Outcome::Prepared { .. }), "{prepared:?}");
    let left = &mut two.sides[0];
    let (label, column) = (lara_graph::NodeLabel::new(1), AnyProperty::new(0));
    let value = PropertyValue::of(&1_u32).unwrap();
    let set = |vertex| Change::SetProperty {
        vertex,
        property: column,
        value,
    };
    let changes = [
        Change::AddNodeLabel {
            vertex: from,
            label,
        },
        Change::RemoveNodeLabel {
            vertex: from,
            label,
        },
        set(from),
        Change::RemoveProperty {
            vertex: from,
            property: column,
            of: PropertyType::of::<u32>().unwrap(),
        },
        Change::AddEdge(Ends::new(from, FOLLOWS, to)),
        Change::RemoveEdge(Ends::new(to, FOLLOWS, from)),
        Change::RemoveNode(from),
        Change::RemoveNode(to),
    ];
    for change in changes {
        let outcome = left.apply(Command::Graph(change.clone()));
        assert!(
            matches!(outcome, Outcome::Aborted(Abort::Held { .. })),
            "{change:?}: {outcome:?}"
        );
    }
    for change in [
        Change::AddNodeLabel { vertex: to, label },
        set(to),
        Change::AddEdge(Ends::new(to, FOLLOWS, to)),
    ] {
        let answer = left.change(change.clone());
        assert!(
            matches!(answer, Answer::Applied(_)),
            "{change:?}: {answer:?}"
        );
    }
    commit(left, 0);
    assert_eq!(left.change(set(from)), Answer::Refused(missing(from)));
}
