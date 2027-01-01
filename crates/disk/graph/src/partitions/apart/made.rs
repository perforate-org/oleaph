//! What a graph is told to do, and what that did to it.

use super::answer::Answer;
use crate::change::{Change, TooManyLabels};
use crate::intent::EdgeIntent;
use crate::partitions::Effect;
use crate::partitions::removal::{Lost, Vanished};

/// A change that was made to a graph, with its effect: what a
/// [`Past`](crate::Past) keeps of it, and what two replicas of the graph that
/// made the same changes have in common.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Made<'a> {
    what: What<'a>,
    effect: &'a Effect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum What<'a> {
    Change(&'a Change),
    Edge(&'a EdgeIntent),
    /// Vertices went, with their edges.
    Removal,
}

const CHANGE: u8 = 0;
const EDGE: u8 = 1;
const REMOVAL: u8 = 2;

const CARRIED_NOTHING: u8 = 0;
const CARRIED: u8 = 1;

impl<'a> Made<'a> {
    /// That `change` had `effect`.
    #[must_use]
    pub const fn change(change: &'a Change, effect: &'a Effect) -> Self {
        let what = What::Change(change);
        Self { what, effect }
    }

    /// That carrying out `intent` had `effect`.
    #[must_use]
    pub const fn edge(intent: &'a EdgeIntent, effect: &'a Effect) -> Self {
        let what = What::Edge(intent);
        Self { what, effect }
    }

    /// That a part of a transaction removed a vertex, which had `effect`.
    #[must_use]
    pub const fn removal(effect: &'a Effect) -> Self {
        let what = What::Removal;
        Self { what, effect }
    }

    pub(super) const fn what(&self) -> What<'a> {
        self.what
    }

    pub(super) const fn effect(&self) -> &'a Effect {
        self.effect
    }

    /// Appends what it was and did, the same for each replica that did as
    /// much, in whatever order its graph keeps its edges:
    ///
    /// ```text
    /// made  = (0 change | 1 intent | 2) answer took u64(lost) u64(vertex)*
    /// took  = 0 | 1 value      (what the edge removed carried)
    /// ```
    ///
    /// `change` is as [`Change::encode`] writes it, `intent` as
    /// [`EdgeIntent::encode`] and `answer` as [`Answer::encode`]. `lost` counts
    /// the edges, labels and values that went with the vertices that went,
    /// which follow, and those.
    ///
    /// # Errors
    ///
    /// As [`Change::encode`] does.
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<(), TooManyLabels> {
        match self.what {
            What::Change(change) => {
                out.push(CHANGE);
                change.encode(out)?;
            }
            What::Edge(intent) => {
                out.push(EDGE);
                intent.encode(out);
            }
            What::Removal => out.push(REMOVAL),
        }
        Answer::Applied(self.effect.applied()).encode(out);
        if let Some(value) = self.effect.took() {
            out.push(CARRIED);
            value.encode(out);
        } else {
            out.push(CARRIED_NOTHING);
        }
        let vanished = self.effect.vanished().into_iter();
        let (mut count, mut gone) = (0_u64, Vec::new());
        for (vertex, lost) in vanished.flat_map(Vanished::lost) {
            count = count.saturating_add(1);
            if matches!(lost, Lost::Vertex) {
                gone.push(vertex.to_bits());
            }
        }
        out.extend_from_slice(&count.to_le_bytes());
        gone.sort_unstable();
        out.extend(gone.into_iter().flat_map(u64::to_le_bytes));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::{EdgeLabel, NodeId, NodeLabel};

    use super::*;
    use crate::id::{Ends, GlobalVertexId, Vgp};
    use crate::partitions::{Applied, Partitions};
    use crate::value::EdgeValue;

    const VGP: Vgp = Vgp::new(3);

    fn written(made: &Made<'_>) -> Vec<u8> {
        let mut out = Vec::new();
        made.encode(&mut out).unwrap();
        out
    }

    /// Makes `change` in `graph`: what is told of it.
    fn make(graph: &mut Partitions, change: &Change) -> Vec<u8> {
        let effect = graph.make(change).unwrap();
        written(&Made::change(change, &effect))
    }

    /// A graph with the vertices 0 to 2, and edges that carry `values` from
    /// the first to the second, in this order.
    fn graph(values: [u64; 2]) -> Partitions {
        let mut graph = Partitions::default();
        graph.hold(VGP).unwrap();
        for _ in 0..3 {
            let labels = vec![NodeLabel::new(5)];
            let _added = make(&mut graph, &Change::AddNode { vgp: VGP, labels });
        }
        for value in values {
            let value = EdgeValue::of(&value).unwrap();
            let _linked = make(
                &mut graph,
                &Change::AddEdgeWithValue {
                    ends: ends(),
                    value,
                },
            );
        }
        graph
    }

    fn vertex(node: u32) -> GlobalVertexId {
        GlobalVertexId::new(VGP, NodeId::new(node))
    }

    fn ends() -> Ends {
        Ends::new(vertex(0), EdgeLabel::new(1), vertex(1))
    }

    #[test]
    fn what_was_done_tells_what_it_took_and_found() {
        let (one, other) = (Change::RemoveEdge(ends()), Change::RemoveNode(vertex(0)));
        let took = [[1, 2], [3, 4]].map(|values| make(&mut graph(values), &one));
        assert_ne!(took[0], took[1], "it carried something else");
        let gone = [[1, 2], [2, 1]].map(|values| make(&mut graph(values), &other));
        assert_eq!(gone[0], gone[1], "in whatever order its edges were");
        let mut fewer = graph([1, 2]);
        let _took = make(&mut fewer, &one);
        assert_ne!(make(&mut fewer, &other), gone[0], "it lost one less");
        let bits = vertex(0).to_bits().to_le_bytes();
        assert!(gone[0].ends_with(&bits), "the vertex itself");
    }

    #[test]
    fn what_was_done_tells_what_it_was() {
        let change = Change::AddEdge(ends());
        let linked = Effect::from(Applied::Linked);
        let intent = change.intent().unwrap();
        let removed = Effect::from(Applied::Removed);
        let all = [
            Made::change(&change, &linked),
            Made::change(&change, &removed),
            Made::edge(&intent, &linked),
            Made::removal(&removed),
        ];
        let written: std::collections::BTreeSet<_> = all.iter().map(written).collect();
        assert_eq!(written.len(), all.len());
    }
}
