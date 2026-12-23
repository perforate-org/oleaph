//! Removing what an archive keeps of before the moments it is to give back.

use std::collections::BTreeSet;
use std::time::{Duration, SystemTime};

use oleaph_shard::ShardId;
use oleaph_storage::Deadline;

use crate::backup::archive::audit::checks;
use crate::backup::archive::format::Manifest;
use crate::backup::archive::{Archive, CHUNK, LOG, Result, apart_from, bases, hex, moment, number};

/// How long a chunk no base names is kept: the base a node is sending names
/// it once it is whole. What that base shares with the one before it, which
/// a trim keeps, the node does not put again.
const GRACE: Duration = Duration::from_secs(24 * 60 * 60);

/// Removes old files of an archive.
#[derive(Debug, Clone)]
pub struct Trim(Archive);

/// How many files a trim removed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Trimmed {
    /// Bases.
    pub bases: usize,
    /// Files of entries.
    pub pages: usize,
    /// Chunks of bases.
    pub chunks: usize,
}

impl Trim {
    /// Trims `archive`.
    #[must_use]
    pub const fn of(archive: Archive) -> Self {
        Self(archive)
    }

    /// Removes what no moment from `kept` on needs, at `now`: the bases
    /// before the last one of each shard that is not after `kept`, then
    /// the entries before the first base left, then the chunks no base
    /// left names. In that order, what is left gives back what it says
    /// when this stops midway.
    ///
    /// # Errors
    ///
    /// When the archive cannot be read or changed, or a base left is
    /// damaged.
    pub fn before(&self, kept: Deadline, now: SystemTime) -> Result<Trimmed> {
        let mut trimmed = Trimmed::default();
        let mut first: Option<Deadline> = None;
        let mut named = BTreeSet::new();
        for shard in self.0.vault.names("base")? {
            let Some(shard) = number(&shard).map(ShardId::new) else {
                continue;
            };
            let folder = bases(shard);
            let mut left = self.0.vault.names(&folder)?;
            let serves = left
                .iter()
                .rposition(|name| moment(name).is_some_and(|clock| clock <= kept));
            let old = left.drain(..serves.unwrap_or(0));
            for name in old {
                self.0.vault.remove(&folder, &name)?;
                self.0.vault.remove(&checks(shard), &name)?;
                trimmed.bases = trimmed.bases.saturating_add(1);
            }
            // What led to the first base left is gone.
            if let Some(name) = left.first() {
                self.0.vault.remove(&checks(shard), name)?;
            }
            first = first
                .into_iter()
                .chain(left.first().and_then(|name| moment(name)))
                .min();
            for name in &left {
                let base = self.0.read(&folder, name, Manifest::decode)?;
                named.extend(base.chunks().iter().map(hex));
            }
        }
        // Without a base, the archive only begins.
        if let Some(first) = first {
            trimmed.pages = self.pages(first)?;
            trimmed.chunks = self.chunks(&named, now)?;
        }
        Ok(trimmed)
    }

    /// Removes the files of entries that a base whose clock was at `first`,
    /// or later, does not need: how many.
    fn pages(&self, first: Deadline) -> Result<usize> {
        let from = apart_from(first);
        let mut removed = 0_usize;
        for name in self.0.vault.names(LOG)? {
            if moment(&name).is_some_and(|sent| sent < from) {
                self.0.vault.remove(LOG, &name)?;
                removed = removed.saturating_add(1);
            }
        }
        Ok(removed)
    }

    /// Removes the chunks not in `named` that no node put
    /// lately: how many.
    fn chunks(&self, named: &BTreeSet<String>, now: SystemTime) -> Result<usize> {
        let mut removed = 0_usize;
        for (name, put) in self.0.vault.dated(CHUNK)? {
            let old = now.duration_since(put).is_ok_and(|age| age > GRACE);
            if old && !named.contains(&name) {
                self.0.vault.remove(CHUNK, &name)?;
                removed = removed.saturating_add(1);
            }
        }
        Ok(removed)
    }
}
