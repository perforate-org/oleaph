//! Why a replica ignored a message.

use oleaph_consensus::NodeId;

use crate::view::Epoch;

/// Why a replica ignored what it was sent.
///
/// Faulty replicas send anything, so a rejection is not an error: the
/// replica drops the message and goes on. It says why, so tests and
/// operators can tell a bug from an attack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Rejection {
    /// Signed by a node that is not a member.
    #[error("{0} is not a member")]
    Stranger(NodeId),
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
