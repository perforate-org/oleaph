//! How often a query is tried until its changes are made.

use oleaph_gql::{Carrying, Doubled, Unkept};
use oleaph_storage::{Abort, Settling, Unsettled};

use crate::shards::pauses::{Pauses, pauses};
use crate::shards::{Error, Shards, meets};

/// Why changes were not made.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[expect(clippy::exhaustive_enums, reason = "it may be made yet, or not")]
pub enum Unmade {
    /// Other work came first. The query may run again, at a new moment.
    #[error(transparent)]
    Outrun(Error),
    /// There are other indexes than the changes keep. The query may run
    /// again by the catalog as it is now.
    #[error("the indexes changed")]
    Outdated,
    /// There is an edge like one that the changes add, which says of itself
    /// only what it carries. The query may run again, for them to carry numbers.
    #[error("there is an edge like this one")]
    Alike,
    /// Another vertex has a value that only one may.
    #[error("another has this value, and only one may")]
    Taken(Doubled),
    /// Running it again would not help, or may make the changes twice.
    #[error(transparent)]
    Failed(Error),
}

impl From<Unkept> for Unmade {
    fn from(unkept: Unkept) -> Self {
        match unkept {
            Unkept::Outdated => Self::Outdated,
            Unkept::Taken(what) => Self::Taken(what),
            other @ (Unkept::Malformed(_) | _) => Self::Failed(Error::Failed(other.to_string())),
        }
    }
}

/// Another moment may do where a shard forgot what it held at one.
impl From<Error> for Unmade {
    fn from(error: Error) -> Self {
        if matches!(error, Error::Unsettled(Unsettled::Forgotten)) {
            Self::Outrun(error)
        } else {
            Self::Failed(error)
        }
    }
}

/// How often one query was tried: whether, when and how it is again.
#[derive(Debug)]
pub struct Tries {
    pauses: Pauses,
    /// Where vertices go since a run was outrun.
    settling: Option<Settling>,
    carrying: Carrying,
}

impl Default for Tries {
    fn default() -> Self {
        Self {
            pauses: pauses(),
            settling: None,
            carrying: Carrying::Properties,
        }
    }
}

impl Tries {
    /// Where the vertices that the next one adds go.
    pub(super) fn settling(&self, shards: &impl Shards) -> Settling {
        self.settling.unwrap_or_else(|| meets::first(shards))
    }

    /// What the edges that the next one adds carry.
    pub(super) const fn carrying(&self) -> Carrying {
        self.carrying
    }

    /// Waits for as long as to run the query again, which was `unmade`.
    ///
    /// # Errors
    ///
    /// Why it was, when it is not to run again.
    pub async fn again(&mut self, shards: &impl Shards, unmade: Unmade) -> Result<(), Unmade> {
        let error = match unmade {
            Unmade::Outrun(error) => error,
            Unmade::Outdated => Error::Contended,
            Unmade::Alike => {
                self.carrying = Carrying::Number;
                return Ok(());
            }
            Unmade::Taken(_) | Unmade::Failed(_) => return Err(unmade),
        };
        if let Error::Misrouted(held) = &error {
            // The query may be the first to hear that its keys moved.
            let _shards = shards.refresh_of(held.space()).await;
        }
        let pause = self.pauses.next().ok_or(Unmade::Outrun(error))?;
        // Others may add to the same partitions all the time.
        let settling = meets::after(shards, self.settling(shards), &Abort::Redrawn);
        self.settling = Some(settling);
        shards.pause(pause).await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt as _;
    use oleaph_storage::Settling;

    use super::{Tries, Unmade};
    use crate::direct::tests::Scripted;

    #[test]
    fn a_query_that_was_outrun_has_its_vertices_go_elsewhere() {
        let shards = Scripted::default();
        let mut tries = Tries::default();
        assert_eq!(tries.settling(&shards), Settling::Beside);
        let again = tries.again(&shards, Unmade::Outdated).now_or_never();
        assert_eq!(again, Some(Ok(())));
        assert_eq!(tries.settling(&shards), Settling::Around);
    }
}
