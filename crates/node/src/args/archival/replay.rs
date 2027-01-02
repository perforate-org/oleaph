//! Which archive is to be played again, and how much to say of it.

use std::path::PathBuf;

use crate::args::UsageError;
use crate::args::archival::{Opening, Place};

/// What `oleaph replay` is to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replaying {
    from: Place,
    charters: Vec<PathBuf>,
    telling: Telling,
}

/// How much to say of what is played.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Telling {
    /// A line for each shard.
    Shards,
    /// One for each entry too: two releases that do the same say the same.
    Each,
}

impl Replaying {
    /// Reads the arguments after `replay`.
    pub(in crate::args) fn parse(
        mut args: impl Iterator<Item = String>,
    ) -> Result<Self, UsageError> {
        let from = args.next().ok_or(UsageError::Missing("replay"))?;
        let (mut opening, mut charters) = (Opening::default(), Vec::new());
        let mut telling = Telling::Shards;
        while let Some(option) = args.next() {
            let mut value = |of| args.next().ok_or(UsageError::Missing(of));
            match option.as_str() {
                "--charter" => charters.push(value("--charter")?.into()),
                "--each" => telling = Telling::Each,
                _ => opening.note(&option, value)?,
            }
        }
        Ok(Self {
            from: Place::of("replay", from, &opening)?,
            charters,
            telling,
        })
    }

    /// The archive.
    #[must_use]
    pub const fn from(&self) -> &Place {
        &self.from
    }

    /// The charters of its BFT shards.
    #[must_use]
    pub fn charters(&self) -> &[PathBuf] {
        &self.charters
    }

    /// How much to say.
    #[must_use]
    pub const fn telling(&self) -> Telling {
        self.telling
    }
}
