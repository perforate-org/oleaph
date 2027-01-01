//! Snapshots of the replicated state: the bytes that go to disk and over
//! the network.
//!
//! ```text
//! oleaph_codec::Format "OLRS", version 4, around:
//! meta             as in crate::snapshot::codec: the last entry, the membership's
//!                  entry and the membership with every peer
//! state            as in crate::snapshot::codec: the shard's state in its chunks
//! ```
//!
//! A snapshot is written to a temporary file, synced, renamed into place
//! and the directory synced, so a crash leaves the old snapshot or the new
//! one. It goes to other replicas in chunks, as `crate::network` sends it.

use std::fs::{self, File};
use std::io::{self, BufWriter};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use oleaph_codec::{DecodeError, Format};
use oleaph_release::Release;
use oleaph_shard::{Mark, ShardCheckpoint, ShardState, ShardStateOn};
use oleaph_storage::Medium;
use oleaph_wal::At as _;
use oleaph_wal::disk::{self, Draft};

use crate::error::{Error, Result, SnapshotDamage};
use crate::snapshot::codec::{Meta, cut, put_state, state};

pub(crate) mod codec;
pub(crate) mod staging;

/// Version 2 added peers to the membership, version 3 the readable
/// versions of each key, version 4 the shard.
const FORMAT: Format = Format::new(*b"OLRS", 1);
/// The file that holds a snapshot, in its directory.
pub(crate) const FILE: &str = "snapshot";
const TEMP_PREFIX: &str = ".snapshot-";

/// A snapshot's state by its chunks, as [`ShardState::chunks_after`] cuts it,
/// each taken when it is asked for.
#[derive(Debug)]
pub(crate) enum Pieces {
    /// The file that stores it, each chunk a range of its bytes. The file
    /// stays, open, once a newer snapshot takes its place.
    Stored { file: File, at: Vec<Range<u64>> },
    /// A checkpoint of pages, each chunk cut again after the last key of
    /// the chunk before it: `None` for the head and the first chunk of
    /// keys, which follows the head.
    Checkpoint {
        checkpoint: Box<ShardCheckpoint>,
        after: Vec<Option<Mark>>,
    },
}

impl Pieces {
    /// The chunks of `checkpoint`, read once to find where each begins.
    /// `name` sees each chunk, in order.
    ///
    /// # Errors
    ///
    /// When its pages cannot be read.
    pub(crate) fn checkpoint(
        checkpoint: &ShardCheckpoint,
        name: &mut impl FnMut(&[u8]),
    ) -> io::Result<Self> {
        let mut after = Vec::new();
        let mut last = None;
        for chunk in checkpoint.chunks_after(None) {
            let (chunk, key) = chunk?;
            name(&chunk);
            after.push(std::mem::replace(&mut last, key));
        }
        Ok(Self::Checkpoint {
            checkpoint: Box::new(checkpoint.clone()),
            after,
        })
    }

    /// How many chunks there are.
    pub(crate) const fn count(&self) -> usize {
        match self {
            Self::Stored { at, .. } => at.len(),
            Self::Checkpoint { after, .. } => after.len(),
        }
    }

    /// The bytes of chunk `index`, if there is one.
    ///
    /// # Errors
    ///
    /// When the file or the checkpoint's pages cannot be read.
    pub(crate) fn part(&self, index: usize) -> io::Result<Option<Vec<u8>>> {
        Ok(match self {
            Self::Stored { file, at } => match at.get(index) {
                Some(range) => {
                    let len = range.end.saturating_sub(range.start);
                    let mut bytes = vec![0; usize::try_from(len).map_err(io::Error::other)?];
                    file.read_exact_at(&mut bytes, range.start)?;
                    Some(bytes)
                }
                None => None,
            },
            Self::Checkpoint { checkpoint, after } => match after.get(index) {
                Some(None) => checkpoint.chunks_after(None).nth(index).transpose()?,
                Some(Some(after)) => checkpoint.chunks_after(Some(after)).next().transpose()?,
                None => None,
            }
            .map(|(chunk, _)| chunk),
        })
    }
}

/// An encoded snapshot, as it is stored and sent to other replicas.
///
/// Its contents are checked when it is installed, so bytes from anywhere
/// can be wrapped. Clones share the bytes: the replica keeps its stored
/// snapshot while Raft sends the same one, and a shard's snapshot is as
/// large as the shard.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::rc_buffer,
    reason = "the encoded Vec is taken as it is; Arc<[u8]> would copy a shard-sized buffer"
)]
pub struct SnapshotBytes(Arc<Vec<u8>>);

impl SnapshotBytes {
    /// Wraps bytes received from another replica.
    #[must_use]
    pub fn from_vec(bytes: Vec<u8>) -> Self {
        Self(Arc::new(bytes))
    }

    /// The encoded snapshot.
    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        &self.0
    }

    /// Encodes `state` with `meta`.
    #[cfg(test)]
    pub(crate) fn encode<T: Meta, M: Medium>(
        meta: &T,
        state: &ShardStateOn<M>,
    ) -> io::Result<Self> {
        let mut head = Vec::new();
        meta.put(&mut head);
        Ok(Self::from_vec(encoded(Vec::new(), &head, cut(state))?.0))
    }

    /// Encodes the state in `chunks` with the meta that [`Meta::put`]
    /// encoded as `meta`.
    pub(crate) fn of_encoded(meta: &[u8], chunks: &[Vec<u8>]) -> io::Result<Self> {
        let (bytes, _) = encoded(Vec::new(), meta, chunks.iter().map(Ok))?;
        Ok(Self::from_vec(bytes))
    }

    /// The metadata and the state, for `release` to go on from.
    pub(crate) fn decode<T: Meta>(
        &self,
        release: Release,
    ) -> Result<(T, ShardState), SnapshotDamage> {
        decode(release, &self.0).map_err(SnapshotDamage::Format)
    }
}

/// Writes the snapshot of the state in `chunks` with the encoded `meta` to
/// `out`, and returns with it where each chunk lies.
fn encoded<W: io::Write, C: AsRef<[u8]>>(
    out: W,
    meta: &[u8],
    chunks: impl IntoIterator<Item = io::Result<C>>,
) -> io::Result<(W, Vec<Range<u64>>)> {
    let mut lens = Vec::new();
    let out = FORMAT.write(out, |out| {
        out.write_all(meta)?;
        lens = put_state(out, chunks)?;
        Ok(())
    })?;
    let mut end = offset(Format::HEADER_LEN.saturating_add(meta.len()));
    let at = lens.into_iter().map(|len| {
        let start = end.saturating_add(4);
        end = start.saturating_add(offset(len));
        start..end
    });
    Ok((out, at.collect()))
}

/// A length as an offset in a file.
fn offset(len: usize) -> u64 {
    u64::try_from(len).unwrap_or(u64::MAX)
}

fn decode<T: Meta>(release: Release, framed: &[u8]) -> Result<(T, ShardState), DecodeError> {
    let mut reader = FORMAT.read(framed)?;
    let meta = T::read(release, &mut reader)?;
    let state = state(&mut reader)?;
    reader.finish()?;
    Ok((meta, state))
}

/// A snapshot written, but not stored in place of the last one yet: see
/// [`SnapshotDir::draft`].
#[derive(Debug)]
pub(crate) struct Drafted {
    draft: Draft,
    at: Vec<Range<u64>>,
}

/// The directory that holds a replica's snapshot.
#[derive(Debug, Clone)]
pub(crate) struct SnapshotDir {
    dir: PathBuf,
}

impl SnapshotDir {
    /// `dir`, which a replica will [open](Self::open).
    pub(crate) const fn at(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// Opens `dir`, creating it when needed and removing temporary files
    /// that a crash left behind.
    pub(crate) fn open(dir: &Path) -> Result<Self> {
        disk::create_dir_all(dir)?;
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            if entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(TEMP_PREFIX))
            {
                disk::remove_file(&entry.path())?;
            }
        }
        Ok(Self {
            dir: dir.to_path_buf(),
        })
    }

    /// The metadata and the state of the stored snapshot, if there is one.
    ///
    /// # Errors
    ///
    /// When it cannot be read, or is damaged.
    pub(crate) fn load<T: Meta>(&self, release: Release) -> Result<Option<(T, ShardState)>> {
        let decoded = self.bytes()?.map(|bytes| bytes.decode(release));
        let read = decoded.transpose();
        read.map_err(|damage| Error::Snapshot {
            path: self.path(),
            damage,
        })
    }

    /// The stored snapshot as it is, if there is one.
    pub(crate) fn bytes(&self) -> Result<Option<SnapshotBytes>> {
        match fs::read(self.path()) {
            Ok(bytes) => Ok(Some(SnapshotBytes::from_vec(bytes))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Replaces the stored snapshot with `snapshot`, durably.
    #[cfg(test)]
    pub(crate) fn store(&self, snapshot: &SnapshotBytes) -> Result<()> {
        disk::replace(&self.dir, &self.path(), TEMP_PREFIX, |file| {
            io::Write::write_all(file, snapshot.as_slice())
        })?;
        Ok(())
    }

    /// Replaces the stored snapshot with that of `state` with `meta`,
    /// durably, encoded straight into its file.
    pub(crate) fn store_state<T: Meta, M: Medium>(
        &self,
        meta: &T,
        state: &ShardStateOn<M>,
    ) -> Result<()> {
        let _pieces = self.put(self.draft(meta, cut(state))?)?;
        Ok(())
    }

    /// Writes the snapshot of the state in `chunks` with `meta` beside the
    /// stored one, for [`SnapshotDir::put`]. It holds one chunk in memory
    /// at a time.
    pub(crate) fn draft<T: Meta, C: AsRef<[u8]>>(
        &self,
        meta: &T,
        chunks: impl IntoIterator<Item = io::Result<C>>,
    ) -> io::Result<Drafted> {
        let mut head = Vec::new();
        meta.put(&mut head);
        let mut at = Vec::new();
        let draft = Draft::write(&self.dir, TEMP_PREFIX, |file| {
            let (out, chunks) = encoded(BufWriter::new(file), &head, chunks)?;
            at = chunks;
            out.into_inner()
                .map_err(io::IntoInnerError::into_error)
                .map(drop)
        })?;
        Ok(Drafted { draft, at })
    }

    /// Replaces the stored snapshot with `drafted`, durably, and returns its
    /// chunks.
    pub(crate) fn put(&self, drafted: Drafted) -> io::Result<Pieces> {
        let Drafted { draft, at } = drafted;
        let file = draft.place(&self.path())?;
        disk::sync_dir(&self.dir)?;
        Ok(Pieces::Stored { file, at })
    }

    /// Removes the stored snapshot, if there is one: the replica's pages
    /// hold a newer one.
    pub(crate) fn remove(&self) -> Result<()> {
        match disk::remove_file(&self.path()) {
            Ok(()) => Ok(disk::sync_dir(&self.dir)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    fn path(&self) -> PathBuf {
        self.dir.join(FILE)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Format};
    use oleaph_release::{Course, Release};
    use oleaph_shard::ShardState;
    use oleaph_storage::{Command, WriteBatch};

    use super::{SnapshotBytes, SnapshotDir};
    use crate::error::SnapshotDamage;
    use std::collections::BTreeMap;

    use oleaph_cft::{Index, Members};

    use crate::replica::cft::machine::Held;
    use crate::types::NodeId;

    fn meta() -> Held {
        let ids = |ids: &[u64]| ids.iter().copied().map(NodeId::new).collect();
        Held::founding(
            Course::first(Release::OURS),
            Index::new(9),
            Members::new(ids(&[1, 2, 3]), ids(&[4])),
            BTreeMap::new(),
        )
    }

    fn state() -> ShardState {
        let mut state = ShardState::default();
        let _committed = state.apply(
            oleaph_storage::Version::new(1),
            Command::Kv(WriteBatch::new().put("a", "1").put("b", "")),
        );
        state
    }

    #[test]
    fn snapshots_roundtrip() {
        let bytes = SnapshotBytes::encode(&meta(), &state()).unwrap();
        assert_eq!(
            bytes.decode(Release::OURS),
            Ok((meta(), state())),
            "roundtrip"
        );
        let empty = Held::default();
        let empty_bytes = SnapshotBytes::encode(&empty, &ShardState::default()).unwrap();
        assert_eq!(
            empty_bytes.decode::<Held>(Release::OURS),
            Ok((empty, ShardState::default())),
            "empty roundtrip"
        );
    }

    #[test]
    fn a_state_has_no_empty_chunk() {
        let chunks = [b"head".to_vec(), Vec::new()];
        assert!(SnapshotBytes::of_encoded(&[], &chunks).is_err());
    }

    #[test]
    fn damage_is_detected() {
        let bytes = SnapshotBytes::encode(&meta(), &state()).unwrap();
        let mut flipped = bytes.as_slice().to_vec();
        flipped[10] ^= 1;
        assert_eq!(
            SnapshotBytes::from_vec(flipped).decode::<Held>(Release::OURS),
            Err(SnapshotDamage::Format(DecodeError::Checksum)),
            "bit flip"
        );
        assert_eq!(
            SnapshotBytes::from_vec(vec![1, 2]).decode::<Held>(Release::OURS),
            Err(SnapshotDamage::Format(DecodeError::Checksum)),
            "too short"
        );
        let foreign = Format::new(*b"OLSN", 1)
            .write(Vec::new(), |_| Ok(()))
            .unwrap();
        assert_eq!(
            SnapshotBytes::from_vec(foreign).decode::<Held>(Release::OURS),
            Err(SnapshotDamage::Format(DecodeError::Magic)),
            "other magic"
        );
    }

    #[test]
    fn the_stored_snapshot_is_replaced_and_temporaries_removed() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".snapshot-crashed"), b"partial").unwrap();
        let snapshots = SnapshotDir::open(dir.path()).unwrap();
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0, "cleaned");
        assert_eq!(snapshots.bytes().unwrap(), None, "none yet");
        let first = SnapshotBytes::encode(&Held::default(), &ShardState::default()).unwrap();
        let second = SnapshotBytes::encode(&meta(), &state()).unwrap();
        snapshots.store(&first).unwrap();
        snapshots.store(&second).unwrap();
        assert_eq!(snapshots.bytes().unwrap(), Some(second), "newest");
    }
}
