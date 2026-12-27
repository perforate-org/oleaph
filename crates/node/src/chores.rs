//! What a node does on its own, now and then, besides what its console
//! asks: each chore runs on its own interval, and one that fails runs
//! again on the next.

pub mod archive;
pub mod balance;
pub mod committees;
pub mod index;
pub mod install;
pub mod outcall;
pub mod reap;
pub mod report;
pub mod split;
pub mod sweep;

use std::fmt;
use std::str::FromStr;

/// One of the chores a node does on its own, each on its own interval.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Chore {
    /// Tells the meta shard that the node is alive, and what it leads.
    Beat,
    /// Keeps the namespaces as the meta shard records them: how they
    /// sync and protect their logs, their apps, and where their keys are.
    Keep,
    /// Deletes the values whose time is up.
    Reap,
    /// Forgets the versions no reader needs any more.
    Sweep,
    /// Splits the shards that grew too large or busy, moves leads, and
    /// seats the keepers of chunks.
    Check,
    /// Has each BFT shard follow its registry.
    Follow,
    /// Has each BFT committee endorse what it should.
    Endorse,
    /// Brings the shards many namespaces share what their directory asks of
    /// them, and it what they did.
    Errand,
    /// Indexes what changed in the namespaces that are searchable.
    Index,
    /// Records the namespaces of the node's charters in the meta shard.
    Record,
    /// Sends the requests the apps of the shards the node leads asked for,
    /// and wakes the BFT shards whose apps asked for something due.
    Send,
    /// Sends what the shards the node leads applied to the archive.
    Archive,
}

impl Chore {
    /// Every chore, as the console names them.
    const NAMED: [(&str, Self); 12] = [
        ("beat", Self::Beat),
        ("keep", Self::Keep),
        ("reap", Self::Reap),
        ("sweep", Self::Sweep),
        ("check", Self::Check),
        ("follow", Self::Follow),
        ("endorse", Self::Endorse),
        ("errand", Self::Errand),
        ("index", Self::Index),
        ("record", Self::Record),
        ("send", Self::Send),
        ("archive", Self::Archive),
    ];
}

impl fmt::Display for Chore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = Self::NAMED
            .iter()
            .find_map(|(name, chore)| (chore == self).then_some(*name))
            .unwrap_or("chore");
        f.write_str(name)
    }
}

/// A word that names no chore.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("no such chore")]
#[non_exhaustive]
pub struct NoChore;

impl FromStr for Chore {
    type Err = NoChore;

    fn from_str(word: &str) -> Result<Self, NoChore> {
        Self::NAMED
            .iter()
            .find_map(|(name, chore)| (*name == word).then_some(*chore))
            .ok_or(NoChore)
    }
}
