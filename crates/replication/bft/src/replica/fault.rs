//! What a replica cannot go on after: its keys could not be read.

use std::io;
use std::sync::Arc;

use oleaph_storage::PagedError;

/// The shard's keys could not be read or kept: the disk failed.
///
/// No other member's did, so what they make of a command says nothing of
/// what this one would: the replica stops, where a refusal, which every
/// member comes to alike, is an outcome.
#[derive(Debug, Clone, thiserror::Error)]
#[error("the shard's keys could not be read or kept: {0}")]
pub struct Fault(#[source] Arc<PagedError>);

impl PartialEq for Fault {
    /// Whether both tell of the same failure.
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Fault {}

impl From<PagedError> for Fault {
    fn from(error: PagedError) -> Self {
        Self(Arc::new(error))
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
