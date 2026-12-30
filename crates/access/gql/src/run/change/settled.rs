//! What changes do to a graph and to the keys beside it, once each vertex
//! and edge that they add has a number there.

mod indexed;
mod newcomers;

use std::collections::{BTreeMap, BTreeSet};

use lara_graph::NodeLabel;
use oleaph_data::{Record, Value as _};
use oleaph_graph::{Change, EdgeIntents, EdgeValue, Ends, GlobalVertexId, Removal, Vgp};

pub use self::indexed::{Held, Indexed, Unkept};
pub use self::newcomers::Newcomers;
use crate::catalog::index::entry::Place;
use crate::catalog::layout::{Bond, Numbered};
use crate::catalog::mark::Mark;
use crate::run::facts::changed::{Changes, Shift, is_new};
use crate::run::graph::RecordOf;

/// The numbers that new vertices get, by what they went by before.
pub type Numbers = BTreeMap<GlobalVertexId, GlobalVertexId>;

/// What the edges that a query adds carry, where there is a choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no third")]
pub enum Carrying {
    /// Their properties. A graph that has one like it does not take it.
    Properties,
    /// A number, by which the graph keeps their properties beside them.
    Number,
}

/// The number of `vertex` in the graph, which is in `numbers` if it is new.
fn numbered(vertex: GlobalVertexId, numbers: &Numbers) -> GlobalVertexId {
    numbers.get(&vertex).copied().unwrap_or(vertex)
}

/// The mark of the partition of `vertex`, which has none before it has a
/// number.
fn mark(vertex: GlobalVertexId) -> Option<Vec<u8>> {
    (!is_new(vertex)).then(|| Mark::key(vertex.vgp()))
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
    edge: Bond,
    record: &'c Record,
    /// Where indexes are to have an entry of it.
    gained: &'c [Place],
}

/// The vertices that changes add to partitions, each of which numbers them in turn.
struct Additions {
    /// All, by their numbers.
    all: BTreeSet<GlobalVertexId>,
    /// Those of them that go at once, for the next to have its number.
    passed: Vec<GlobalVertexId>,
}

impl Link<'_> {
    /// The marks of the partitions of the vertices that it is between.
    fn marks(&self) -> impl Iterator<Item = Vec<u8>> + use<> {
        let ends = self.edge.ends();
        [ends.from(), ends.to()].into_iter().filter_map(mark)
    }

    /// It and where its entries go, if it has properties.
    fn gains(&self) -> Option<(Numbered, &[Place])> {
        Some((self.edge.numbered()?, self.gained))
    }
}

impl<'c> Settled<'c> {
    /// `changes`, whose vertices are numbered as in `numbers` and whose edges
    /// carry what `carrying` says. Those that carry a number have one that
    /// `seed` draws, which no other changes may have.
    #[must_use]
    pub fn new(
        changes: &'c Changes,
        (numbers, carrying): (&'c Numbers, Carrying),
        seed: &[u8],
    ) -> Self {
        let mut drawn = drawn(seed);
        let links = changes.linked.iter().map(|linked| {
            let ends = linked.ends;
            let between = [ends.from(), ends.to()].map(|end| numbered(end, numbers));
            let packed = match carrying {
                Carrying::Properties => linked.packed(between),
                Carrying::Number => None,
            };
            let edge = packed.or_else(|| linked.numbered(between, drawn.next()?));
            let [from, to] = between;
            Link {
                edge: edge.unwrap_or_else(|| Bond::Bare(Ends::new(from, ends.label(), to))),
                record: &linked.record,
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
        let (alone, removals) = self.unlinked();
        let unlinked = alone.iter().map(Bond::removed);
        let linked = self.links.iter().map(|link| link.edge.added());
        let edges = unlinked.chain(linked).collect::<Option<Vec<_>>>()?;
        let removals = removals
            .iter()
            .map(|gone| Change::RemoveNode(gone.vertex()));
        let vertices = self.relabelings().chain(self.layings());
        Some(vertices.chain(edges).chain(removals).collect())
    }

    /// All that they do to the graph, for a transaction across shards;
    /// `None` when they change a vertex that they remove.
    #[must_use]
    pub fn intents(&self) -> Option<EdgeIntents> {
        let Additions { all, passed } = self.additions();
        let mut intents = all.into_iter().fold(EdgeIntents::NONE, EdgeIntents::adding);
        for added in &self.changes.added {
            let vertex = numbered(added.vertex, self.numbers);
            for &label in &added.labels {
                intents = intents.owning(&Change::AddNodeLabel { vertex, label })?;
            }
        }
        for change in self.relabelings().chain(self.layings()) {
            intents = intents.owning(&change)?;
        }
        let (alone, removals) = self.unlinked();
        let unlinked = alone.iter().map(Bond::unlink);
        let linked = self.links.iter().map(|link| link.edge.link());
        let edges: Option<EdgeIntents> = unlinked.chain(linked).collect();
        let intents = intents.and(edges?)?;
        let passed = passed.into_iter().map(|vertex| Removal::new(vertex, []));
        let mut removals = removals.into_iter().chain(passed);
        removals.try_fold(intents, EdgeIntents::removing)
    }

    /// The vertices they add. Somebody was told the number of each in `numbers`, also of
    /// one that is not to be there any more.
    fn additions(&self) -> Additions {
        let added = self.changes.added.iter();
        let mut all: BTreeSet<_> = added
            .map(|added| numbered(added.vertex, self.numbers))
            .collect();
        let gone = self.numbers.values().filter(|number| !all.contains(number));
        let passed = gone.filter(|gone| {
            let mut later = all.range(*gone..);
            later.next().is_some_and(|next| next.vgp() == gone.vgp())
        });
        let passed: Vec<_> = passed.copied().collect();
        all.extend(&passed);
        Additions { all, passed }
    }

    /// The changes to the labels of vertices the graph has.
    fn relabelings(&self) -> impl Iterator<Item = Change> {
        let rewritten = self.changes.rewritten.iter();
        rewritten.flat_map(|rewritten| {
            let labels = rewritten.labels.iter();
            labels.flat_map(|shift| relabeling(rewritten.vertex, shift))
        })
    }

    /// The changes to what vertices have in columns.
    fn layings(&self) -> impl Iterator<Item = Change> {
        let added = self.changes.added.iter();
        let added = added.map(|added| (numbered(added.vertex, self.numbers), &added.laying));
        let rewritten = self.changes.rewritten.iter();
        let rewritten = rewritten.map(|rewritten| (rewritten.vertex, &rewritten.laying));
        let laid = added.chain(rewritten);
        laid.flat_map(|(vertex, laying)| laying.changes(vertex))
    }

    /// The edges that go by themselves, and the vertices that go, each with
    /// the edges that go with it.
    fn unlinked(&self) -> (Vec<Bond>, Vec<Removal>) {
        let gone = self.changes.removed.iter();
        let gone = gone.map(|vertex| (*vertex, Vec::new()));
        let mut gone: BTreeMap<GlobalVertexId, Vec<Vgp>> = gone.collect();
        // One of a vertex that goes is taken with the vertex.
        let alone = self.changes.unlinked.iter().map(|unlinked| unlinked.edge);
        let alone = alone.filter(|edge| reach(&mut gone, edge.ends()) == Taken::Alone);
        let alone = alone.collect();
        let removals = gone.into_iter();
        let removals = removals.map(|(vertex, reach)| Removal::new(vertex, reach));
        (alone, removals.collect())
    }

    /// What the records of vertices and edges become: one without properties
    /// is none.
    #[must_use]
    pub fn records(&self) -> Vec<(RecordOf, Option<Vec<u8>>)> {
        let changes = self.changes;
        let kept = |record: &Record| (!record.is_empty()).then(|| record.to_bytes());
        let added = changes.added.iter().filter_map(|added| {
            let vertex = numbered(added.vertex, self.numbers);
            Some((
                RecordOf::vertex(vertex),
                Some(kept(added.laying.record()?)?),
            ))
        });
        let rewritten = changes.rewritten.iter().filter_map(|rewritten| {
            let record = rewritten.laying.record()?;
            Some((RecordOf::vertex(rewritten.vertex), kept(record)))
        });
        let removed = changes.removed.iter();
        let removed = removed.map(|vertex| (RecordOf::vertex(*vertex), None));
        let linked = self
            .links
            .iter()
            .filter_map(|link| Some((RecordOf::of(&link.edge)?, kept(link.record))));
        let revised = changes.revised.iter();
        let revised = revised.map(|revised| (revised.place(), kept(&revised.record.to)));
        let unlinked = changes
            .unlinked
            .iter()
            .filter_map(|unlinked| Some((RecordOf::of(&unlinked.edge)?, None)));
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
        let of_old = |link: &&Link<'_>| !is_new(link.edge.ends().from());
        let old = self.links.iter().filter(of_old);
        old.filter_map(|link| RecordOf::of(&link.edge)).collect()
    }

    /// The edges that they add between vertices of the graph and that carry
    /// their properties, of which it may have one alike.
    pub fn packed(&self) -> impl Iterator<Item = (Ends, EdgeValue)> {
        let edges = self.links.iter().map(|link| link.edge);
        edges.filter_map(|edge| {
            let Bond::Packed(ends, value) = edge else {
                return None;
            };
            let is_old = !is_new(ends.from()) && !is_new(ends.to());
            is_old.then_some((ends, value))
        })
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
    use oleaph_graph::{EdgeIntent, EdgeValue, Ends, GlobalVertexId, Vgp};

    use super::{
        BTreeMap, Bond, Carrying, Change, NodeLabel, Numbers, Record, Removal, Settled, Shift,
        Taken, drawn, reach, relabeling,
    };
    use crate::catalog::columns::Laying;
    use crate::catalog::mark::Mark;
    use crate::run::facts::changed::{Added, Changes, Linked, new_vertex};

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
    fn an_edge_marks_the_partitions_of_both_its_ends() {
        let changes = Changes {
            linked: vec![Linked {
                ends: Ends::new(vertex(3), EdgeLabel::new(2), vertex(9)),
                record: Record::default(),
                packed: None,
                gained: Vec::new(),
            }],
            ..Changes::default()
        };
        let numbers = Numbers::new();
        let settled = Settled::new(&changes, (&numbers, Carrying::Properties), &[]);
        let marked = [3, 9].map(|vgp| Mark::key(Vgp::new(vgp)));
        assert_eq!(settled.indexed().doubted(), marked);
    }

    #[test]
    fn an_edge_of_a_new_vertex_is_like_no_other() {
        let new = new_vertex(1).unwrap();
        let value = EdgeValue::of(&7_u64).unwrap();
        let linked = [(vertex(3), vertex(9)), (new, vertex(9)), (vertex(3), new)];
        let linked = linked.map(|(from, to)| Linked {
            ends: Ends::new(from, EdgeLabel::new(0x8000), to),
            record: Record::default(),
            packed: Some(value),
            gained: Vec::new(),
        });
        let changes = Changes {
            linked: linked.to_vec(),
            ..Changes::default()
        };
        let numbers = Numbers::new();
        let settled = Settled::new(&changes, (&numbers, Carrying::Properties), &[]);
        let packed: Vec<_> = settled.packed().collect();
        let between = [vertex(3), vertex(9)];
        let old = changes.linked.first().and_then(|old| old.packed(between));
        let [(ends, with)] = *packed else {
            panic!("{packed:?} is not one");
        };
        assert_eq!(old, Some(Bond::Packed(ends, with)));
    }

    #[test]
    fn a_vertex_that_is_gone_keeps_the_number_that_was_told() {
        let new = [1, 2, 3, 4, 5].map(|nth| new_vertex(nth).unwrap());
        let ids = [(3, 7), (3, 8), (4, 0), (3, 9), (5, 1)];
        let ids = ids.map(|(vgp, node)| GlobalVertexId::new(Vgp::new(vgp), NodeId::new(node)));
        let numbers: Numbers = new.into_iter().zip(ids).collect();
        let settled = |left: &[usize]| {
            let added = left.iter().map(|nth| Added {
                vertex: new[*nth],
                labels: Vec::new(),
                record: Record::default(),
                laying: Laying::default(),
                near: Vec::new(),
            });
            let changes = Changes {
                added: added.collect(),
                ..Changes::default()
            };
            let settled = Settled::new(&changes, (&numbers, Carrying::Properties), &[]);
            let intents = settled.intents().unwrap();
            let gone: Vec<_> = intents.removals().map(Removal::vertex).collect();
            (intents.additions().collect::<Vec<_>>(), gone)
        };
        let [one, two, other, three, last] = ids;
        let all = vec![one, two, three, other, last];
        assert_eq!(settled(&[0, 1, 2, 3, 4]), (all, vec![]));
        // Nothing comes after it in its partition.
        assert_eq!(settled(&[0, 1, 4]), (vec![one, two, last], vec![]));
        let (added, gone) = settled(&[3]);
        assert_eq!((added, gone), (vec![one, two, three], vec![one, two]));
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
