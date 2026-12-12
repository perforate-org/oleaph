//! Why a replica ignored a message.

use oleaph_consensus::NodeId;

use crate::view::{Epoch, Rank, Time, View};

/// Why a replica ignored what it was sent.
///
/// Faulty replicas send anything, so a rejection is not an error: the
/// replica drops the message and goes on. It says why, so tests and operators can tell a bug from an attack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Rejection {
    /// Signed by a node that is not a member.
    #[error("{0} is not a member")]
    Stranger(NodeId),
    /// A signature under a key the member introduced from a view no
    /// block this replica holds introduces.
    #[error("{0} signed with a key from {1} that no block introduces")]
    Unintroduced(NodeId, View),
    /// A signature that is not its signer's.
    #[error("a signature claimed by {0} is not theirs")]
    Forged(NodeId),
    /// A certificate with fewer signatures than a quorum.
    #[error("{have} signatures where {need} are needed")]
    Short {
        /// Signatures in the certificate.
        have: usize,
        /// Signatures in a quorum.
        need: usize,
    },
    /// A genesis certificate for a block that is not the genesis block.
    #[error("a genesis certificate for another block")]
    NotGenesis,
    /// A proposal from a node that does not hold its rank in its view.
    #[error("{0} does not hold its rank in {1}")]
    NotLeader(NodeId, View),
    /// About a view this replica has left, or not reached.
    #[error("about {0}, while this replica is in {1}")]
    OtherView(View, View),
    /// A proposal that does not extend a notarization of the view right
    /// before it, or a finalization where a notarization belongs.
    #[error("a proposal in {0} that does not follow from the view before")]
    Unjustified(View),
    /// A proposal that extends a notarized block whose certificate does
    /// not show it unlocked: too few fast votes for it, or for the blocks
    /// below the top, of its view.
    #[error("a proposal on a block of {0} that is not unlocked")]
    Locked(View),
    /// A proposal in this view on a chain the replica lacks a block of,
    /// after the last it decided, whose turns rank the view: it fetches
    /// the block.
    #[error("a proposal in {0} on a chain this replica lacks a block of")]
    Unranked(View),
    /// A block of a rank this replica shared notarization for already in
    /// its view, or whose proposer proposed twice there.
    #[error("already voted for rank {1:?} in {0}")]
    Voted(View, Rank),
    /// A block of a rank below which this replica holds a block, of a
    /// proposer that did not propose twice.
    #[error("a block of rank {1:?} in {0}, below a block of a lower rank")]
    Outranked(View, Rank),
    /// A block of a rank whose turn has not come in this replica's view:
    /// it waits.
    #[error("a block of rank {1:?} in {0}, before its turn")]
    Untimely(View, Rank),
    /// A proposal of a block dated the first time, more than
    /// [`DRIFT`](crate::DRIFT) past this replica's clock, at the second:
    /// a share for it would let a faulty proposer run the shard's clock
    /// ahead and expire every ingress.
    #[error("a block dated {0}, while this replica's clock reads {1}")]
    Early(Time, Time),
    /// A block nobody asked for.
    #[error("a block nobody asked for")]
    Unwanted,
    /// A committee change that starts the first epoch, from the second,
    /// which is not the one before it.
    #[error("a change to {0} from {1}")]
    OtherEpoch(Epoch, Epoch),
    /// A proposal in an epoch the replica decided the end of: it votes no
    /// more until the next committee starts.
    #[error("{0} has ended")]
    Ended(Epoch),
    /// A succession whose checkpoint does not end the epoch where its
    /// change leads: the epoch it would start.
    #[error("a checkpoint that does not end the epoch before {0} where its change leads")]
    Unended(Epoch),
    /// An amendment to other terms than the shard's, whose serial is
    /// this: it amends nothing.
    #[error("an amendment out of turn: the terms are at serial {0}")]
    OutOfTurn(u64),
}
