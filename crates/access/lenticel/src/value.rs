//! What the keys of a daemon hold.

use lenticel_core::PlotError;
use oleaph_client::Error;
use oleaph_storage::{Ends, Lives, Op, When};
use serde::Serialize;
use serde::de::DeserializeOwned;

/// A key does not hold what it should, or cannot hold what it is to.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("what the daemon keeps cannot be read or written: {0}")]
pub(crate) struct Damaged(String);

impl Damaged {
    /// That `what` is wrong with it.
    pub(crate) fn new(what: &str) -> Self {
        Self(what.to_owned())
    }
}

impl From<postcard::Error> for Damaged {
    fn from(error: postcard::Error) -> Self {
        Self(error.to_string())
    }
}

impl From<Damaged> for PlotError {
    fn from(damaged: Damaged) -> Self {
        Self::Backend(damaged.to_string())
    }
}

impl From<Damaged> for Error {
    fn from(damaged: Damaged) -> Self {
        Self::Failed(damaged.to_string())
    }
}

/// Sets `key` to `value` for good.
pub(crate) const fn put(key: Vec<u8>, value: Vec<u8>) -> Op {
    Op::Put {
        key,
        value,
        when: When::Always,
        lives: Lives::Ending(Ends::Never),
    }
}

/// What a key holds for `value`.
///
/// # Errors
///
/// When `value` cannot be written down.
pub(crate) fn encoded(value: &impl Serialize) -> Result<Vec<u8>, Damaged> {
    Ok(postcard::to_stdvec(value)?)
}

/// What [`encoded`] made `bytes` of.
///
/// # Errors
///
/// When it did not.
pub(crate) fn decoded<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, Damaged> {
    Ok(postcard::from_bytes(bytes)?)
}

/// The number that `digits` spell, for a key that a script adds to or that
/// others read.
///
/// # Errors
///
/// When they spell none.
pub(crate) fn number(digits: &[u8]) -> Result<u64, Damaged> {
    std::str::from_utf8(digits)
        .ok()
        .and_then(|digits| digits.parse().ok())
        .ok_or_else(|| Damaged::new("a number that is none"))
}
