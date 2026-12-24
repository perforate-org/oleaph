//! What a query changes, as the shards are told it.

use std::collections::BTreeMap;

use lara_graph::NodeLabel;
use oleaph_data::{Record, Value as _};
use oleaph_gql::{Changes, Numbered, Place, RecordOf, Rewritten, Shift};
use oleaph_graph::{
    Change, EdgeIntent, EdgeIntents, EdgeValue, Ends, GlobalVertexId, Removal, Vgp,
};
use oleaph_storage::TxnId;

use super::places::{Numbers, numbered};

/// An edge that a query adds, as the graph is to have it.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Link<'c> {
    ends: Ends,
    /// The number it is to carry and its properties, if it has any.
    kept: Option<(u64, &'c Record)>,
    /// Where indexes are to have an entry of it.
    gained: &'c [Place],
}

impl Link<'_> {
    /// The partition of the vertex that it leaves.
    pub(super) const fn partition(&self) -> Vgp {
        self.ends.from().vgp()
    }

    /// It and where its entries go, if it has properties.
    pub(super) fn gains(&self) -> Option<(Numbered, &[Place])> {
        let (number, _) = self.kept?;
        let ends = self.ends;
        Some((Numbered { ends, number }, self.gained))
    }
}

/// The edges that `changes` adds between vertices numbered as in `numbers`.
/// Those with properties are numbered from one drawn by `id`, which no other
/// transaction has.
pub(super) fn links<'c>(changes: &'c Changes, numbers: &Numbers, id: TxnId) -> Vec<Link<'c>> {
    let mut drawn = drawn(id);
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
    links.collect()
}

/// Numbers for edges, as good as random: those below 2^63 are too many for
/// two edges of a vertex to come upon the same.
fn drawn(id: TxnId) -> impl Iterator<Item = u64> {
    let mut hasher = blake3::Hasher::new_derive_key("oleaph 2026-12 numbers of edges");
    let _hasher = hasher.update(&id.get().to_le_bytes());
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

/// What `changes` does to the graph, the vertices it adds numbered as in
/// `numbers` and the edges being `links`; `None` when it changes a vertex
/// that it removes.
pub(super) fn intents(
    changes: &Changes,
    numbers: &Numbers,
    links: &[Link<'_>],
) -> Option<EdgeIntents> {
    let mut intents = EdgeIntents::NONE;
    for added in &changes.added {
        let vertex = numbered(added.vertex, numbers);
        intents = intents.adding(vertex);
        for &label in &added.labels {
            intents = intents.owning(&Change::AddNodeLabel { vertex, label })?;
        }
    }
    for Rewritten { vertex, labels, .. } in &changes.rewritten {
        for change in labels.iter().flat_map(|shift| relabeling(*vertex, shift)) {
            intents = intents.owning(&change)?;
        }
    }
    let gone = changes.removed.iter().map(|vertex| (*vertex, Vec::new()));
    let mut gone: BTreeMap<GlobalVertexId, Vec<Vgp>> = gone.collect();
    let linked = links.iter().map(|link| match link.kept {
        Some((number, _)) => Some(EdgeIntent::link_with_value(link.ends, carried(number)?)),
        None => Some(EdgeIntent::link(link.ends)),
    });
    // One of a vertex that goes is taken with the vertex.
    let alone = changes.unlinked.iter();
    let alone = alone.filter(|edge| reach(&mut gone, edge.ends) == Taken::Alone);
    let alone = alone.map(|edge| match edge.number {
        Some(number) => Some(EdgeIntent::unlink_with_value(edge.ends, carried(number)?)),
        None => Some(EdgeIntent::unlink(edge.ends)),
    });
    let edges: Option<EdgeIntents> = linked.chain(alone).collect();
    let intents = intents.and(edges?)?;
    let mut removals = gone
        .into_iter()
        .map(|(vertex, reach)| Removal::new(vertex, reach));
    removals.try_fold(intents, EdgeIntents::removing)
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

/// What the records of vertices and edges become, the vertices that
/// `changes` adds numbered as in `numbers` and the edges being `links`: one
/// without properties is none.
pub(super) fn records(
    changes: &Changes,
    numbers: &Numbers,
    links: &[Link<'_>],
) -> Vec<(RecordOf, Option<Vec<u8>>)> {
    let kept = |record: &Record| (!record.is_empty()).then(|| record.to_bytes());
    let added = changes.added.iter().filter_map(|added| {
        let vertex = numbered(added.vertex, numbers);
        Some((RecordOf::vertex(vertex), Some(kept(&added.record)?)))
    });
    let rewritten = changes.rewritten.iter().filter_map(|rewritten| {
        let shift = rewritten.record.as_ref()?;
        Some((RecordOf::vertex(rewritten.vertex), kept(&shift.to)))
    });
    let removed = changes.removed.iter();
    let removed = removed.map(|vertex| (RecordOf::vertex(*vertex), None));
    let linked = links.iter().filter_map(|link| {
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use lara_graph::{EdgeLabel, NodeId};
    use oleaph_graph::{EdgeIntent, Ends, GlobalVertexId, Vgp};

    use super::{BTreeMap, Change, NodeLabel, Shift, Taken, TxnId, drawn, reach, relabeling};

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
        let numbers = |id| drawn(TxnId::new(id)).take(64);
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
