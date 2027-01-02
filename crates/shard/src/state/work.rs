//! What is left to do to a shard's graph once a command applied to its keys.

use oleaph_graph::{Change, Drafted, EdgeIntents};
use oleaph_storage::{Handing, Span, TxnId};

/// What a command changes in the shard's graph, once its keys applied.
pub(super) enum Work {
    /// Nothing.
    Nothing,
    /// What a command of the graph alone asks.
    Change(Change),
    /// What a part of a transaction across shards, decided now, holds.
    Edges(EdgeIntents),
    /// What the graph keeps for a transaction that is all on the shard, and
    /// what it changes then.
    Whole(Box<Drafted>, EdgeIntents),
    /// The span such a part gives away or takes, and the parts prepared
    /// here that add vertices: the decisions that come along may drop one.
    Hands(Handing, Vec<(TxnId, EdgeIntents)>),
    /// The pages of its partitions alone.
    Pages(Paging),
    /// What a call made of the graph as it ran.
    Drafted(Box<Drafted>),
}

impl Work {
    /// The work, with what the command made of the graph as it applied.
    pub(super) fn drafted(self, drafted: Drafted) -> Self {
        let drafted = Box::new(drafted);
        if let Self::Edges(edges) = self {
            Self::Whole(drafted, edges)
        } else {
            Self::Drafted(drafted)
        }
    }
}

/// What a command changes in the pages a graph is in, and nothing a read sees.
pub(super) enum Paging {
    /// Some of partitions on their way in are staged.
    Stage(Vec<u8>),
    /// The partitions that go with a span are in no graph with others.
    Apart(Span),
    /// A graph written afresh goes on.
    Write,
}
