//! The states a replica held at its checkpoints, one file each, so that it
//! can forget the blocks that made them.
//!
//! File `<height as 20 digits>.state` holds the record of the leaders'
//! last turns, then the state as [`ShardState::encode`] writes it, then
//! the receipts of its recent ingress, then the shard's terms, and
//! nothing else:
//! the root of a certified checkpoint names its bytes, so loading checks
//! them against the certificate. A state is written to a temporary file, synced,
//! renamed into place and the directory synced, and leftover temporary
//! files are removed on open.

use std::fs;
use std::io::{self, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::PathBuf;

use oleaph_codec::{DecodeError, Reader};
use oleaph_shard::ShardState;
use oleaph_wal::sync_dir;

use super::receipts::Receipts;
use super::terms::Terms;
use crate::checkpoint::{Checkpoint, CheckpointCertificate, Height, Manifest, span};
use crate::core::Schedule;
use crate::view::View;
use crate::vote::BlockId;

const SUFFIX: &str = ".state";
const TEMP_PREFIX: &str = ".state-";

/// What a replica keeps of its state at a checkpoint: the shard's state,
/// the receipts of its recent ingress, its terms and the turns of its
/// leaders on record.
pub(crate) type Parts<'kept> = (
    &'kept ShardState,
    &'kept Receipts,
    &'kept Terms,
    &'kept Schedule,
);

/// [`Parts`], owned, as [`decode`] reads them back.
pub(crate) type Kept = (ShardState, Receipts, Terms, Schedule);

/// A replica's state at one of its checkpoints, encoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Snapshot {
    checkpoint: Checkpoint,
    encoded: Vec<u8>,
}

impl Snapshot {
    /// The state `state`, with the `receipts` of its recent ingress, the
    /// `terms` it decides on and the `schedule` of its leaders, which
    /// block `block`, of its view, left at `height`.
    ///
    /// # Errors
    ///
    /// When the state does not encode, as [`Manifest::of`].
    pub(crate) fn take(
        height: Height,
        (block, view): (BlockId, View),
        (state, receipts, terms, schedule): Parts<'_>,
    ) -> io::Result<Self> {
        let mut encoded = Vec::new();
        schedule.encode(&mut encoded)?;
        state.encode(&mut encoded)?;
        receipts.encode(&mut encoded)?;
        terms.encode(&mut encoded)?;
        let root = Manifest::over(&encoded).root();
        Ok(Self {
            checkpoint: Checkpoint::new(height, block, view, root),
            encoded,
        })
    }

    /// The checkpoint that names it.
    pub(crate) const fn checkpoint(&self) -> &Checkpoint {
        &self.checkpoint
    }
}

/// What `encoded` holds, all of it, as [`Snapshot::take`] encodes it.
///
/// # Errors
///
/// When it holds none.
pub(crate) fn decode(encoded: &[u8]) -> Result<Kept, DecodeError> {
    let mut reader = Reader::new(encoded);
    let schedule = Schedule::decode(&mut reader)?;
    let state = ShardState::decode(&mut reader)?;
    let receipts = Receipts::decode(&mut reader)?;
    let terms = Terms::decode(&mut reader)?;
    reader.finish()?;
    Ok((state, receipts, terms, schedule))
}

/// The schedule that `encoded` holds, as [`Snapshot::take`] encodes it:
/// it comes first, so the state need not decode.
///
/// # Errors
///
/// When it holds none.
pub(crate) fn schedule(encoded: &[u8]) -> Result<Schedule, DecodeError> {
    Schedule::decode(&mut Reader::new(encoded))
}

/// The directory of a replica's states.
#[derive(Debug)]
pub(crate) struct States {
    dir: PathBuf,
}

impl States {
    /// Opens `dir`, creating it when needed and removing temporary files
    /// that a crash left behind.
    pub(crate) fn open(dir: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&dir)?;
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let temporary = entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(TEMP_PREFIX));
            if temporary {
                fs::remove_file(entry.path())?;
            }
        }
        Ok(Self { dir })
    }

    /// Writes `snapshot` durably, and returns the checkpoint that names
    /// it.
    pub(crate) fn keep(&self, snapshot: &Snapshot) -> io::Result<Checkpoint> {
        let mut file = tempfile::Builder::new()
            .prefix(TEMP_PREFIX)
            .tempfile_in(&self.dir)?;
        file.as_file_mut().write_all(&snapshot.encoded)?;
        file.as_file().sync_all()?;
        let path = self.path(snapshot.checkpoint.height());
        drop(file.persist(&path).map_err(|error| error.error)?);
        sync_dir(&self.dir)?;
        Ok(snapshot.checkpoint)
    }

    /// The bytes of the state `certificate` certifies.
    ///
    /// # Errors
    ///
    /// When it was not kept, or the file holds another state.
    pub(crate) fn load(&self, certificate: &CheckpointCertificate) -> io::Result<Vec<u8>> {
        let path = self.path(certificate.height());
        let encoded = fs::read(&path)?;
        if Manifest::over(&encoded).root() != certificate.root() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{}: not the state the committee certified", path.display()),
            ));
        }
        Ok(encoded)
    }

    /// The manifest of the state kept at `height`.
    ///
    /// # Errors
    ///
    /// When none was kept.
    pub(crate) fn manifest(&self, height: Height) -> io::Result<Manifest> {
        Ok(Manifest::over(&fs::read(self.path(height))?))
    }

    /// Chunk `index` of the state kept at `height`, if it has one of that
    /// index.
    ///
    /// # Errors
    ///
    /// When none was kept.
    pub(crate) fn chunk(&self, height: Height, index: u32) -> io::Result<Option<Vec<u8>>> {
        let mut file = fs::File::open(self.path(height))?;
        let Some(span) = span(file.metadata()?.len(), index) else {
            return Ok(None);
        };
        let _at = file.seek(SeekFrom::Start(span.start))?;
        let length =
            usize::try_from(span.end.saturating_sub(span.start)).map_err(io::Error::other)?;
        let mut bytes = vec![0; length];
        file.read_exact(&mut bytes)?;
        Ok(Some(bytes))
    }

    /// Deletes the states below `height`.
    pub(crate) fn forget_below(&self, height: Height) -> io::Result<()> {
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let below = entry
                .file_name()
                .to_str()
                .and_then(parse)
                .is_some_and(|kept| kept < height);
            if below {
                fs::remove_file(entry.path())?;
            }
        }
        sync_dir(&self.dir)
    }

    fn path(&self, height: Height) -> PathBuf {
        self.dir.join(format!("{:020}{SUFFIX}", height.get()))
    }
}

/// The height a state file is named after.
fn parse(name: &str) -> Option<Height> {
    let digits = name.strip_suffix(SUFFIX)?;
    if digits.len() != 20 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().map(Height::new)
}

#[cfg(test)]
mod tests {
    use oleaph_shard::ShardState;
    use oleaph_storage::{Command, Version, WriteBatch};

    use super::super::receipts::Receipts;
    use super::{Height, Snapshot, States, parse};
    use crate::core::Schedule;
    use crate::replica::terms::Terms;
    use crate::view::View;
    use crate::vote::BlockId;

    #[test]
    fn a_kept_state_is_served_by_its_manifest_and_chunks() {
        let dir = tempfile::tempdir().unwrap();
        let states = States::open(dir.path().join("states")).unwrap();
        let mut state = ShardState::default();
        let _applied = state.apply(
            Version::new(1),
            Command::Kv(WriteBatch::new().put("k", "v")),
        );
        let height = Height::new(3);
        let snapshot = Snapshot::take(
            height,
            (BlockId::new([1; 32]), View::new(2)),
            (
                &state,
                &Receipts::default(),
                &Terms::first(),
                &Schedule::default(),
            ),
        )
        .unwrap();
        let checkpoint = states.keep(&snapshot).unwrap();
        let manifest = states.manifest(height).unwrap();
        assert_eq!(manifest.root(), checkpoint.root(), "its manifest");
        let mut encoded = Vec::new();
        Schedule::default().encode(&mut encoded).unwrap();
        state.encode(&mut encoded).unwrap();
        Receipts::default().encode(&mut encoded).unwrap();
        Terms::first().encode(&mut encoded).unwrap();
        assert_eq!(
            states.chunk(height, 0).unwrap(),
            Some(encoded),
            "its one chunk"
        );
        assert_eq!(states.chunk(height, 1).unwrap(), None, "no more");
        assert!(states.manifest(Height::new(4)).is_err(), "not kept");
    }

    #[test]
    fn only_state_files_name_a_height() {
        assert_eq!(
            parse("00000000000000000042.state"),
            Some(Height::new(42)),
            "a state"
        );
        let others = [
            "42.state",
            "000000000000000000042.state",
            "0000000000000000004x.state",
            "00000000000000000042.snap",
            ".state-tmp",
        ];
        for name in others {
            assert_eq!(parse(name), None, "{name}");
        }
    }
}
