//! A graph cut between partitions, and written afresh on each side, while it
//! changes: it answers every read, and takes every change, as the whole does.
#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "test code: a failure should panic with context"
)]

use lara_graph::{Direction, EdgeLabel, NodeLabel};
use oleaph_codec as _;
use oleaph_crypto as _;
use oleaph_graph::{
    AnyProperty, Applied, Change, Checking, Common, Draft, EdgeValue, Ends, Error, Found,
    GlobalVertexId, GraphRead, Keeping, Neighbors, Partitions, PropertyValue, Refusal, Roster,
    Step, Touched, Tract, Vgp, Writing,
};
use oleaph_pages as _;
use proptest::collection::vec;
use proptest::prelude::*;
use tempfile as _;
use thiserror as _;

/// How many partitions the vertices are added to.
const VGPS: u32 = 5;

const PLAIN: EdgeLabel = EdgeLabel::new(0);
const VALUED: EdgeLabel = EdgeLabel::new(1);
const DIRECTIONS: [Direction; 2] = [Direction::Outgoing, Direction::Incoming];
const NUMBER: AnyProperty = AnyProperty::new(3);

/// A change, whose vertices are told by when they were added.
#[derive(Debug, Clone)]
enum Op {
    Add(u32),
    Link(usize, usize),
    LinkWith(usize, usize, u8),
    Unlink(usize, usize),
    UnlinkValued(usize, usize),
    Set(usize, u64),
    Unset(usize),
    Label(usize, u16),
    Unlabel(usize, u16),
    Remove(usize),
}

fn ops() -> impl Strategy<Value = Vec<Op>> {
    vec(op(), 0..60)
}

fn op() -> impl Strategy<Value = Op> {
    let at = || 0..12_usize;
    prop_oneof![
        4 => (0..VGPS).prop_map(Op::Add),
        6 => (at(), at()).prop_map(|(from, to)| Op::Link(from, to)),
        4 => (at(), at(), 0..3_u8).prop_map(|(from, to, value)| Op::LinkWith(from, to, value)),
        2 => (at(), at()).prop_map(|(from, to)| Op::Unlink(from, to)),
        1 => (at(), at()).prop_map(|(from, to)| Op::UnlinkValued(from, to)),
        2 => (at(), any::<u64>()).prop_map(|(at, value)| Op::Set(at, value)),
        1 => at().prop_map(Op::Unset),
        2 => (at(), 1..3_u16).prop_map(|(at, label)| Op::Label(at, label)),
        1 => (at(), 1..3_u16).prop_map(|(at, label)| Op::Unlabel(at, label)),
        1 => at().prop_map(Op::Remove),
    ]
}

/// Partitions, and the vertices added to them, in turn.
#[derive(Clone, Default)]
struct Graph {
    held: Partitions,
    vertices: Vec<GlobalVertexId>,
}

impl Graph {
    /// The change `op` is here.
    fn change(&self, op: &Op) -> Option<Change> {
        let at = |at: usize| self.vertices.get(at).copied();
        let ends = |from, label, to| Some(Ends::new(at(from)?, label, at(to)?));
        Some(match *op {
            Op::Add(vgp) => Change::AddNode {
                vgp: Vgp::new(vgp),
                labels: vec![NodeLabel::new(1)],
            },
            Op::Link(from, to) => Change::AddEdge(ends(from, PLAIN, to)?),
            Op::LinkWith(from, to, value) => Change::AddEdgeWithValue {
                ends: ends(from, VALUED, to)?,
                value: EdgeValue::of(&u64::from(value)).unwrap(),
            },
            Op::Unlink(from, to) => Change::RemoveEdge(ends(from, PLAIN, to)?),
            Op::UnlinkValued(from, to) => Change::RemoveEdge(ends(from, VALUED, to)?),
            Op::Set(vertex, value) => Change::SetProperty {
                vertex: at(vertex)?,
                property: NUMBER,
                value: PropertyValue::of(&value).unwrap(),
            },
            Op::Unset(vertex) => Change::RemoveProperty {
                vertex: at(vertex)?,
                property: NUMBER,
                of: PropertyValue::of(&0_u64).unwrap().value_type(),
            },
            Op::Label(vertex, label) => Change::AddNodeLabel {
                vertex: at(vertex)?,
                label: NodeLabel::new(label),
            },
            Op::Unlabel(vertex, label) => Change::RemoveNodeLabel {
                vertex: at(vertex)?,
                label: NodeLabel::new(label),
            },
            Op::Remove(vertex) => Change::RemoveNode(at(vertex)?),
        })
    }

    /// Makes `change`: as a draft of it does, which it takes in.
    fn make(&mut self, change: &Change) -> Option<Applied> {
        let mut touched = Touched::NONE;
        let mut draft = Draft::over(&self.held);
        let drafted = draft.make(change.clone(), &[], &mut touched);
        for read in self.vertices.iter().flat_map(|vertex| reads(*vertex)) {
            let found = draft.read(&read, &mut touched);
            let each = draft.read_each(&[read], &mut touched);
            assert_eq!(each, [found], "{read:?}, by itself and among others");
        }
        let drafted_in = draft.into_drafted();
        let mut taken = self.held.clone();
        let applied = self.held.apply(change);
        assert_eq!(applied, drafted, "{change:?}");
        if applied.is_ok() {
            let _made = drafted_in.adopt_into(&mut taken);
            assert!(taken == self.held, "{change:?}");
        }
        if let Ok(Applied::Added(vertex)) = applied {
            self.vertices.push(vertex);
        }
        // Where it failed differs, and why may.
        applied.ok()
    }

    /// When `vertex` was added.
    fn when(&self, vertex: GlobalVertexId) -> usize {
        self.vertices.iter().position(|of| *of == vertex).unwrap()
    }

    /// All there is to read of each vertex, in what all graphs with the same
    /// have alike.
    fn all(&self) -> Vec<String> {
        // Those of a kind one after another, to be read together.
        let kinds = self.vertices.first().map_or(0, |of| reads(*of).len());
        let of_kind = |kind: usize| self.vertices.iter().map(move |of| reads(*of)[kind]);
        let reads: Vec<_> = (0..kinds).flat_map(of_kind).collect();
        let found = self.held.read_each(&reads);
        let mut all: Vec<_> = reads
            .iter()
            .zip(&found)
            .map(|(read, found)| {
                assert_eq!(&self.held.read(read), found, "{read:?}");
                match found {
                    Ok(Found::Neighbors(to)) => told(to.iter().map(|to| self.when(*to))),
                    Ok(Found::Edges(to)) => told(to.iter().map(|(to, of)| (self.when(*to), *of))),
                    Ok(Found::Incident(edges)) => told(edges.iter().map(|ends| {
                        let label = ends.label().id();
                        (self.when(ends.from()), label, self.when(ends.to()))
                    })),
                    Ok(found) => format!("{found:?}"),
                    Err(Refusal::Unheld(_) | Refusal::Failed { .. }) => "gone".to_owned(),
                    Err(refusal) => format!("{refusal:?}"),
                }
            })
            .collect();
        for label in [None, Some(NodeLabel::new(1)), Some(NodeLabel::new(2))] {
            let whole = Roster::new(label, Vgp::FIRST..=Vgp::LAST, 9);
            let mut touched = Touched::NONE;
            let page = |roster: &Roster| {
                Ok::<_, Error>(Draft::over(&self.held).list(roster, &mut touched))
            };
            let listed = whole.whole(1_000, page).unwrap().unwrap();
            assert!(listed.is_sorted(), "{listed:?}");
            all.push(told(listed.into_iter().map(|vertex| self.when(vertex))));
        }
        let alive = |vertex: &&GlobalVertexId| self.held.carries(**vertex, None);
        let alive: Vec<_> = self.vertices.iter().filter(alive).copied().collect();
        for (at, one) in alive.iter().enumerate() {
            for direction in DIRECTIONS {
                let other = alive[(at * 7) % alive.len()];
                let common = Common::new([*one, other], Step::new(PLAIN, direction));
                let shared = self.held.common(&common).unwrap();
                all.push(told(shared.into_iter().map(|vertex| self.when(vertex))));
                let ends = Ends::new(*one, VALUED, other);
                all.push(format!("{:?}", self.held.edges_between(ends)));
            }
        }
        for direction in DIRECTIONS {
            let fans = self.held.fans(&alive, PLAIN, direction).unwrap();
            let degrees = self.held.degrees(&alive, PLAIN, direction).unwrap();
            let near = |at| fans.at(at).iter().map(|to| self.when(*to));
            all.extend((0..alive.len()).map(|at| told(near(at))));
            all.push(format!("{degrees:?}"));
        }
        all
    }

    /// Cuts it before each partition where `cuts` has a bit.
    fn cut(&mut self, cuts: u8) {
        for at in (0..VGPS).filter(|at| cuts >> at & 1 == 1) {
            self.held.cut(Vgp::new(at)).unwrap();
        }
    }

    /// The same, put together again from the chunks it is cut into.
    fn sent(&self) -> Self {
        let mut held = Partitions::default();
        let mut after = None;
        while let Some((chunk, mark)) = self.held.chunk_after(after) {
            assert!(after < Some(mark), "{mark:?} after {after:?}");
            let taken = held.take_chunk(&chunk, Checking::Whole, |_| Some(Keeping::Held));
            assert_eq!(taken, Ok(mark), "in its turn");
            after = Some(mark);
        }
        assert!(!held.is_assembling(), "all of it is in");
        Self {
            held,
            vertices: self.vertices.clone(),
        }
    }

    /// The same, where each graph that is whole was let go and taken back.
    fn taken_back(mut self) -> Self {
        let writing: Vec<_> = self.held.writing().collect();
        let held: Vec<_> = self.held.held().collect();
        for tract in held.into_iter().filter(|tract| !writing.contains(tract)) {
            let graph = self.held.graph(tract.first()).unwrap().clone();
            self.held.release(&tract.vgps()).unwrap();
            self.held.take(tract, graph).unwrap();
        }
        self
    }
}

/// `items` in one order.
fn told<T: Ord + std::fmt::Debug>(items: impl Iterator<Item = T>) -> String {
    let mut items: Vec<_> = items.collect();
    items.sort_unstable();
    format!("{items:?}")
}

/// Every kind of read of `vertex`.
fn reads(vertex: GlobalVertexId) -> Vec<GraphRead> {
    let mut reads = vec![
        GraphRead::Labels(vertex),
        GraphRead::Properties(vertex),
        GraphRead::Property(vertex, NUMBER),
        GraphRead::Incident(vertex, u32::MAX),
    ];
    for label in [PLAIN, VALUED] {
        for direction in DIRECTIONS {
            let of = Neighbors::new(vertex, label, direction);
            reads.extend([
                GraphRead::Neighbors(of),
                GraphRead::Edges(of),
                GraphRead::Degree(of),
            ]);
        }
    }
    reads
}

/// What happens to a graph besides changes.
#[derive(Debug, Clone, Copy)]
enum Event {
    None,
    Cut(u8),
    Sent,
    TakenBack,
}

fn event() -> impl Strategy<Value = Event> {
    prop_oneof![
        12 => Just(Event::None),
        1 => any::<u8>().prop_map(Event::Cut),
        1 => Just(Event::Sent),
        1 => Just(Event::TakenBack),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn a_graph_that_is_cut_goes_on_as_it_was(
        before in ops(),
        crowd in prop_oneof![3 => Just(0), 1 => 1_030..1_100_usize],
        cuts in any::<u8>(),
        during in vec((op(), 0..VGPS, 0..8_u32, event()), 0..40),
    ) {
        let mut whole = Graph::default();
        for op in &before {
            if let Some(change) = whole.change(op) {
                let _made = whole.make(&change);
            }
        }
        // More edges at two of the vertices than are copied with them.
        for at in 0..crowd {
            let (from, to) = (at % 2, at % 5);
            if let Some(link) = whole.change(&Op::Link(from, to)) {
                let _made = whole.held.apply(&link);
            }
        }
        let mut cut = whole.clone();
        cut.cut(cuts);
        prop_assert_eq!(cut.all(), whole.all(), "as it was cut");
        for (op, vgp, most, event) in during {
            if let Some(change) = whole.change(&op) {
                prop_assert_eq!(cut.make(&change), whole.make(&change), "{:?}", op);
            }
            let vgp = Vgp::new(vgp);
            if cut.held.tract(vgp).is_some() {
                let _writing = cut.held.write(vgp, most).unwrap();
            }
            let after = match event {
                Event::None => continue,
                Event::Cut(more) => {
                    cut.cut(more);
                    prop_assert_eq!(cut.all(), whole.all(), "as it was cut again");
                    continue;
                }
                Event::Sent => cut.sent(),
                Event::TakenBack => cut.clone().taken_back(),
            };
            prop_assert!(after.held == cut.held, "{:?}", event);
            let writing = |of: &Graph| of.held.writing().collect::<Vec<_>>();
            prop_assert_eq!(writing(&after), writing(&cut));
            cut = after;
        }
        prop_assert_eq!(cut.all(), whole.all(), "while it is written");
        let writing: Vec<_> = cut.held.writing().collect();
        for tract in writing {
            while cut.held.write(tract.first(), 3).unwrap() == Writing::On {}
        }
        prop_assert_eq!(cut.held.writing().next(), None);
        prop_assert_eq!(cut.all(), whole.all(), "once it is");
        // The graphs written say all there is themselves.
        let again = cut.clone().taken_back();
        prop_assert!(again.held == cut.held);
        prop_assert_eq!(again.all(), whole.all(), "taken back");
    }
}

#[test]
fn a_tract_is_cut_where_it_has_vertices_on_both_sides() {
    let mut graph = Graph::default();
    for vgp in [1, 3] {
        let add = graph.change(&Op::Add(vgp)).unwrap();
        assert!(graph.make(&add).is_some(), "{add:?}");
    }
    let mut held = graph.held;
    let tract = |first, last| Tract::new(Vgp::new(first), last).unwrap();
    assert!(held.held().eq([Tract::EVERY]));
    held.cut(Vgp::new(1)).unwrap();
    assert!(held.held().eq([tract(1, Vgp::LAST)]), "none was before");
    held.cut(Vgp::new(4)).unwrap();
    assert!(held.held().eq([tract(1, Vgp::new(3))]), "nor from there on");
    assert_eq!(held.writing().next(), None, "it has all it had");
    assert!(!held.is_writing());
    held.cut(Vgp::new(2)).unwrap();
    let both = [tract(1, Vgp::new(1)), tract(2, Vgp::new(3))];
    assert!(held.held().eq(both) && held.writing().eq(both));
    assert!(held.is_writing());
    held.release(&(Vgp::new(2)..=Vgp::new(2))).unwrap();
    assert!(held.held().eq([both[0], tract(3, Vgp::new(3))]));
    let one = GlobalVertexId::from_bits(1 << 32).unwrap();
    assert_eq!(held.node_labels(one), Ok(vec![NodeLabel::new(1)]));
}

#[test]
fn halves_written_apart_as_far_are_not_the_same() {
    let mut held: Partitions = Partitions::default();
    for vgp in [0, 1, 0, 1] {
        let (vgp, labels) = (Vgp::new(vgp), Vec::new());
        let _added = held.apply(&Change::AddNode { vgp, labels }).unwrap();
    }
    held.cut(Vgp::new(1)).unwrap();
    let mut further = held.clone();
    assert_eq!(further, held);
    let _writing = further.write(Vgp::new(0), 1).unwrap();
    assert!(further.is_writing(), "not all of it yet");
    assert_ne!(further, held, "one has more of its half");
}
