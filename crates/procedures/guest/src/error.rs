//! Why a procedure's operation, or the procedure, did not go on.

use oleaph_data::Malformed;

use crate::__bindings::oleaph::db::keys;

/// Why the database refused an operation: it wrote nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Refusal {
    /// The key, or a key of the range, lies under no prefix the call
    /// declares.
    #[error("the call declares no prefix of the key")]
    Undeclared,
    /// The call may not write: it runs as a query.
    #[error("the call may not write")]
    ReadOnly,
    /// The key does not hold an integer in decimal.
    #[error("the key holds no integer")]
    NotAnInteger,
    /// The sum would overflow a signed 64-bit integer.
    #[error("the sum would overflow")]
    Overflow,
    /// No app may have the name a message gives.
    #[error("no app may have that name")]
    Misnamed,
}

impl From<keys::Refusal> for Refusal {
    fn from(refusal: keys::Refusal) -> Self {
        match refusal {
            keys::Refusal::Undeclared => Self::Undeclared,
            keys::Refusal::ReadOnly => Self::ReadOnly,
            keys::Refusal::NotAnInteger => Self::NotAnInteger,
            keys::Refusal::Overflow => Self::Overflow,
        }
    }
}

/// Why an operation on a map did not happen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The database refused it.
    #[error("refused: {0}")]
    Refused(#[from] Refusal),
    /// What a key or value held is not what its map's types say.
    #[error("malformed: {0}")]
    Malformed(#[from] Malformed),
}

/// Why a procedure failed: the caller gets its bytes, and none of the
/// procedure's writes apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failed(Vec<u8>);

impl Failed {
    /// A failure that says `why`.
    #[must_use]
    pub fn with(why: impl Into<Vec<u8>>) -> Self {
        Self(why.into())
    }

    /// What it says.
    #[must_use]
    pub fn into_bytes(self) -> Vec<u8> {
        self.0
    }
}

impl From<Error> for Failed {
    fn from(error: Error) -> Self {
        Self(error.to_string().into_bytes())
    }
}

impl From<Refusal> for Failed {
    fn from(refusal: Refusal) -> Self {
        Error::from(refusal).into()
    }
}

impl From<Malformed> for Failed {
    fn from(malformed: Malformed) -> Self {
        Error::from(malformed).into()
    }
}
