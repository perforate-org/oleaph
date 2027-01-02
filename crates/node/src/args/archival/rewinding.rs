//! How a BFT shard is taken back to a moment.

use std::path::{Path, PathBuf};

use oleaph_shard::ShardId;

use crate::args::archival::moment::Moment;
use crate::args::archival::{Opening, Place};
use crate::args::{UsageError, read};

/// How a BFT shard is taken back to a moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rewinding {
    from: Vec<Place>,
    charter: PathBuf,
    shard: Option<ShardId>,
    at: Moment,
    to: PathBuf,
}

impl Rewinding {
    /// Reads the arguments after `rewind`.
    pub(in crate::args) fn parse(
        mut args: impl Iterator<Item = String>,
    ) -> Result<Self, UsageError> {
        let mut from = Vec::new();
        let mut opening = Opening::default();
        let (mut charter, mut shard, mut at, mut to) = (None, None, None, None);
        while let Some(option) = args.next() {
            let mut value = |of| args.next().ok_or(UsageError::Missing(of));
            match option.as_str() {
                "--archive-keys" | "--archive-seal" => opening.note(&option, value)?,
                "--charter" => charter = Some(value("--charter")?.into()),
                "--shard" => {
                    let id = |id: &str| id.parse().ok().map(ShardId::new);
                    shard = Some(read("--shard", &value("--shard")?, id)?);
                }
                "--at" => at = Some(read("--at", &value("--at")?, |text| text.parse().ok())?),
                "--to" => to = Some(value("--to")?.into()),
                _ if !option.starts_with("--") => from.push(option),
                _ => return Err(UsageError::Option(option)),
            }
        }
        if from.is_empty() {
            return Err(UsageError::Missing("archive"));
        }
        let place = |name| Place::of("archive", name, &opening);
        Ok(Self {
            from: from.into_iter().map(place).collect::<Result<_, _>>()?,
            charter: charter.ok_or(UsageError::Missing("--charter"))?,
            shard,
            at: at.ok_or(UsageError::Missing("--at"))?,
            to: to.ok_or(UsageError::Missing("--to"))?,
        })
    }

    /// The archives: one at least.
    #[must_use]
    pub fn from(&self) -> &[Place] {
        &self.from
    }

    /// The charter of the shard.
    #[must_use]
    pub fn charter(&self) -> &Path {
        &self.charter
    }

    /// The shard, if it is another than the charter's.
    #[must_use]
    pub const fn shard(&self) -> Option<ShardId> {
        self.shard
    }

    /// The moment.
    #[must_use]
    pub const fn at(&self) -> Moment {
        self.at
    }

    /// The directory the state goes to.
    #[must_use]
    pub fn to(&self) -> &Path {
        &self.to
    }
}
