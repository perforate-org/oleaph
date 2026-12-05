//! The states a replica held at its checkpoints, one file each, so that it
//! can forget the blocks that made them.
//!
//! File `<height as 20 digits>.state` holds the state in chunks, framed as
//! [`Framed`] frames them, and nothing else. The first chunk holds the
//! record of the leaders' last turns, then the receipts of its recent
//! ingress, then the open imports, then the shard's terms; a chunk of each
//! parcel the imports staged follows, in the order they list them, and
//! the other chunks hold the shard's state as [`ShardState::chunks`]
//! cuts it. The root of a certified
//! checkpoint names the chunks, so loading checks them against the
//! certificate. A state is written to a temporary file, synced,
//! renamed into place and the directory synced, and leftover temporary
//! files are removed on open.

use std::fs;
use std::io::{self, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};

use oleaph_codec::{DecodeError, Reader};
use oleaph_shard::ShardState;
use oleaph_wal::{disk, sync_dir};

use super::imports::Imports;
use super::receipts::Receipts;
use super::terms::Terms;
use crate::checkpoint::{Checkpoint, CheckpointCertificate, Framed, Height, Manifest};
use crate::core::Annals;
use crate::view::View;
use crate::vote::BlockId;

const SUFFIX: &str = ".state";
const TEMP_PREFIX: &str = ".state-";

/// What a replica keeps of its state at a checkpoint: the shard's state,
/// the receipts of its recent ingress, its open imports, its terms and the
/// turns of its leaders on record.
pub(crate) type Parts<'kept> = (
    &'kept ShardState,
    &'kept Receipts,
    &'kept Imports,
    &'kept Terms,
    &'kept Annals,
);

/// [`Parts`], owned, as [`decode`] reads them back.
pub(crate) type Kept = (ShardState, Receipts, Imports, Terms, Annals);

/// A replica's state at one of its checkpoints, encoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Snapshot {
    checkpoint: Checkpoint,
    encoded: Vec<u8>,
}

impl Snapshot {
    /// The state of `parts`, which block `block`, of its view, left at
    /// `height`.
    ///
    /// # Errors
    ///
    /// When the state does not encode, as [`Manifest::of`].
    pub(crate) fn take(
        height: Height,
        last: (BlockId, View),
        parts: Parts<'_>,
    ) -> io::Result<Self> {
        Chunked::take(height, last, parts)?.named()
    }

    /// The checkpoint that names it.
    pub(crate) const fn checkpoint(&self) -> &Checkpoint {
        &self.checkpoint
    }
}

/// A replica's state at one of its checkpoints, cut into chunks, not yet
/// named by its root nor framed: what the replica hands over to be kept
/// behind its decisions, since cutting is the one part that needs the
/// state.
#[derive(Debug)]
pub(crate) struct Chunked {
    height: Height,
    last: (BlockId, View),
    chunks: Vec<Vec<u8>>,
}

impl Chunked {
    /// The state of `parts`, which block `block`, of its view, left at
    /// `height`, cut.
    ///
    /// # Errors
    ///
    /// When the state does not encode, as [`Manifest::of`].
    pub(crate) fn take(
        height: Height,
        last: (BlockId, View),
        parts: Parts<'_>,
    ) -> io::Result<Self> {
        Ok(Self {
            height,
            last,
            chunks: chunks(parts)?,
        })
    }

    /// Named by the root over its chunks, and framed.
    ///
    /// # Errors
    ///
    /// When it holds more chunks than a frame counts.
    pub(crate) fn named(self) -> io::Result<Snapshot> {
        let (block, view) = self.last;
        let root = Manifest::over(self.chunks.iter().map(Vec::as_slice)).root();
        Ok(Snapshot {
            checkpoint: Checkpoint::new(self.height, block, view, root),
            encoded: Framed::frame(&self.chunks)?,
        })
    }
}

/// The chunks of `parts`: the replica's own, the staged parcels, then the
/// shard's state's.
fn chunks((state, receipts, imports, terms, annals): Parts<'_>) -> io::Result<Vec<Vec<u8>>> {
    let mut own = Vec::new();
    annals.encode(&mut own)?;
    receipts.encode(&mut own)?;
    let parcels = imports.encode(&mut own)?;
    terms.encode(&mut own)?;
    let mut chunks = vec![own];
    chunks.extend(parcels);
    chunks.extend(state.chunks()?);
    Ok(chunks)
}

/// `parts` framed, as [`Snapshot::take`] encodes them.
///
/// # Errors
///
/// When a part does not encode.
#[cfg(test)]
pub(crate) fn encode(parts: Parts<'_>) -> io::Result<Vec<u8>> {
    Framed::frame(&chunks(parts)?)
}

/// What `encoded` holds, all of it, as [`Snapshot::take`] encodes it.
///
/// # Errors
///
/// When it holds none.
pub(crate) fn decode(encoded: &[u8]) -> Result<Kept, DecodeError> {
    let mut chunks = Framed::read(encoded)?.chunks();
    let mut own = Reader::new(chunks.next().ok_or(DecodeError::Truncated)?);
    let annals = Annals::decode(&mut own)?;
    let receipts = Receipts::decode(&mut own)?;
    let imports = Imports::decode(&mut own, &mut chunks)?;
    let terms = Terms::decode(&mut own)?;
    own.finish()?;
    let state = ShardState::assemble(chunks)?;
    Ok((state, receipts, imports, terms, annals))
}

/// The annals that `encoded` holds, as [`Snapshot::take`] encodes it:
/// they come first, so the state need not decode.
///
/// # Errors
///
/// When it holds none.
pub(crate) fn annals(encoded: &[u8]) -> Result<Annals, DecodeError> {
    let head = Framed::read(encoded)?
        .chunks()
        .next()
        .ok_or(DecodeError::Truncated)?;
    Annals::decode(&mut Reader::new(head))
}

/// The manifest of the framed state `encoded`, as an I/O error when it is
/// not one.
fn manifest(encoded: &[u8]) -> io::Result<Manifest> {
    Manifest::of_framed(encoded).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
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
        disk::create_dir_all(&dir)?;
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let temporary = entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(TEMP_PREFIX));
            if temporary {
                disk::remove_file(&entry.path())?;
            }
        }
        Ok(Self { dir })
    }

    /// Writes `snapshot` durably, and returns the checkpoint that names
    /// it.
    pub(crate) fn keep(&self, snapshot: &Snapshot) -> io::Result<Checkpoint> {
        write(&self.dir, snapshot)
    }

    /// Names, frames and writes `chunked` durably on a thread of its own,
    /// while the replica goes on deciding.
    ///
    /// # Errors
    ///
    /// When the thread cannot be started.
    pub(crate) fn keep_behind(&self, chunked: Chunked) -> io::Result<Writing> {
        let dir = self.dir.clone();
        let thread = thread::Builder::new()
            .name(format!("oleaph-bft-state-{}", chunked.height.get()))
            .spawn(move || write(&dir, &chunked.named()?))?;
        Ok(Writing {
            thread: Some(thread),
        })
    }

    /// The bytes of the state `certificate` certifies.
    ///
    /// # Errors
    ///
    /// When it was not kept, or the file holds another state.
    pub(crate) fn load(&self, certificate: &CheckpointCertificate) -> io::Result<Vec<u8>> {
        let path = self.path(certificate.height());
        let encoded = fs::read(&path)?;
        if manifest(&encoded)?.root() != certificate.root() {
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
        manifest(&fs::read(self.path(height))?)
    }

    /// Chunk `index` of the state kept at `height`, if it has one of that
    /// index.
    ///
    /// # Errors
    ///
    /// When none was kept.
    pub(crate) fn chunk(&self, height: Height, index: u32) -> io::Result<Option<Vec<u8>>> {
        let mut file = fs::File::open(self.path(height))?;
        let mut count = [0; 4];
        file.read_exact(&mut count)?;
        let width =
            usize::try_from(Framed::width(u32::from_le_bytes(count))).map_err(io::Error::other)?;
        let mut head = count.to_vec();
        head.resize(width, 0);
        file.read_exact(head.get_mut(4..).unwrap_or_default())?;
        let Some(span) = Framed::locate(&head, index) else {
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
                disk::remove_file(&entry.path())?;
            }
        }
        sync_dir(&self.dir)
    }

    fn path(&self, height: Height) -> PathBuf {
        path(&self.dir, height)
    }
}

/// Writes `snapshot` durably into `dir`, and returns the checkpoint that
/// names it.
fn write(dir: &Path, snapshot: &Snapshot) -> io::Result<Checkpoint> {
    let path = path(dir, snapshot.checkpoint.height());
    disk::replace(dir, &path, TEMP_PREFIX, |file| {
        file.write_all(&snapshot.encoded)
    })?;
    Ok(snapshot.checkpoint)
}

/// Where the state at `height` is kept in `dir`.
fn path(dir: &Path, height: Height) -> PathBuf {
    dir.join(format!("{:020}{SUFFIX}", height.get()))
}

/// A state being named, framed and written on a thread of its own: see
/// [`States::keep_behind`]. Dropping it waits for the thread.
#[derive(Debug)]
pub(crate) struct Writing {
    /// `None` once joined.
    thread: Option<JoinHandle<io::Result<Checkpoint>>>,
}

impl Writing {
    /// Whether the state is written, or failed to be: [`Writing::finish`]
    /// then waits no longer.
    pub(crate) fn is_done(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Waits for the state to be written, and returns the checkpoint that
    /// names it.
    ///
    /// # Errors
    ///
    /// When it could not be framed or written, or the thread panicked.
    pub(crate) fn finish(mut self) -> io::Result<Checkpoint> {
        self.join()
    }

    fn join(&mut self) -> io::Result<Checkpoint> {
        let thread = self
            .thread
            .take()
            .ok_or_else(|| io::Error::other("the state was written already"))?;
        thread
            .join()
            .map_err(|_| io::Error::other("the thread writing the state panicked"))?
    }
}

impl Drop for Writing {
    fn drop(&mut self) {
        if self.thread.is_some() {
            let _written = self.join();
        }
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

    use super::super::imports::Imports;
    use super::super::receipts::Receipts;
    use super::{Chunked, Height, Snapshot, States, parse};
    use crate::core::Annals;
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
                &Imports::default(),
                &Terms::first(),
                &Annals::default(),
            ),
        )
        .unwrap();
        let checkpoint = states.keep(&snapshot).unwrap();
        let manifest = states.manifest(height).unwrap();
        assert_eq!(manifest.root(), checkpoint.root(), "its manifest");
        let mut own = Vec::new();
        Annals::default().encode(&mut own).unwrap();
        Receipts::default().encode(&mut own).unwrap();
        let _parcels = Imports::default().encode(&mut own).unwrap();
        Terms::first().encode(&mut own).unwrap();
        let mut chunks = vec![own];
        chunks.extend(state.chunks().unwrap());
        assert_eq!(chunks.len(), 3, "its own, the shard's head, one of keys");
        for (index, chunk) in (0..).zip(chunks) {
            assert_eq!(
                states.chunk(height, index).unwrap(),
                Some(chunk),
                "chunk {index}"
            );
        }
        assert_eq!(states.chunk(height, 3).unwrap(), None, "no more");
        assert!(states.manifest(Height::new(4)).is_err(), "not kept");
    }

    #[test]
    fn dropping_a_state_written_behind_waits_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let states = States::open(dir.path().join("states")).unwrap();
        let mut state = ShardState::default();
        let mut batch = WriteBatch::new();
        for key in 0_u32..100_000 {
            batch = batch.put(key.to_be_bytes(), [7; 64]);
        }
        let _applied = state.apply(Version::new(1), Command::Kv(batch));
        let height = Height::new(5);
        let parts = (
            &state,
            &Receipts::default(),
            &Imports::default(),
            &Terms::first(),
            &Annals::default(),
        );
        let last = (BlockId::new([1; 32]), View::new(2));
        let expected = Snapshot::take(height, last, parts).unwrap();
        let chunked = Chunked::take(height, last, parts).unwrap();
        let writing = states.keep_behind(chunked).unwrap();
        // Framing, writing and syncing megabytes takes the thread far
        // longer than coming back here.
        assert!(!writing.is_done(), "still writing");
        drop(writing);
        let manifest = states.manifest(height).unwrap();
        assert_eq!(manifest.root(), expected.checkpoint().root(), "written");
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
