//! Whom to ask again when answers are lost.

use std::collections::BTreeSet;

use oleaph_consensus::{NodeId, Peer};

/// The members whose answers to a call were lost: each is asked again
/// once, after the rest.
#[derive(Debug, Default)]
pub(super) struct Lost {
    /// Those to ask again, the last lost first.
    lost: Vec<(NodeId, Peer)>,
    /// Those asked again already.
    again: BTreeSet<NodeId>,
}

impl Lost {
    /// Notes that the answer of `id`, reached at `peer`, was lost.
    pub(super) fn lose(&mut self, id: NodeId, peer: Peer) {
        if !self.again.contains(&id) {
            self.lost.push((id, peer));
        }
    }

    /// The member to ask again, if any is left.
    pub(super) fn again(&mut self) -> Option<(NodeId, Peer)> {
        let (id, peer) = self.lost.pop()?;
        let _first = self.again.insert(id);
        Some((id, peer))
    }
}
