//! What a node notes of the shards that it deleted.
//!
//! A directory of spaces removes a shard that it had founded, once that holds
//! none, and each node that held it deletes its own ([`Lineage::remove`]). It
//! notes that before anything else, as `<shard>.removed` beside the journals,
//! and keeps the note for good: one that stops midway deletes the rest as it
//! starts again, and the block that handed the shard on, which the node may
//! replay later, starts it no more.
//!
//! The note also says when that was, and which domain the shard's first epoch
//! had: what an archive has of the shard goes once no moment from before that
//! is kept any more.
//!
//! [`Lineage::remove`]: super::Lineage::remove

use std::fs;
use std::io::{self, ErrorKind, Write as _};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use oleaph_bft::Domain;
use oleaph_codec::Reader;
use oleaph_shard::ShardId;
use oleaph_wal::disk;

use super::{invalid, path};

/// The extension of a note.
const REMOVED: &str = "removed";

/// What the name of a note not whole yet starts with.
const PARTIAL: &str = ".removed-";

/// A shard that a node deleted, or is about to: `<shard>.removed`, as
/// `milliseconds since 1970 u64 | domain`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Removed {
    shard: ShardId,
    at: SystemTime,
    founded: Domain,
}

impl Removed {
    /// `shard`, whose first epoch was of `founded`, as deleted `at` that time.
    pub(crate) const fn new(shard: ShardId, founded: Domain, at: SystemTime) -> Self {
        Self { shard, at, founded }
    }

    /// The shard.
    #[must_use]
    pub const fn shard(&self) -> ShardId {
        self.shard
    }

    /// When the node deleted it.
    #[must_use]
    pub const fn at(&self) -> SystemTime {
        self.at
    }

    /// The domain of its first epoch.
    #[must_use]
    pub const fn founded(&self) -> Domain {
        self.founded
    }

    /// Notes it in `dir`, where it stays.
    pub(crate) fn note(&self, dir: &Path) -> io::Result<()> {
        let since = self.at.duration_since(UNIX_EPOCH).unwrap_or_default();
        let millis = u64::try_from(since.as_millis()).unwrap_or(u64::MAX);
        disk::replace(dir, &path(dir, self.shard, REMOVED), PARTIAL, |file| {
            file.write_all(&millis.to_le_bytes())?;
            file.write_all(self.founded.as_bytes())
        })
    }

    /// Whether a node that keeps its replicas in `dir` noted that it deleted
    /// `shard`.
    pub(super) fn is_noted(dir: &Path, shard: ShardId) -> io::Result<bool> {
        path(dir, shard, REMOVED).try_exists()
    }

    /// Every shard that the node deleted which keeps its replicas in `dir`.
    ///
    /// # Errors
    ///
    /// When a note does not read.
    pub fn all(dir: &Path) -> io::Result<Vec<Self>> {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut all = Vec::new();
        for entry in entries {
            let file = entry?.path();
            let named = file.file_stem().and_then(|stem| stem.to_str());
            let shard = named.and_then(|stem| stem.parse().ok()).map(ShardId::new);
            if file
                .extension()
                .is_some_and(|extension| extension == REMOVED)
                && let Some(shard) = shard
            {
                all.push(Self::read(shard, &fs::read(&file)?)?);
            }
        }
        Ok(all)
    }

    fn read(shard: ShardId, bytes: &[u8]) -> io::Result<Self> {
        let mut reader = Reader::new(bytes);
        let millis = reader.read::<u64>().map_err(invalid)?;
        let founded = reader.rest().try_into().map_err(invalid)?;
        let at = UNIX_EPOCH.checked_add(Duration::from_millis(millis));
        let at = at.ok_or_else(|| invalid("a time no clock tells"))?;
        Ok(Self::new(shard, Domain::new(founded), at))
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{Duration, UNIX_EPOCH};

    use oleaph_bft::Domain;
    use oleaph_shard::ShardId;

    use super::Removed;

    #[test]
    fn a_note_says_which_shard_was_deleted_and_when() {
        let dir = tempfile::tempdir().unwrap();
        let bft = dir.path().join("bft");
        assert_eq!(Removed::all(&bft).unwrap(), [], "no place yet");
        fs::create_dir_all(bft.join("93")).unwrap();
        fs::write(bft.join("93.birth"), b"no note").unwrap();
        fs::write(bft.join("ann.removed"), b"no shard").unwrap();
        let at = UNIX_EPOCH + Duration::from_millis(1_700_000_000_123);
        let note = Removed::new(ShardId::new(93), Domain::new([7; 32]), at);
        note.note(&bft).unwrap();
        assert_eq!(Removed::all(&bft).unwrap(), [note]);
        assert_eq!(
            (note.shard(), note.at(), note.founded()),
            (ShardId::new(93), at, Domain::new([7; 32]))
        );
        fs::write(bft.join("94.removed"), [0; 41]).unwrap();
        assert!(Removed::all(&bft).is_err(), "more than a note");
        fs::write(bft.join("94.removed"), [0; 7]).unwrap();
        assert!(Removed::all(&bft).is_err(), "less");
        assert!(Removed::all(&bft.join("93.birth")).is_err(), "no directory");
    }
}
