//! Why a replica ignored a message, or did not do what it was asked: it
//! was refused, or the replica failed.

use std::io;
use std::sync::Arc;

use oleaph_consensus::NodeId;
use oleaph_storage::PagedError;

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
    /// A committee change that lets more seats keep a key of the committee
    /// before than may be faulty.
    #[error("{have} seats keep an old key where at most {most} may")]
    Carried {
        /// Seats that keep one.
        have: usize,
        /// Seats that may.
        most: usize,
    },
    /// A key said to be a member's next that it posted in no block, or
    /// that is in use.
    #[error("{0} posted no such next key")]
    Unposted(NodeId),
    /// A proposal in an epoch the replica decided the end of: it votes no
    /// more until the next committee starts.
    #[error("{0} has ended")]
    Ended(Epoch),
    /// A succession of epochs none of which is known, this the first.
    #[error("nothing is known of who decided {0} or any epoch after it")]
    Unended(Epoch),
    /// An amendment to other terms than the shard's, whose serial is
    /// this: it amends nothing.
    #[error("an amendment out of turn: the terms are at serial {0}")]
    OutOfTurn(u64),
}

/// The shard's keys could not be read or kept: the disk failed.
///
/// No other member's did, so what they make of a command says nothing of
/// what this one would: the replica stops, where a refusal, which every
/// member comes to alike, is an outcome.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum Fault {
    /// The shard's keys could not be read or kept.
    #[error("the shard's keys could not be read or kept: {0}")]
    Keys(#[source] Arc<PagedError>),
    /// A height has a random value that whoever runs it did not bring.
    #[error("the height has a random value, which is not known")]
    Unopened,
}

impl Fault {
    /// Whether the disk lost what it held.
    pub(crate) fn is_loss(&self) -> bool {
        match self {
            Self::Keys(error) => error.is_loss(),
            Self::Unopened => false,
        }
    }
}

impl PartialEq for Fault {
    /// Whether both tell of the same failure.
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Keys(one), Self::Keys(another)) => Arc::ptr_eq(one, another),
            (Self::Unopened, Self::Unopened) => true,
            (Self::Keys(_), Self::Unopened) | (Self::Unopened, Self::Keys(_)) => false,
        }
    }
}

impl Eq for Fault {}

impl From<PagedError> for Fault {
    fn from(error: PagedError) -> Self {
        Self::Keys(Arc::new(error))
    }
}

impl From<Fault> for io::Error {
    fn from(fault: Fault) -> Self {
        Self::other(fault)
    }
}

/// Why something was not done.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Undone<E> {
    /// It is refused, as every member refuses it.
    Refused(E),
    /// This member failed.
    Fault(Fault),
}

impl<E> Undone<E> {
    /// `result`, with this member's failure apart from the refusal.
    ///
    /// # Errors
    ///
    /// When this member failed.
    pub(crate) fn apart<T>(result: Result<T, Self>) -> Result<Result<T, E>, Fault> {
        match result {
            Ok(done) => Ok(Ok(done)),
            Err(Self::Refused(why)) => Ok(Err(why)),
            Err(Self::Fault(fault)) => Err(fault),
        }
    }
}

/// A refusal.
impl<E> From<E> for Undone<E> {
    fn from(why: E) -> Self {
        Self::Refused(why)
    }
}

/// A failure of this member: for a refusal, which [`From`] takes, reading
/// says so.
pub(crate) trait Faulty<T> {
    /// The result, whose error is a [`Fault`] whatever else is refused.
    fn faulty<E>(self) -> Result<T, Undone<E>>;
}

impl<T> Faulty<T> for Result<T, PagedError> {
    fn faulty<E>(self) -> Result<T, Undone<E>> {
        self.map_err(|error| Undone::Fault(error.into()))
    }
}

#[cfg(test)]
mod tests {
    use oleaph_storage::PagedError;

    use super::Fault;

    #[test]
    fn a_fault_is_the_same_as_itself_alone() {
        let [one, other] = [(); 2].map(|()| Fault::from(PagedError::Unpaired));
        assert_eq!(one, one.clone());
        assert_ne!(one, other, "another failure of the same kind");
    }
}
