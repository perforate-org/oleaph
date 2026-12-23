//! How a client removes a vertex whose edges lead to other shards, or are
//! too many to go at once: what to read, what to change after it, and what
//! that came to. [`Direct`](super::Direct) does the reading and committing.

use std::collections::BTreeSet;

use oleaph_graph::{
    Answer, Applied, EdgeIntent, Ends, GlobalVertexId, Incident, MOST_EDGES, Refusal, Removal,
};
use oleaph_shard::NamespaceId;

use crate::across::Across;
use crate::shards::{Error, Shards};

/// How many edges a transaction takes from a vertex that has too many.
const THINNED: u32 = 1 << 12;

/// A vertex to remove with every edge at it, in one transaction across the
/// shards they lead to.
///
/// One with too many edges is thinned first, in transactions of their own:
/// whoever reads it then sees it with some of its edges, each still at both
/// its ends. Left there it stays, to be removed again.
#[derive(Debug, Clone, Copy)]
pub(super) struct Removing {
    vertex: GlobalVertexId,
    next: Next,
}

/// What the next transaction does to the vertex.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Next {
    /// Takes some of its edges, as it has too many.
    Thin,
    /// Removes it whole.
    Remove,
}

/// What a transaction came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Heard {
    /// The graph answers so, and nothing is left to do.
    Done(Answer),
    /// Some edges went, and the vertex is still there.
    Further,
    /// The edges at the vertex are not those read any more.
    Stale,
}

impl Removing {
    /// What is left to do after `answer` of the vertex's own shard, if that
    /// is that it cannot remove the vertex alone.
    pub(super) const fn after(answer: Answer) -> Option<Self> {
        let (vertex, next) = if let Answer::Refused(Refusal::Scattered(vertex)) = answer {
            (vertex, Next::Remove)
        } else if let Answer::Refused(Refusal::Crowded(vertex)) = answer {
            (vertex, Next::Thin)
        } else {
            return None;
        };
        Some(Self { vertex, next })
    }

    /// The edges to read before the next transaction.
    pub(super) const fn read(&self) -> Incident {
        let most = match self.next {
            Next::Thin => THINNED,
            Next::Remove => MOST_EDGES,
        };
        Incident::new(self.vertex, most)
    }

    /// Puts into `across` what the next transaction changes in the graph of
    /// `namespace`, `edges` being those read.
    pub(super) async fn change<S: Shards>(
        &self,
        across: &mut Across<'_, S>,
        namespace: NamespaceId,
        edges: &[Ends],
    ) -> Result<(), Error> {
        match self.next {
            Next::Thin => {
                // An edge from the vertex to itself is listed at both ends.
                let distinct: BTreeSet<&Ends> = edges.iter().collect();
                for &ends in distinct {
                    let unlink = EdgeIntent::unlink(ends);
                    across.change_edge_in(namespace, unlink).await?;
                }
                Ok(())
            }
            Next::Remove => {
                let ends = edges.iter().flat_map(|ends| [ends.from(), ends.to()]);
                let removal = Removal::new(self.vertex, ends.map(GlobalVertexId::vgp));
                across.remove_vertex_in(namespace, &removal).await
            }
        }
    }

    /// Hears what the transaction came to: that it committed, or why the
    /// graph refused it.
    pub(super) fn hear(&mut self, edges: &[Ends], changed: Result<(), Refusal>) -> Heard {
        match (self.next, changed) {
            (Next::Remove, Ok(())) => Heard::Done(Answer::Applied(Applied::Removed)),
            (Next::Thin, Ok(())) => {
                // Fewer than asked for were all it had.
                if usize::try_from(THINNED).is_ok_and(|asked| edges.len() < asked) {
                    self.next = Next::Remove;
                }
                Heard::Further
            }
            (Next::Remove, Err(Refusal::Crowded(_))) => {
                self.next = Next::Thin;
                Heard::Stale
            }
            (Next::Remove, Err(Refusal::Scattered(_))) | (Next::Thin, Err(Refusal::Absent)) => {
                Heard::Stale
            }
            (Next::Thin | Next::Remove, Err(refusal)) => Heard::Done(Answer::Refused(refusal)),
        }
    }
}
