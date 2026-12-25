//! What changes do to a graph and to the keys beside it, once each vertex
//! and edge that they add has a number there.

mod indexed;
mod newcomers;

use std::collections::BTreeMap;

use lara_graph::NodeLabel;
use oleaph_data::{Record, Value as _};
use oleaph_graph::{Change, EdgeIntents, EdgeValue, Ends, GlobalVertexId, Removal, Vgp};

pub use self::indexed::{Held, Indexed, Unkept};
pub use self::newcomers::Newcomers;
use crate::catalog::index::entry::{Numbered, Place};
use crate::run::changed::{Changes, Shift, is_new};
use crate::run::graph::RecordOf;

/// The numbers that new vertices get, by what they went by before.
pub type Numbers = BTreeMap<GlobalVertexId, GlobalVertexId>;

/// The number of `vertex` in the graph, which is in `numbers` if it is new.
fn numbered(vertex: GlobalVertexId, numbers: &Numbers) -> GlobalVertexId {
    numbers.get(&vertex).copied().unwrap_or(vertex)
}

/// [`Changes`], and the numbers of the vertices and the edges they add.
#[derive(Debug)]
pub struct Settled<'c> {
    changes: &'c Changes,
    numbers: &'c Numbers,
    links: Vec<Link<'c>>,
}

/// An edge that a query adds, as the graph is to have it.
#[derive(Debug, PartialEq, Eq)]
struct Link<'c> {
    ends: Ends,
    /// The number it is to carry and its properties, if it has any.
    kept: Option<(u64, &'c Record)>,
    /// Where indexes are to have an entry of it.
    gained: &'c [Place],
}

impl Link<'_> {
    /// It and where its entries go, if it has properties.
    fn gains(&self) -> Option<(Numbered, &[Place])> {
        let (number, _) = self.kept?;
        let ends = self.ends;
        Some((Numbered { ends, number }, self.gained))
    }

    /// The change that adds it.
    fn change(&self) -> Option<Change> {
        let ends = self.ends;
        let Some((number, _)) = self.kept else {
            return Some(Change::AddEdge(ends));
        };
        let value = carried(number)?;
        Some(Change::AddEdgeWithValue { ends, value })
    }
}

impl<'c> Settled<'c> {
    /// `changes`, whose vertices are numbered as in `numbers`. Their edges
    /// with properties are numbered from one that `seed` draws, which no
    /// other changes may have.
    #[must_use]
    pub fn new(changes: &'c Changes, numbers: &'c Numbers, seed: &[u8]) -> Self {
        let mut drawn = drawn(seed);
        let links = changes.linked.iter().map(|linked| {
            let ends = linked.ends;
            let [from, to] = [ends.from(), ends.to()].map(|end| numbered(end, numbers));
            let record = (!linked.record.is_empty()).then_some(&linked.record);
            Link {
                ends: Ends::new(from, ends.label(), to),
                kept: record.and_then(|record| Some((drawn.next()?, record))),
                gained: &linked.gained,
            }
        });
        Self {
            changes,
            numbers,
            links: links.collect(),
        }
    }

    /// What they do to the graph, but for the vertices they add, in an order
    /// it can be done in; `None` when an edge has a number that none may.
    #[must_use]
    pub fn graph(&self) -> Option<Vec<Change>> {
        let (edges, removals) = self.edges()?;
        let removals = removals
            .iter()
            .map(|gone| Change::RemoveNode(gone.vertex()));
        Some(self.relabelings().chain(edges).chain(removals).collect())
    }

    /// All that they do to the graph, for a transaction across shards;
    /// `None` when they change a vertex that they remove.
    #[must_use]
    pub fn intents(&self) -> Option<EdgeIntents> {
        let mut intents = EdgeIntents::NONE;
        for added in &self.changes.added {
            let vertex = numbered(added.vertex, self.numbers);
            intents = intents.adding(vertex);
            for &label in &added.labels {
                intents = intents.owning(&Change::AddNodeLabel { vertex, label })?;
            }
        }
        for change in self.relabelings() {
            intents = intents.owning(&change)?;
        }
        let (edges, removals) = self.edges()?;
        let edges: Option<EdgeIntents> = edges.iter().map(Change::intent).collect();
        let intents = intents.and(edges?)?;
        let mut removals = removals.into_iter();
        removals.try_fold(intents, EdgeIntents::removing)
    }

    /// The changes to the labels of vertices the graph has.
    fn relabelings(&self) -> impl Iterator<Item = Change> {
        let rewritten = self.changes.rewritten.iter();
        rewritten.flat_map(|rewritten| {
            let labels = rewritten.labels.iter();
            labels.flat_map(|shift| relabeling(rewritten.vertex, shift))
        })
    }

    /// The changes to edges, and the vertices that go, each with the edges
    /// that go with it.
    fn edges(&self) -> Option<(Vec<Change>, Vec<Removal>)> {
        let gone = self.changes.removed.iter();
        let gone = gone.map(|vertex| (*vertex, Vec::new()));
        let mut gone: BTreeMap<GlobalVertexId, Vec<Vgp>> = gone.collect();
        // One of a vertex that goes is taken with the vertex.
        let alone = self.changes.unlinked.iter();
        let alone = alone.filter(|edge| reach(&mut gone, edge.ends) == Taken::Alone);
        let alone = alone.map(|edge| {
            let ends = edge.ends;
            let Some(number) = edge.number else {
                return Some(Change::RemoveEdge(ends));
            };
            let value = carried(number)?;
            Some(Change::RemoveEdgeWithValue { ends, value })
        });
        let edges = alone.chain(self.links.iter().map(Link::change));
        let edges = edges.collect::<Option<_>>()?;
        let removals = gone.into_iter();
        let removals = removals.map(|(vertex, reach)| Removal::new(vertex, reach));
        Some((edges, removals.collect()))
    }

    /// What the records of vertices and edges become: one without properties
    /// is none.
    #[must_use]
    pub fn records(&self) -> Vec<(RecordOf, Option<Vec<u8>>)> {
        let changes = self.changes;
        let kept = |record: &Record| (!record.is_empty()).then(|| record.to_bytes());
        let added = changes.added.iter().filter_map(|added| {
            let vertex = numbered(added.vertex, self.numbers);
            Some((RecordOf::vertex(vertex), Some(kept(&added.record)?)))
        });
        let rewritten = changes.rewritten.iter().filter_map(|rewritten| {
            let shift = rewritten.record.as_ref()?;
            Some((RecordOf::vertex(rewritten.vertex), kept(&shift.to)))
        });
        let removed = changes.removed.iter();
        let removed = removed.map(|vertex| (RecordOf::vertex(*vertex), None));
        let linked = self.links.iter().filter_map(|link| {
            let (number, record) = link.kept?;
            Some((RecordOf::edge(link.ends.from(), number), kept(record)))
        });
        let revised = changes.revised.iter();
        let revised = revised.map(|revised| (revised.place(), kept(&revised.record.to)));
        let unlinked = changes
            .unlinked
            .iter()
            .filter_map(|edge| Some((RecordOf::edge(edge.ends.from(), edge.number?), None)));
        let vertices = added.chain(rewritten).chain(removed);
        vertices
            .chain(linked)
            .chain(revised)
            .chain(unlinked)
            .collect()
    }

    /// Where the records of the edges that they add to vertices of the graph
    /// lie, whose numbers another edge may have.
    #[must_use]
    pub fn numbered(&self) -> Vec<RecordOf> {
        let kept = self.links.iter().filter_map(|link| {
            let (number, _) = link.kept?;
            let from = link.ends.from();
            (!is_new(from)).then(|| RecordOf::edge(from, number))
        });
        kept.collect()
    }

    /// What they do to indexes.
    #[must_use]
    pub fn indexed(&self) -> Indexed {
        Indexed::of(self.changes, self.numbers, &self.links)
    }
}

/// Numbers for edges, as good as random: those below 2^63 are too many for
/// two edges of a vertex to come upon the same.
fn drawn(seed: &[u8]) -> impl Iterator<Item = u64> + use<> {
    let mut hasher = blake3::Hasher::new_derive_key("oleaph 2026-12 numbers of edges");
    let _hasher = hasher.update(seed);
    let mut drawn = hasher.finalize_xof();
    std::iter::repeat_with(move || {
        let mut number = [0; 8];
        drawn.fill(&mut number);
        u64::from_le_bytes(number) >> 1
    })
}

/// What an edge carries that goes by `number`.
fn carried(number: u64) -> Option<EdgeValue> {
    EdgeValue::of(&number).ok()
}

/// What takes an edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Taken {
    /// A change of its own.
    Alone,
    /// The removal of one of its ends.
    Along,
}

/// Notes in `gone`, the partitions that vertices which go have edges to,
/// where the edge `ends` leads, and says what takes it.
fn reach(gone: &mut BTreeMap<GlobalVertexId, Vec<Vgp>>, ends: Ends) -> Taken {
    let mut taken = Taken::Alone;
    for (vertex, other) in [(ends.from(), ends.to()), (ends.to(), ends.from())] {
        if let Some(reach) = gone.get_mut(&vertex) {
            reach.push(other.vgp());
            taken = Taken::Along;
        }
    }
    taken
}

/// The changes that `shift` makes to the labels of `vertex`.
fn relabeling(
    vertex: GlobalVertexId,
    shift: &Shift<Vec<NodeLabel>>,
) -> impl Iterator<Item = Change> {
    let Shift { from, to } = shift;
    let lost = from.iter().filter(|label| !to.contains(label));
    let gained = to.iter().filter(|label| !from.contains(label));
    let lost = lost.map(move |&label| Change::RemoveNodeLabel { vertex, label });
    lost.chain(gained.map(move |&label| Change::AddNodeLabel { vertex, label }))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use lara_graph::{EdgeLabel, NodeId};
    use oleaph_graph::{EdgeIntent, Ends, GlobalVertexId, Vgp};

    use super::{BTreeMap, Change, NodeLabel, Shift, Taken, drawn, reach, relabeling};

    fn vertex(vgp: u16) -> GlobalVertexId {
        GlobalVertexId::new(Vgp::new(vgp), NodeId::new(4))
    }

    #[test]
    fn only_labels_that_differ_change() {
        let labels = |labels: &[u16]| labels.iter().copied().map(NodeLabel::new).collect();
        let shift: Shift<Vec<_>> = Shift {
            from: labels(&[1, 2]),
            to: labels(&[2, 3]),
        };
        let (vertex, [lost, gained]) = (vertex(1), [1, 3].map(NodeLabel::new));
        let changes: Vec<_> = relabeling(vertex, &shift).collect();
        let lost = Change::RemoveNodeLabel {
            vertex,
            label: lost,
        };
        let gained = Change::AddNodeLabel {
            vertex,
            label: gained,
        };
        assert_eq!(changes, [lost, gained]);
    }

    #[test]
    fn edges_are_numbered_apart_in_the_lower_half() {
        let numbers = |id| drawn(&[id]).take(64);
        let all: BTreeSet<_> = numbers(1).chain(numbers(2)).collect();
        assert_eq!(all.len(), 128, "no two alike");
        assert!(numbers(1).eq(numbers(1)), "by the id alone");
        let last = all.last().unwrap();
        assert!((1 << 62..1 << 63).contains(last), "of all the half");
    }

    #[test]
    fn an_edge_of_a_vertex_that_goes_is_taken_with_it() {
        let ends = |from, to| Ends::new(vertex(from), EdgeLabel::new(2), vertex(to));
        let mut gone = BTreeMap::from([(vertex(1), vec![]), (vertex(2), vec![])]);
        for (edge, taken) in [
            (ends(3, 4), Taken::Alone),
            (ends(3, 1), Taken::Along),
            (ends(1, 2), Taken::Along),
        ] {
            assert_eq!(
                reach(&mut gone, edge),
                taken,
                "{:?}",
                EdgeIntent::unlink(edge)
            );
        }
        let vgps = |vgps: &[u16]| vgps.iter().copied().map(Vgp::new).collect::<Vec<_>>();
        let wanted = [(vertex(1), vgps(&[3, 2])), (vertex(2), vgps(&[1]))];
        assert_eq!(gone, wanted.into());
    }
}
