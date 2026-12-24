//! Why a query has no answer.

use oleaph_client::Error::{self, Contended};
use oleaph_client::Unmade;
use oleaph_gql::{Fault, Unfit, Unindexed};

use crate::catalogs;

/// Why a query could not be carried out, the client's errors among it.
pub type Broken = oleaph_gql::Broken<Error>;

/// Why a query has no answer.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unanswered {
    /// It cannot be asked.
    #[error(transparent)]
    Unfit(#[from] Unfit),
    /// The names of the namespace could not be read.
    #[error(transparent)]
    Catalog(#[from] catalogs::Error),
    /// It came to nothing as it ran.
    #[error(transparent)]
    Broken(#[from] Broken),
    /// All that it changes is changed, once, and what it returned was lost
    /// on the way here.
    #[error("the changes are made, and the answer was lost")]
    Unheard,
}

impl From<Unindexed> for Unanswered {
    fn from(error: Unindexed) -> Self {
        Self::Catalog(error.into())
    }
}

/// Why it has none when what it changes is `unmade` for good.
impl From<Unmade> for Unanswered {
    fn from(unmade: Unmade) -> Self {
        Self::Broken(match unmade {
            Unmade::Outrun(error) | Unmade::Failed(error) => Broken::Unread(error),
            Unmade::Outdated => Broken::Unread(Contended),
            Unmade::Taken => Broken::Fault(Fault::Taken),
        })
    }
}
