//! Why a replica ignored a message, or did not do what it was asked: it
//! was refused, or the replica failed.

use std::io;
use std::sync::Arc;

use oleaph_codec::DecodeError;
use oleaph_consensus::NodeId;
use oleaph_levels::{Course, Heading, Level, Release};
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
    /// A committee change by which the level goes on otherwise than it can from
    /// this one.
    #[error("the shard is on {0}, from which the level cannot go on so")]
    OffCourse(Heading),
    /// A committee change to this level, which the member's release does not
    /// know.
    #[error("this release of Oleaph does not know {0}")]
    Unknown(Level),
}

/// A member could not go on: its disk failed, or the shard is on a level that
/// its release does not know.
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
    /// The shard is on a level that the member's release does not know.
    #[error("the shard is on {0}: {1}")]
    Ahead(Course, #[source] DecodeError),
    /// A height has a random value that whoever runs it did not bring.
    #[error("the height has a random value, which is not known")]
    Unopened,
}

impl Fault {
    /// That `release` does not know the level of `course`, which the shard is
    /// on, if so.
    pub(crate) fn ahead(release: Release, course: Course) -> Result<(), Self> {
        let follows = release.follow(course);
        follows.map_err(|why| Self::Ahead(course, why))
    }

    /// Whether `error` is that the shard is on a level which the member's
    /// release does not know.
    pub(crate) fn is_ahead(error: &io::Error) -> bool {
        let fault = error.get_ref().and_then(|error| error.downcast_ref());
        fault.is_some_and(|fault: &Self| matches!(fault, Self::Ahead(..)))
    }

    /// Goes on in spite of `error`, which kept a member from a state of the
    /// others'.
    ///
    /// # Errors
    ///
    /// `error`, if the member's release does not know the level of the state: it
    /// waits for one that does, rather than ask for the state again.
    pub(crate) fn passed_over(error: io::Error) -> io::Result<()> {
        if Self::is_ahead(&error) {
            return Err(error);
        }
        Ok(())
    }

    /// Whether the disk lost what it held.
    pub(crate) fn is_loss(&self) -> bool {
        match self {
            Self::Keys(error) => error.is_loss(),
            Self::Ahead(..) | Self::Unopened => false,
        }
    }
}

impl PartialEq for Fault {
    /// Whether both tell of the same failure.
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Keys(one), Self::Keys(another)) => Arc::ptr_eq(one, another),
            (Self::Ahead(one, _), Self::Ahead(another, _)) => one == another,
            (Self::Unopened, Self::Unopened) => true,
            (Self::Keys(_) | Self::Ahead(..) | Self::Unopened, _) => false,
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
    use std::io;

    use oleaph_levels::{Course, Level, Release};
    use oleaph_storage::PagedError;

    use super::Fault;

    #[test]
    fn a_fault_is_the_same_as_itself_alone() {
        let [one, other] = [(); 2].map(|()| Fault::from(PagedError::Unpaired));
        assert_eq!(one, one.clone());
        assert_ne!(one, other, "another failure of the same kind");
        let first = Release::of(Level::FIRST);
        let [third, fourth] = [3, 4].map(|level| {
            let course = Course::settled_on(Level::new(level).unwrap());
            Fault::ahead(first, course).unwrap_err()
        });
        assert_eq!(third, third.clone());
        assert_ne!(third, fourth, "another level");
        assert_ne!(third, one);
    }

    #[test]
    fn a_member_passes_over_any_failure_but_that_it_does_not_know_the_level() {
        let course = Course::settled_on(Level::FIRST.next());
        let ahead = Fault::ahead(Release::of(Level::FIRST), course).unwrap_err();
        let told = ahead.to_string();
        let kept = Fault::passed_over(ahead.into()).unwrap_err();
        assert_eq!(kept.to_string(), told);
        for other in [
            Fault::Unopened.into(),
            Fault::from(PagedError::Unpaired).into(),
            io::Error::other("the disk failed"),
        ] {
            assert!(Fault::passed_over(other).is_ok());
        }
    }
}
