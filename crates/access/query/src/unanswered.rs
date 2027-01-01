//! Why a query has no answer.

mod state;

use oleaph_client::Error::{self, Contended};
use oleaph_client::Unmade;
use oleaph_gql::{
    About, Catalog, Fallout, Fault, Missing, Target, Undeclared, Unfit, Unindexed, Why,
};
use oleaph_graph::Refusal;
use oleaph_storage::Abort;

pub use self::state::{Letters, State};
use crate::catalogs;
use crate::grants::Ungranted;

/// Why a query could not be carried out, the client's errors among it.
pub type Broken = oleaph_gql::Broken<Error>;

/// Why a query has no answer.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unanswered {
    /// It cannot be asked.
    #[error(transparent)]
    Unfit(#[from] Unfit),
    /// The names of the space could not be read.
    #[error(transparent)]
    Catalog(#[from] catalogs::Error),
    /// What it was to declare stays as it is.
    #[error(transparent)]
    Unchanged(#[from] Box<Unchanged>),
    /// Who sees what could not be read, or did not change.
    #[error(transparent)]
    Ungranted(#[from] Ungranted),
    /// Whoever asks may not do it.
    #[error("permission denied: {0}")]
    Denied(#[from] Denial),
    /// It came to nothing as it ran.
    #[error(transparent)]
    Broken(#[from] Broken),
    /// It would leave something that does not keep to a table, or a table is
    /// declared that what is there does not keep to.
    #[error("{told}")]
    Breach {
        /// What does not keep to it.
        why: Why,
        /// It in words.
        told: String,
        /// What of the table it is about.
        about: Box<About>,
    },
    /// Another has a value that only one may.
    #[error("another has this value, and only one may")]
    Taken(Box<About>),
    /// A query before it in the same transaction had no answer.
    #[error("a query before it in the transaction failed: the transaction is to go back first")]
    Undone,
    /// A node to change is not there.
    #[error(transparent)]
    Missing(#[from] Missing),
    /// All that it changes is changed, once, and what it returned was lost
    /// on the way here.
    #[error("the changes are made, and the answer was lost")]
    Unheard,
    /// It was [stopped](crate::Stop), and changes nothing.
    #[error("the query was stopped")]
    Stopped,
}

/// Why what a statement was to declare stays as it is.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{why}")]
pub struct Unchanged {
    why: Undeclared,
    target: Target,
    fallout: Fallout,
}

impl Unchanged {
    /// That it does for `why`, where the names in the statement are of `target` and it
    /// would have had that `fallout`.
    pub(crate) const fn new(why: Undeclared, target: Target, fallout: Fallout) -> Self {
        Self {
            why,
            target,
            fallout,
        }
    }

    /// Why.
    #[must_use]
    pub const fn why(&self) -> &Undeclared {
        &self.why
    }

    /// What the names in the statement are of.
    #[must_use]
    pub const fn target(&self) -> &Target {
        &self.target
    }

    /// What would have gone with what was to go.
    #[must_use]
    pub const fn fallout(&self) -> &Fallout {
        &self.fallout
    }
}

/// What someone may not do who sees and does what they were granted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Denial {
    /// Change the graph: nothing of the kind was granted.
    #[error("you may read here, and change nothing")]
    Writing,
    /// Change tables, indexes or who sees and does what.
    #[error("tables, indexes and grants are not for you to change")]
    Declaring,
    /// Tell others of something, or hear what they tell.
    #[error("only whom the whole space is open to may listen and notify")]
    Telling,
    /// Change the graph where no committee can tell that it was granted.
    #[error("in a Byzantine fault tolerant space, change the graph through an app")]
    Unproved,
}

impl Unanswered {
    /// Whether it would remove a node with more edges than go at once.
    pub(crate) const fn is_crowded(&self) -> bool {
        matches!(
            self,
            Self::Broken(Broken::Unread(Error::Refused(Abort::Graph(
                Refusal::Crowded(_)
            ))))
        )
    }

    /// It in the names of `catalog`, where it knew numbers alone.
    pub(crate) fn told(self, catalog: &Catalog) -> Self {
        if let Self::Broken(Broken::Fault(Fault::Breach(breach))) = self {
            Self::Breach {
                why: breach.why(),
                told: breach.told(catalog),
                about: Box::new(breach.about(catalog)),
            }
        } else if let Self::Broken(Broken::Fault(Fault::Taken(Some(what)))) = self {
            Self::Taken(Box::new(About::doubled(&what, catalog).unwrap_or_default()))
        } else {
            self
        }
    }
}

impl From<Undeclared> for Unanswered {
    fn from(error: Undeclared) -> Self {
        Self::Catalog(error.into())
    }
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
            Unmade::Outdated | Unmade::Alike => Broken::Unread(Contended),
            Unmade::Taken(what) => Broken::Fault(Fault::Taken(Some(what))),
        })
    }
}
