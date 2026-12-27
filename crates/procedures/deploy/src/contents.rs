//! What a version of an app has beside its body.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::name::FileName;

/// The files of a version that take the place of others in the next one, by
/// what all of them are called.
pub type Families = BTreeMap<String, BTreeSet<FileName>>;

/// The files of a version of an app, and which of them take the place of
/// others in the next one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Said")]
pub struct Contents {
    names: BTreeSet<FileName>,
    families: Families,
}

/// What one says of itself, which may not hold together.
#[derive(Deserialize)]
struct Said {
    names: BTreeSet<FileName>,
    families: Families,
}

/// A family names a file that the version does not have.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("it names {0}, which is not there")]
pub struct Stray(FileName);

impl Contents {
    /// The files `names`, those of `families` among them.
    ///
    /// # Errors
    ///
    /// When a family has a file that is not one of `names`.
    pub fn new(names: BTreeSet<FileName>, families: Families) -> Result<Self, Stray> {
        let mut of_families = families.values().flatten();
        if let Some(stray) = of_families.find(|name| !names.contains(name)) {
            return Err(Stray(stray.clone()));
        }
        Ok(Self { names, families })
    }

    /// The names of the files, in order.
    #[must_use]
    pub const fn names(&self) -> &BTreeSet<FileName> {
        &self.names
    }

    /// Which of them are versions of others.
    #[must_use]
    pub const fn families(&self) -> &Families {
        &self.families
    }
}

impl TryFrom<Said> for Contents {
    type Error = Stray;

    fn try_from(said: Said) -> Result<Self, Stray> {
        Self::new(said.names, said.families)
    }
}
