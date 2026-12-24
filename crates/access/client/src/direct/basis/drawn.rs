//! What a query changes, as the shards are told it.

use std::collections::BTreeMap;

use lara_graph::NodeLabel;
use oleaph_data::{Record, Value as _};
use oleaph_gql::{Changes, Rewritten, Shift};
use oleaph_graph::{Change, EdgeIntent, EdgeIntents, Ends, GlobalVertexId, Removal, Vgp};

use super::places::Numbers;

/// The number of `vertex` in the graph, which is in `numbers` if it is new.
fn numbered(vertex: GlobalVertexId, numbers: &Numbers) -> GlobalVertexId {
    numbers.get(&vertex).copied().unwrap_or(vertex)
}

/// What `changes` does to the graph, the vertices it adds numbered as in
/// `numbers`; `None` when it changes a vertex that it removes.
pub(super) fn intents(changes: &Changes, numbers: &Numbers) -> Option<EdgeIntents> {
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
    let linked = changes.linked.iter().map(|ends| {
        let [from, to] = [ends.from(), ends.to()].map(|end| numbered(end, numbers));
        EdgeIntent::link(Ends::new(from, ends.label(), to))
    });
    // One of a vertex that goes is taken with the vertex.
    let alone = changes.unlinked.iter().copied();
    let alone = alone.filter(|ends| reach(&mut gone, *ends) == Taken::Alone);
    let edges: EdgeIntents = linked.chain(alone.map(EdgeIntent::unlink)).collect();
    let intents = intents.and(edges)?;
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

/// What the records of vertices become, the vertices that `changes` adds
/// numbered as in `numbers`: one without properties is none.
pub(super) fn records(
    changes: &Changes,
    numbers: &Numbers,
) -> Vec<(GlobalVertexId, Option<Vec<u8>>)> {
    let kept = |record: &Record| (!record.is_empty()).then(|| record.to_bytes());
    let added = changes.added.iter().filter_map(|added| {
        let record = kept(&added.record)?;
        Some((numbered(added.vertex, numbers), Some(record)))
    });
    let rewritten = changes.rewritten.iter().filter_map(|rewritten| {
        let shift = rewritten.record.as_ref()?;
        Some((rewritten.vertex, kept(&shift.to)))
    });
    let removed = changes.removed.iter().map(|vertex| (*vertex, None));
    added.chain(rewritten).chain(removed).collect()
}

#[cfg(test)]
mod tests {
    use lara_graph::{EdgeLabel, NodeId};
    use oleaph_graph::{EdgeIntent, Ends, GlobalVertexId, Vgp};

    use super::{BTreeMap, Change, NodeLabel, Shift, Taken, reach, relabeling};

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
