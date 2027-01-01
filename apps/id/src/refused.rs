//! Why the app does not do what it is asked.

use oleaph_procedure::{Error, NotGiven};

/// Why a request was refused: it changed nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Refused {
    /// The body, or a part of the path, is not what belongs there.
    #[error("malformed")]
    Malformed,
    /// Nobody signed the request.
    #[error("unsigned")]
    Unsigned,
    /// Who signed it is no way into an account.
    #[error("stranger")]
    Stranger,
    /// This way in may not do that: another one of the account may.
    #[error("weak")]
    Weak,
    /// There is no such thing.
    #[error("missing")]
    Missing,
    /// It goes against what is there.
    #[error("conflict")]
    Conflict,
    /// The account has as many of these as one may.
    #[error("full")]
    Full,
    /// The database failed, and keeps none of what the request wrote.
    #[error("broken")]
    Broken,
}

impl Refused {
    /// The HTTP status that says so.
    pub(crate) const fn status(self) -> u16 {
        match self {
            Self::Malformed => 400,
            Self::Unsigned => 401,
            Self::Stranger | Self::Weak => 403,
            Self::Missing => 404,
            Self::Conflict | Self::Full => 409,
            Self::Broken => 500,
        }
    }
}

impl From<Error> for Refused {
    fn from(_: Error) -> Self {
        Self::Broken
    }
}

impl From<NotGiven> for Refused {
    fn from(_: NotGiven) -> Self {
        Self::Broken
    }
}
