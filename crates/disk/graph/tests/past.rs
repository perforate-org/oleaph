//! A graph read as it was, against the graph itself at each version: the
//! changes a read does not see are undone, whichever they are.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test code: a failure should panic with context"
)]

use std::collections::{BTreeMap, BTreeSet};

use lara_graph::{Direction, EdgeLabel, NodeId, NodeLabel};
use oleaph_codec as _;
use oleaph_crypto as _;
use oleaph_graph::{
    AnyProperty, Applied, Ask, Bounds, Change, Deed, Degree, EdgeValue, EdgesBetween,
    EdgesDirected, Ends, Failure, Fans, Finding, Found, GlobalVertexId, GraphRead, Incident, Made,
    Neighbors, NodeLabels, Partitions, Past, PropertiesOf, PropertyOf, PropertyType, PropertyValue,
    Refusal, Roster, Spot, Spots, Vgp,
};
use oleaph_pages as _;
use proptest::prelude::*;
use tempfile as _;
use thiserror as _;

const LABEL: EdgeLabel = EdgeLabel::new(0);
const AGE: AnyProperty = AnyProperty::new(0);

const PROPERTIES: [AnyProperty; 2] = [AGE, AnyProperty::new(1)];

/// A vertex's labels, what it has under each of [`PROPERTIES`], and its
/// edges.
type Contents = (
    Result<Vec<NodeLabel>, Refusal>,
    [Result<Option<PropertyValue>, Refusal>; 2],
    Result<Vec<Ends>, Refusal>,
);

/// The vertices a read finds, or why it finds none.
type Neighboring = Result<Vec<GlobalVertexId>, Refusal>;

/// Edges in one direction and how many, and those between two vertices.
type Edges = (
    Result<Vec<(GlobalVertexId, Option<EdgeValue>)>, Refusal>,
    Result<u32, Refusal>,
    Result<Vec<Option<EdgeValue>>, Refusal>,
);

/// A graph and its past, each change a version.
struct Shard {
    graph: Partitions,
    past: Past,
    version: u64,
}

impl Shard {
    fn new() -> Self {
        Self {
            graph: Partitions::default(),
            past: Past::since(0),
            version: 0,
        }
    }

    fn apply(&mut self, change: &Change) -> Applied {
        self.version = self.version.checked_add(1).unwrap();
        let effect = self.graph.make(change).unwrap();
        self.past.note(self.version, Made::change(change, &effect));
        effect.applied()
    }

    /// Whether `change` is made, tried on a copy.
    fn takes(&self, change: &Change) -> bool {
        self.graph.clone().make(change).is_ok()
    }

    fn vertex(&mut self, vgp: u32) -> GlobalVertexId {
        let added = self.apply(&Change::AddNode {
            vgp: Vgp::new(vgp),
            labels: Vec::new(),
        });
        let Applied::Added(vertex) = added else {
            panic!("{added:?}");
        };
        vertex
    }

    /// What `ask` finds, of the changes of the versions `sees` holds of.
    fn seen<A: Ask>(&self, ask: A, sees: impl Fn(u64) -> bool) -> Result<A::Found, Refusal> {
        let shown = (up_to(&sees), &sees);
        let found = self.past.read(&self.graph, &ask.read(), &shown)?;
        Ok(A::found(found).unwrap())
    }

    /// What each of `reads` finds as of `version`, read one by one, which is
    /// to be what they find together.
    fn each_at(&self, version: u64, reads: &[GraphRead]) -> [Vec<Finding>; 2] {
        let sees = |made| {
            assert!(made > version, "it is known to see {made}");
            false
        };
        let shown = (version, sees);
        let alone = reads.iter();
        let alone = alone.map(|read| self.past.read(&self.graph, read, &shown));
        let together = self.past.read_each(&self.graph, reads, &shown);
        [alone.collect(), together]
    }

    /// Where `neighbors` leads from each of `vertices` as of `version`, and
    /// which of them carry `label` then, both read of all together.
    fn all_at(
        &self,
        version: u64,
        vertices: &[GlobalVertexId],
        (label, direction): (EdgeLabel, Direction),
        carried: NodeLabel,
    ) -> (Result<Fans, Refusal>, Vec<bool>) {
        let seen = (version, |made| made <= version);
        let fans = self
            .past
            .fans(&self.graph, vertices, (label, direction), &seen);
        let along = (label, direction);
        let degrees = self.past.degrees(&self.graph, vertices, along, &seen);
        let lengths = |found: &Fans| {
            found
                .each()
                .map(|others| u32::try_from(others.len()).unwrap())
                .collect()
        };
        let wanted = fans.as_ref().map(lengths).map_err(Clone::clone);
        assert_eq!(degrees, wanted, "as many as there are others");
        let carry = self.past.carry(&self.graph, vertices, carried, &seen);
        (fans, carry)
    }

    fn at(&self, version: u64, neighbors: Neighbors) -> Neighboring {
        sorted(self.seen(neighbors, |made| made <= version))
    }

    /// The edges `neighbors` follows and those between its vertex and
    /// `other`, with what they carry, as of `version`.
    fn edges_at(&self, version: u64, neighbors: Neighbors, ends: Ends) -> Edges {
        let sees = |made| made <= version;
        let directed = self.seen(EdgesDirected::new(neighbors), sees);
        let degree = self.seen(Degree::new(neighbors), sees);
        (
            sorted(directed),
            degree,
            self.seen(EdgesBetween::new(ends), sees),
        )
    }

    fn contents_at(&self, version: u64, vertex: GlobalVertexId) -> Contents {
        let sees = |made| made <= version;
        let labels = self.seen(NodeLabels::new(vertex), sees);
        let values = PROPERTIES.map(|property| self.seen(PropertyOf::new(vertex, property), sees));
        let all = self.seen(PropertiesOf::new(vertex), sees);
        let each = PROPERTIES.into_iter().zip(&values);
        let each = each.filter_map(|(property, value)| match value {
            Ok(value) => value.map(|value| Ok((property, value))),
            Err(refusal) => Some(Err(*refusal)),
        });
        assert_eq!(all, each.collect(), "each that has a value");
        let edges = sorted(self.seen(Incident::new(vertex, u32::MAX), sees));
        (labels, values, edges)
    }

    /// Every vertex `label` asks for of partitions 0 to 3 as of `version`,
    /// read two at a time.
    fn listed_at(&self, version: u64, label: Option<NodeLabel>) -> Vec<GlobalVertexId> {
        let all = Vgp::new(0)..=Vgp::new(3);
        let mut listed = Vec::new();
        let mut rest = Some(Roster::new(label, all, 2));
        while let Some(roster) = rest {
            let seen = (version, |made| made <= version);
            let page = self.past.list(&self.graph, &roster, seen);
            assert!(page.len() <= 2, "no more than asked for");
            rest = roster.rest(&page);
            listed.extend(page);
        }
        listed
    }

    /// The vertices of those that have an edge, as [`Self::listed_at`] reads them.
    fn tied_at(&self, version: u64, label: Option<NodeLabel>) -> Vec<GlobalVertexId> {
        let mut tied = Vec::new();
        let mut rest = Some(Roster::new(label, Vgp::new(0)..=Vgp::new(3), 2));
        while let Some(roster) = rest {
            let seen = (version, |made| made <= version);
            let page = self.past.tied(&self.graph, &roster, seen);
            assert!(page.len() <= 2, "no more than asked for");
            rest = roster.rest(&page);
            tied.extend(page);
        }
        tied
    }

    /// The vertices that carry `label` as of `version`, sifted by `bounds`.
    fn sifted_at(&self, version: u64, label: NodeLabel, bounds: &[Bounds]) -> Vec<GlobalVertexId> {
        let seen = (version, |made| made <= version);
        self.past.sifted(&self.graph, (label, bounds), seen)
    }

    /// How many vertices carry `label` as of `version`.
    fn counted_at(&self, version: u64, label: Option<NodeLabel>) -> usize {
        // However few it wants of a page.
        let roster = Roster::new(label, Vgp::new(0)..=Vgp::new(3), 1);
        let seen = (version, |made| made <= version);
        let count = self.past.count(&self.graph, &roster, seen);
        usize::try_from(count).unwrap()
    }

    /// The edges of `vertex` as they are now, told from its neighbors.
    fn incident(&self, vertex: GlobalVertexId) -> Result<Vec<Ends>, Refusal> {
        let mut edges = Vec::new();
        for label in (0..3).map(EdgeLabel::new) {
            for to in self.graph.neighbors(vertex, label, Direction::Outgoing)? {
                edges.push(Ends::new(vertex, label, to));
            }
            let into = self.graph.neighbors(vertex, label, Direction::Incoming)?;
            let others = into.into_iter().filter(|from| *from != vertex);
            edges.extend(others.map(|from| Ends::new(from, label, vertex)));
        }
        Ok(edges)
    }

    fn contents(&self, vertex: GlobalVertexId) -> Contents {
        let labels = self.graph.node_labels(vertex);
        let values = PROPERTIES.map(|property| self.graph.property(vertex, property));
        (
            labels.map_err(Refusal::from),
            values.map(|value| value.map_err(Refusal::from)),
            sorted(self.incident(vertex)),
        )
    }
}

fn sorted<T: Ord>(found: Result<Vec<T>, Refusal>) -> Result<Vec<T>, Refusal> {
    found.map(|mut found| {
        found.sort_unstable();
        found
    })
}

const fn out(vertex: GlobalVertexId) -> Neighbors {
    Neighbors::new(vertex, LABEL, Direction::Outgoing)
}

#[test]
fn a_change_seen_after_one_not_seen_is_read_alone() {
    let mut shard = Shard::new();
    let [a, b, c] = [1, 1, 2].map(|vgp| shard.vertex(vgp));
    let _b = shard.apply(&Change::AddEdge(Ends::new(a, LABEL, b)));
    let _c = shard.apply(&Change::AddEdge(Ends::new(a, LABEL, c)));
    let read = |sees: &dyn Fn(u64) -> bool| shard.seen(out(a), sees);
    assert_eq!(read(&|made| made != 4), Ok(vec![c]), "the later one");
    assert_eq!(read(&|made| made != 5), Ok(vec![b]), "the earlier one");
    assert_eq!(read(&|made| made < 4), Ok(vec![]), "neither");
}

#[test]
fn a_vertex_is_listed_and_counted_by_the_changes_seen_alone() {
    let mut shard = Shard::new();
    let [a, b] = [1, 2].map(|vgp| shard.vertex(vgp));
    let label = NodeLabel::new(0);
    for vertex in [a, b] {
        let _labeled = shard.apply(&Change::AddNodeLabel { vertex, label });
    }
    let _taken = shard.apply(&Change::RemoveNodeLabel { vertex: a, label });
    let roster = Roster::new(Some(label), Vgp::new(0)..=Vgp::new(3), 9);
    let found = |until, sees: &dyn Fn(u64) -> bool| {
        let listed = shard.past.list(&shard.graph, &roster, (until, sees));
        let count = shard.past.count(&shard.graph, &roster, (until, sees));
        assert_eq!(u64::try_from(listed.len()), Ok(count));
        listed
    };
    assert_eq!(found(5, &|_| true), [b], "now");
    assert_eq!(found(4, &|made| made <= 4), [a, b], "before the last");
    assert_eq!(found(3, &|made| made <= 3), [a]);
    assert_eq!(found(2, &|made| made <= 2), []);
    // One that was late, of those that came after what is not seen.
    assert_eq!(found(3, &|made| made != 4), []);
    assert_eq!(found(2, &|made| made <= 2 || made == 4), [b]);
}

#[test]
fn a_vertex_not_added_yet_is_missing() {
    let mut shard = Shard::new();
    let a = shard.vertex(1);
    let missing = Refusal::Failed {
        vgp: Vgp::new(1),
        failure: Failure::Missing,
    };
    assert_eq!(shard.at(0, out(a)), Err(missing), "before");
    let before = (Err(missing), [Err(missing); 2], Err(missing));
    assert_eq!(shard.contents_at(0, a), before, "nor has it anything");
    assert_eq!(shard.at(1, out(a)), Ok(vec![]), "since");
}

#[test]
fn what_is_forgotten_is_not_reached() {
    let mut shard = Shard::new();
    let [a, b] = [1, 1].map(|vgp| shard.vertex(vgp));
    for _ in 0..3 {
        let _added = shard.apply(&Change::AddEdge(Ends::new(a, LABEL, b)));
    }
    shard.past.forget(4);
    assert!(!shard.past.reaches(3), "behind the horizon");
    assert!(shard.past.reaches(4), "at it");
    assert_eq!(shard.at(4, out(a)), Ok(vec![b, b]));
    shard.past.forget(2);
    assert!(!shard.past.reaches(3), "the horizon does not go back");
    assert_eq!(shard.at(5, out(a)), Ok(vec![b, b, b]), "the newest");
}

#[test]
fn changes_since_what_is_forgotten_show_nowhere() {
    let mut shard = Shard::new();
    let _vertices = [1, 1].map(|vgp| shard.vertex(vgp));
    shard.past.forget(1);
    let shown = |version| Some(shard.past.spots(&shard.graph, version)?.count());
    assert_eq!([0, 1, 2].map(shown), [None, Some(2), Some(0)]);
}

#[test]
fn each_half_of_a_split_shard_forgets_its_own_changes() {
    let mut left = Shard::new();
    let first = Vgp::new(2);
    let ends = [1, 2].map(|vgp| [vgp, vgp].map(|vgp| left.vertex(vgp)));
    for [from, to] in ends {
        let _added = left.apply(&Change::AddEdge(Ends::new(from, LABEL, to)));
    }
    let right = Shard {
        graph: left.graph.split_off(first).unwrap(),
        past: left.past.split_off(first),
        version: left.version,
    };
    for (mut half, [from, to]) in [left, right].into_iter().zip(ends) {
        let unseen = |shard: &Shard| shard.seen(out(from), |made| made < 5);
        assert_eq!(unseen(&half), Ok(vec![]), "it can still undo the edge");
        half.past.forget(half.version);
        // Not a read it reaches, but one that shows what it kept.
        assert_eq!(unseen(&half), Ok(vec![to]), "it keeps nothing to undo");
    }
}

/// An edge removed is read with what it carried, not what is left carries.
#[test]
fn an_edge_gone_since_carries_what_it_did() {
    let mut shard = Shard::new();
    let [a, b] = [1, 2].map(|vgp| shard.vertex(vgp));
    let ends = Ends::new(a, LABEL, b);
    let [one, two] = [1_u32, 2].map(|value| EdgeValue::of(&value).unwrap());
    for value in [two, one] {
        let _added = shard.apply(&Change::AddEdgeWithValue { ends, value });
    }
    let _removed = shard.apply(&Change::RemoveEdge(ends));
    let edges = |version| shard.edges_at(version, out(a), ends);
    let (one, two) = (Some(one), Some(two));
    assert_eq!(edges(2), (Ok(vec![]), Ok(0), Ok(vec![])));
    assert_eq!(edges(3), (Ok(vec![(b, two)]), Ok(1), Ok(vec![two])));
    let both = (Ok(vec![(b, one), (b, two)]), Ok(2), Ok(vec![one, two]));
    assert_eq!(edges(4), both);
    assert_eq!(
        edges(5),
        (Ok(vec![(b, two)]), Ok(1), Ok(vec![two])),
        "the least went"
    );
}

/// A vertex gone since is read with all it had, and its neighbor with the
/// edge between them.
#[test]
fn a_vertex_gone_since_has_all_it_had() {
    let mut shard = Shard::new();
    let [a, b] = [1, 2].map(|vgp| shard.vertex(vgp));
    let label = NodeLabel::new(7);
    let _labeled = shard.apply(&Change::AddNodeLabel { vertex: a, label });
    let value = PropertyValue::of(&31_u32).unwrap();
    let _valued = shard.apply(&Change::SetProperty {
        vertex: a,
        property: AGE,
        value,
    });
    let ends = Ends::new(a, LABEL, b);
    let _linked = shard.apply(&Change::AddEdge(ends));
    let removed = shard.apply(&Change::RemoveNode(a));
    assert_eq!(removed, Applied::Removed, "with its edge");
    let had = (Ok(vec![label]), [Ok(Some(value)), Ok(None)], Ok(vec![ends]));
    assert_eq!(shard.contents_at(5, a), had);
    assert_eq!(shard.contents_at(6, a), shard.contents(a), "gone");
    assert!(shard.contents(a).0.is_err(), "for good");
    let into = Neighbors::new(b, LABEL, Direction::Incoming);
    assert_eq!(shard.at(5, into), Ok(vec![a]));
    assert_eq!(shard.at(6, into), Ok(vec![]));
    let some = shard.seen(Incident::new(a, 0), |made| made <= 5);
    assert_eq!(some, Ok(vec![]), "no more than asked for");
}

#[test]
fn ghosts_are_not_listed() {
    let mut shard = Shard::new();
    let [a, b] = [1, 2].map(|vgp| shard.vertex(vgp));
    let _linked = shard.apply(&Change::AddEdge(Ends::new(a, LABEL, b)));
    assert_eq!(shard.listed_at(3, None), [a, b], "but the vertices are");
    assert_eq!(shard.listed_at(3, Some(oleaph_graph::GHOST)), []);
}

#[test]
fn as_many_edges_are_read_as_are_asked_for() {
    let mut shard = Shard::new();
    let [a, b, c, d] = [1, 1, 2, 3].map(|vgp| shard.vertex(vgp));
    let around = [(a, b), (a, c), (d, a)].map(|(from, to)| Ends::new(from, LABEL, to));
    for ends in around {
        let _linked = shard.apply(&Change::AddEdge(ends));
    }
    for (most, there) in [(0, 0), (1, 1), (2, 2), (3, 3), (4, 3)] {
        let now = Incident::found(shard.graph.read(&Incident::new(a, most).read()).unwrap());
        assert_eq!(now.unwrap().len(), there, "now, {most} at most");
        let past = shard.seen(Incident::new(a, most), |_| true).unwrap();
        assert_eq!(past.len(), there, "in the past, {most} at most");
    }
}

#[derive(Debug, Clone)]
enum Op {
    Vertex(u32),
    Add(usize, u16, usize),
    Carry(usize, u16, usize, u32),
    Remove(usize, u16, usize),
    Set(usize, u16, u32),
    Unset(usize, u16),
    Label(usize, u16),
    Unlabel(usize, u16),
    Drop(usize),
}

impl Op {
    /// The change it is to one of `vertices`, unless there is none; `None`
    /// too for a vertex to add.
    fn change(self, vertices: &[GlobalVertexId]) -> Option<Change> {
        let ends = |from, label, to| {
            let (from, to) = pick(vertices, from).zip(pick(vertices, to))?;
            Some(Ends::new(from, EdgeLabel::new(label), to))
        };
        Some(match self {
            Self::Vertex(_) => return None,
            Self::Drop(vertex) => Change::RemoveNode(pick(vertices, vertex)?),
            Self::Add(from, label, to) => Change::AddEdge(ends(from, label, to)?),
            Self::Carry(from, label, to, value) => Change::AddEdgeWithValue {
                ends: ends(from, label, to)?,
                value: EdgeValue::of(&value).unwrap(),
            },
            Self::Remove(from, label, to) => Change::RemoveEdge(ends(from, label, to)?),
            Self::Set(vertex, property, value) => Change::SetProperty {
                vertex: pick(vertices, vertex)?,
                property: AnyProperty::new(property),
                value: PropertyValue::of(&value).unwrap(),
            },
            Self::Unset(vertex, property) => Change::RemoveProperty {
                vertex: pick(vertices, vertex)?,
                property: AnyProperty::new(property),
                of: PropertyType::of::<u32>().unwrap(),
            },
            Self::Label(vertex, label) => Change::AddNodeLabel {
                vertex: pick(vertices, vertex)?,
                label: NodeLabel::new(label),
            },
            Self::Unlabel(vertex, label) => Change::RemoveNodeLabel {
                vertex: pick(vertices, vertex)?,
                label: NodeLabel::new(label),
            },
        })
    }
}

fn op() -> impl Strategy<Value = Op> {
    let ends = || (any::<usize>(), 0_u16..2, any::<usize>());
    prop_oneof![
        2 => (0_u32..3).prop_map(Op::Vertex),
        4 => ends().prop_map(|(from, label, to)| Op::Add(from, label, to)),
        // Those of label 2 carry values, and the others none.
        4 => (any::<usize>(), any::<usize>(), 0_u32..3)
            .prop_map(|(from, to, value)| Op::Carry(from, 2, to, value)),
        2 => (any::<usize>(), any::<usize>()).prop_map(|(from, to)| Op::Remove(from, 2, to)),
        3 => ends().prop_map(|(from, label, to)| Op::Remove(from, label, to)),
        2 => (any::<usize>(), 0_u16..2, 0_u32..4).prop_map(|(at, id, to)| Op::Set(at, id, to)),
        1 => (any::<usize>(), 0_u16..2).prop_map(|(at, id)| Op::Unset(at, id)),
        2 => (any::<usize>(), 0_u16..3).prop_map(|(at, id)| Op::Label(at, id)),
        1 => (any::<usize>(), 0_u16..3).prop_map(|(at, id)| Op::Unlabel(at, id)),
        1 => any::<usize>().prop_map(Op::Drop),
    ]
}

/// The last version up to which `sees` holds of all.
fn up_to(sees: &impl Fn(u64) -> bool) -> u64 {
    let made = (1..1000).take_while(|version| sees(*version));
    made.last().unwrap_or_default()
}

fn pick(vertices: &[GlobalVertexId], index: usize) -> Option<GlobalVertexId> {
    vertices.get(index.checked_rem(vertices.len())?).copied()
}

/// Every read of every vertex, each with the edges of its label from the
/// vertex to the one added after it.
fn reads(vertices: &[GlobalVertexId]) -> impl Iterator<Item = (Neighbors, Ends)> + '_ {
    let next = vertices.iter().cycle().skip(1);
    vertices.iter().zip(next).flat_map(|(&vertex, &next)| {
        [0, 1, 2].into_iter().flat_map(move |label| {
            let label = EdgeLabel::new(label);
            [Direction::Outgoing, Direction::Incoming].map(|direction| {
                let read = Neighbors::new(vertex, label, direction);
                (read, Ends::new(vertex, label, next))
            })
        })
    })
}

/// What a read finds, however it is refused, or the vertices a roster lists.
type Seen = Result<Option<Found>, Vec<GlobalVertexId>>;

/// What each read of the first few vertices there may be finds in `graph`, and
/// where it looks.
fn found_at(graph: &Partitions) -> Vec<(Vec<Spots>, Seen)> {
    let nodes = |vgp| (0..6).map(move |node| GlobalVertexId::new(Vgp::new(vgp), NodeId::new(node)));
    let vertices: Vec<_> = (0..3).flat_map(nodes).collect();
    let directed = reads(&vertices).flat_map(|(of, ends)| {
        [
            GraphRead::Neighbors(of),
            GraphRead::Edges(of),
            GraphRead::Degree(of),
            GraphRead::Between(ends),
        ]
    });
    let whole = vertices.iter().flat_map(|vertex| {
        [
            GraphRead::Property(*vertex, AGE),
            GraphRead::Properties(*vertex),
            GraphRead::Labels(*vertex),
            GraphRead::Incident(*vertex, 2),
        ]
    });
    let found = directed.chain(whole);
    let found = found.map(|read| {
        let spots = Spot::read_by(&read).unwrap();
        (vec![spots], Ok(graph.read(&read).ok()))
    });
    let labels = [None, Some(0), Some(1), Some(2)];
    let rosters = labels.into_iter().flat_map(|label| {
        let label = label.map(NodeLabel::new);
        [(0, 2), (1, 1)].map(|(from, to)| Roster::new(label, Vgp::new(from)..=Vgp::new(to), 9))
    });
    let past = Past::since(0);
    let listed = rosters.map(|roster| {
        let listed = past.list(graph, &roster, (0, |_| true));
        (vec![Spot::counted_by(&roster)], Err(listed))
    });
    let sifted = [0, 1].map(|label| {
        let label = NodeLabel::new(label);
        let two = PropertyValue::of(&2_u32).unwrap();
        let bounds = [Bounds::new(AGE, two, two)];
        let sifted = past.sifted(graph, (label, &bounds), (0, |_| true));
        (Spot::sifted_by(label, &bounds).collect(), Err(sifted))
    });
    found.chain(listed).chain(sifted).collect()
}

/// A copy of a graph to which only the deeds of its versions are done.
#[derive(Debug, Default)]
struct Copied {
    vertices: BTreeMap<GlobalVertexId, (BTreeSet<NodeLabel>, BTreeMap<u16, PropertyValue>)>,
    edges: Vec<(Ends, Option<EdgeValue>)>,
}

impl Copied {
    fn undergo(&mut self, deed: Deed) {
        match deed {
            Deed::Changed(row) => {
                let vertex = row.vertex;
                let values = row.values.iter().map(|(of, value)| (of.id(), *value));
                let row = (row.labels.iter().copied().collect(), values.collect());
                let _was = self.vertices.insert(vertex, row);
            }
            Deed::Gone(vertex) => {
                let _had = self.vertices.remove(&vertex);
                let mut edges = self.edges.iter();
                let at = |ends: Ends| ends.from() == vertex || ends.to() == vertex;
                assert!(!edges.any(|(ends, _)| at(*ends)), "its edges went first");
            }
            Deed::Linked(ends, value) => {
                assert!(self.vertices.contains_key(&ends.from()), "where from");
                assert!(self.vertices.contains_key(&ends.to()), "where to");
                self.edges.push((ends, value));
            }
            Deed::Unlinked(ends, value) => {
                let mut edges = self.edges.iter();
                let at = edges.position(|edge| *edge == (ends, value)).unwrap();
                let _went = self.edges.swap_remove(at);
            }
            other => panic!("{other:?}"),
        }
    }

    /// Checks that `graph` holds just the same, of all of `vertices` there
    /// ever were.
    fn check(&self, graph: &Partitions, vertices: &[GlobalVertexId]) {
        let mut edges = 0;
        for vertex in vertices {
            let Some((labels, values)) = self.vertices.get(vertex) else {
                assert!(graph.node_labels(*vertex).is_err(), "{vertex} is gone");
                continue;
            };
            let labeled: BTreeSet<_> = graph.node_labels(*vertex).unwrap().into_iter().collect();
            assert_eq!(labels, &labeled, "{vertex}");
            for property in 0..2 {
                let value = graph.property(*vertex, AnyProperty::new(property));
                assert_eq!(value, Ok(values.get(&property).copied()), "{vertex}");
            }
            for label in (0..3).map(EdgeLabel::new) {
                let read = EdgesDirected::new(Neighbors::new(*vertex, label, Direction::Outgoing));
                let found = EdgesDirected::found(graph.read(&read.read()).unwrap()).unwrap();
                let here = self
                    .edges
                    .iter()
                    .filter(|(ends, _)| ends.from() == *vertex && ends.label() == label);
                let mut here: Vec<_> = here.map(|(ends, value)| (ends.to(), *value)).collect();
                edges = here.len().saturating_add(edges);
                here.sort_unstable();
                assert_eq!(sorted(Ok(found)), Ok(here), "{vertex}");
            }
        }
        assert_eq!(edges, self.edges.len(), "each of a vertex there is");
    }
}

#[test]
fn what_versions_forgotten_did_is_not_told() {
    let mut shard = Shard::new();
    let [_, b] = [1, 2].map(|vgp| shard.vertex(vgp));
    shard.past.forget(1);
    let deeds = |version| shard.past.deeds(&shard.graph, version);
    assert_eq!(deeds(0), None);
    let [Deed::Changed(row)] = &deeds(1).unwrap()[..] else {
        panic!("{:?}", deeds(1));
    };
    assert_eq!(row.vertex, b, "not the first");
    assert_eq!(deeds(2), Some(Vec::new()));
}

proptest! {
    /// Whoever does what the versions did has what they made.
    #[test]
    fn a_copy_that_does_the_deeds_is_the_same(
        ops in proptest::collection::vec(op(), 1..60),
        at_once in 1_usize..6,
    ) {
        let mut shard = Shard::new();
        let mut vertices = Vec::new();
        let mut copied = Copied::default();
        for some in ops.chunks(at_once) {
            let version = shard.version;
            for op in some {
                if let Op::Vertex(vgp) = op {
                    vertices.push(shard.vertex(*vgp));
                } else if let Some(change) = op.clone().change(&vertices)
                    && shard.takes(&change)
                {
                    let _applied = shard.apply(&change);
                }
            }
            for deed in shard.past.deeds(&shard.graph, version).unwrap() {
                copied.undergo(deed);
            }
            copied.check(&shard.graph, &vertices);
        }
    }

    /// Whatever a read finds changes only when a change shows where it looks.
    #[test]
    fn a_change_shows_where_the_reads_it_changes_look(
        ops in proptest::collection::vec(op(), 1..40),
        at_once in 1_usize..4,
    ) {
        let mut shard = Shard::new();
        let mut vertices = Vec::new();
        for some in ops.chunks(at_once) {
            let (before, version) = (found_at(&shard.graph), shard.version);
            for op in some {
                if let Op::Vertex(vgp) = op {
                    vertices.push(shard.vertex(*vgp));
                } else if let Some(change) = op.clone().change(&vertices)
                    && shard.takes(&change)
                {
                    let _applied = shard.apply(&change);
                }
            }
            let shown: Vec<Spots> = shard.past.spots(&shard.graph, version).unwrap().collect();
            for ((spots, was), (_, now)) in before.into_iter().zip(found_at(&shard.graph)) {
                let shows = |change: &Spots| {
                    let mut spots = spots.iter();
                    spots.any(|of| change.start() <= of.end() && of.start() <= change.end())
                };
                prop_assert!(was == now || shown.iter().any(shows), "{:?} {:?}", was, now);
            }
        }
    }

    #[test]
    fn the_past_reads_as_the_graph_did(
        ops in proptest::collection::vec(op(), 1..40),
        forgotten in 0_u64..10,
        at in 0_u32..4,
    ) {
        let mut shard = Shard::new();
        let mut vertices = Vec::new();
        let mut was = Vec::new();
        for op in ops {
            if let Op::Vertex(vgp) = op {
                vertices.push(shard.vertex(vgp));
            } else {
                let Some(change) = op.change(&vertices) else { continue };
                // One of a vertex gone since is refused.
                if !shard.takes(&change) {
                    continue;
                }
                let _applied = shard.apply(&change);
            }
            let found: Vec<_> = reads(&vertices)
                .map(|(read, ends)| {
                    let edges = shard.edges_at(shard.version, read, ends);
                    (read, shard.at(shard.version, read), ends, edges)
                })
                .collect();
            let has: Vec<_> = vertices
                .iter()
                .map(|&vertex| (vertex, shard.contents(vertex)))
                .collect();
            was.push((shard.version, found, has));
        }
        shard.past.forget(forgotten);
        let first = Vgp::new(at);
        let right = Shard {
            graph: shard.graph.split_off(first).unwrap(),
            past: shard.past.split_off(first),
            version: shard.version,
        };
        prop_assert!(shard.past.reaches(forgotten) && right.past.reaches(forgotten));
        for (version, found, has) in &was {
            for (half, is_right) in [(&shard, false), (&right, true)] {
                if *version < forgotten {
                    continue;
                }
                let here = has.iter().map(|(vertex, _)| *vertex);
                let here: Vec<_> = here.filter(|vertex| (vertex.vgp() >= first) == is_right).collect();
                for (label, direction) in [(0, Direction::Outgoing), (2, Direction::Incoming)] {
                    let label = EdgeLabel::new(label);
                    let (fans, carry) =
                        half.all_at(*version, &here, (label, direction), NodeLabel::new(1));
                    let alone = here.iter().map(|vertex| {
                        let read = Neighbors::new(*vertex, label, direction);
                        let mut of_it = found.iter().filter(|(of, ..)| *of == read);
                        of_it.next().unwrap().1.clone()
                    });
                    let alone: Result<Vec<_>, _> = alone.collect();
                    let together = fans.map(|all| {
                        all.each().map(|others| sorted(Ok(others.to_vec())).unwrap()).collect()
                    });
                    prop_assert_eq!(together, alone);
                    let labels = has.iter().filter(|(vertex, _)| here.contains(vertex));
                    let carried = labels.map(|(_, (labels, ..))| {
                        labels.as_ref().is_ok_and(|labels| labels.contains(&NodeLabel::new(1)))
                    });
                    prop_assert_eq!(carry, carried.collect::<Vec<_>>());
                }
            }
        }
        for (version, found, has) in was.into_iter().filter(|(version, ..)| *version >= forgotten) {
            let there = |label: Option<NodeLabel>| {
                let carries = |labels: &Result<Vec<NodeLabel>, _>| {
                    labels.as_ref().is_ok_and(|labels| label.is_none_or(|label| labels.contains(&label)))
                };
                let mut there: Vec<_> = has
                    .iter()
                    .filter(|(_, (labels, ..))| carries(labels))
                    .map(|(vertex, _)| *vertex)
                    .collect();
                there.sort_unstable();
                there
            };
            for label in [None, Some(0), Some(1), Some(2)] {
                let label = label.map(NodeLabel::new);
                let mut listed = shard.listed_at(version, label);
                listed.extend(right.listed_at(version, label));
                let counted = [&shard, &right].map(|half| half.counted_at(version, label));
                let counted: usize = counted.into_iter().sum();
                prop_assert_eq!(counted, listed.len(), "{:?} at {}", label, version);
                prop_assert_eq!(&listed, &there(label), "{:?} at {}", label, version);
                let mut tied = shard.tied_at(version, label);
                tied.extend(right.tied_at(version, label));
                prop_assert!(tied.is_sorted_by(|before, after| before < after), "each once");
                let is_tied_now = |vertex: &GlobalVertexId| {
                    let halves = [&shard, &right].map(|half| half.incident(*vertex));
                    halves.into_iter().flatten().any(|edges| !edges.is_empty())
                };
                let is_now = version == shard.version;
                for vertex in &listed {
                    let is_tied = tied.contains(vertex);
                    if is_now || is_tied_now(vertex) {
                        prop_assert_eq!(is_tied, is_tied_now(vertex), "{:?} at {}", vertex, version);
                    }
                }
                prop_assert!(tied.iter().all(|vertex| listed.contains(vertex)), "of those");
            }
            let [one, two] = [1_u32, 2].map(|value| PropertyValue::of(&value).unwrap());
            for bounds in [Bounds::new(AGE, one, two), Bounds::new(AGE, two, one)] {
                let label = NodeLabel::new(0);
                let mut sifted = shard.sifted_at(version, label, &[bounds]);
                sifted.extend(right.sifted_at(version, label, &[bounds]));
                let all = there(Some(label));
                prop_assert!(sifted.is_sorted_by(|before, after| before < after), "each once");
                prop_assert!(sifted.iter().all(|vertex| all.contains(vertex)));
                for (vertex, (_, [age, _], _)) in has.iter().filter(|(of, _)| all.contains(of)) {
                    let is_out = |value: PropertyValue| {
                        let value = value.bytes();
                        bounds == Bounds::new(AGE, two, one) || value < one.bytes() || two.bytes() < value
                    };
                    let is_ruled_out = age.unwrap().is_some_and(is_out);
                    let is_listed = sifted.contains(vertex);
                    // As nothing was done since, it is known to be out.
                    let is_now = version == shard.version;
                    let is_right = if is_listed { !(is_ruled_out && is_now) } else { is_ruled_out };
                    prop_assert!(is_right);
                }
            }
            // By label and direction, as one hop reads them, and then by
            // vertex, with reads of other kinds between.
            let of = || found.iter().map(|(read, ..)| *read);
            let kinds = of().take(6).enumerate();
            let mut each: Vec<_> = kinds
                .flat_map(|(kind, _)| of().skip(kind).step_by(6))
                .flat_map(|of| [GraphRead::Neighbors(of), GraphRead::Edges(of)])
                .collect();
            // Those of a kind one after another, so that they go together.
            each.sort_by_key(|read| matches!(read, GraphRead::Edges(_)));
            each.extend(of().flat_map(|read| [GraphRead::Neighbors(read), GraphRead::Degree(read)]));
            each.extend(has.iter().map(|(vertex, _)| GraphRead::Incident(*vertex, 1)));
            for half in [&shard, &right] {
                let [alone, together] = half.each_at(version, &each);
                prop_assert_eq!(alone, together, "at {}", version);
            }
            for (vertex, expected) in has {
                let half = if vertex.vgp() < first { &shard } else { &right };
                prop_assert_eq!(half.contents_at(version, vertex), expected, "{} at {}", vertex, version);
            }
            for (read, expected, ends, edges) in found {
                let half = if ends.from().vgp() < first { &shard } else { &right };
                prop_assert_eq!(half.at(version, read), expected, "{:?} at {}", read, version);
                let undone = half.edges_at(version, read, ends);
                prop_assert_eq!(undone, edges, "{:?} and {:?} at {}", read, ends, version);
            }
        }
    }
}
