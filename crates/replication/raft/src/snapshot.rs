//! Snapshots of the replicated state: the bytes that go to disk and over
//! the network.
//!
//! ```text
//! oleaph_codec::Format "OLRS", version 4, around:
//! meta             as in crate::codec: the last entry, the membership's
//!                  entry and the membership with every peer
//! state            as in crate::codec: the shard's state in its chunks
//! ```
//!
//! A snapshot is written to a temporary file, synced, renamed into place
//! and the directory synced, so a crash leaves the old snapshot or the new
//! one. It goes to other replicas in chunks, as `crate::network` sends it.

#[cfg(test)]
use std::borrow::Cow;
use std::fs;
use std::io::{self, Write as _};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use oleaph_codec::{DecodeError, Format};
use oleaph_shard::{ShardCheckpoint, ShardState, ShardStateOn};
use oleaph_storage::Medium;
use oleaph_wal::disk;

use crate::codec::{Meta, put_state, state, state_chunks};
use crate::error::{Error, Result, SnapshotDamage};
use crate::types::{LeaderId, Membership};

/// Version 2 added peers to the membership, version 3 the readable
/// versions of each key, version 4 the shard.
const FORMAT: Format = Format::new(*b"OLRS", 1);
const FILE: &str = "snapshot";
const TEMP_PREFIX: &str = ".snapshot-";

/// A snapshot with its metadata, as Raft hands it around.
pub type Snapshot = openraft::Snapshot<LeaderId, Membership, SnapshotData>;

/// A snapshot's state, as a replica holds it: encoded, or, when the
/// replica keeps its keys in pages, as their newest checkpoint holds it,
/// which is cut into chunks as they are sent.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum SnapshotData {
    /// Encoded with its metadata.
    Encoded(SnapshotBytes),
    /// The newest checkpoint of the replica's pages.
    Checkpoint(Box<ShardCheckpoint>),
    /// One sent to the replica, put in new pages, to take the place of
    /// its own.
    Staged(Staged),
}

#[cfg(test)]
impl SnapshotData {
    /// Its state's chunks, as [`ShardState::chunks`] cut them: a
    /// checkpoint's are read from its pages, each in turn.
    ///
    /// # Errors
    ///
    /// When it does not decode, or its pages cannot be read.
    pub(crate) fn chunks(&self) -> io::Result<Vec<Cow<'_, [u8]>>> {
        match self {
            Self::Encoded(bytes) => {
                let (_, chunks) = bytes
                    .chunks::<crate::types::SnapshotMeta>()
                    .map_err(io::Error::other)?;
                Ok(chunks.into_iter().map(Cow::Borrowed).collect())
            }
            Self::Checkpoint(checkpoint) => {
                Ok(checkpoint.chunks()?.into_iter().map(Cow::Owned).collect())
            }
            Self::Staged(_) => Err(unsent()),
        }
    }
}

/// A snapshot's state by its chunks, as [`ShardState::chunks`] cuts it,
/// each taken when it is asked for.
#[derive(Debug)]
pub(crate) enum Pieces {
    /// Its encoded bytes, each chunk a range of them.
    Encoded {
        bytes: SnapshotBytes,
        at: Vec<Range<usize>>,
    },
    /// A checkpoint of pages, each chunk cut again after the last key of
    /// the chunk before it: `None` for the head and the first chunk of
    /// keys, which follows the head.
    Checkpoint {
        checkpoint: Box<ShardCheckpoint>,
        after: Vec<Option<Vec<u8>>>,
    },
}

impl Pieces {
    /// The chunks of `bytes`, and their meta. `name` sees each chunk, in
    /// order.
    ///
    /// # Errors
    ///
    /// When the bytes do not decode.
    pub(crate) fn encoded<T: Meta>(
        bytes: &SnapshotBytes,
        name: &mut impl FnMut(&[u8]),
    ) -> io::Result<(T, Self)> {
        let (meta, chunks) = bytes.chunks::<T>().map_err(io::Error::other)?;
        let start = bytes.as_slice().as_ptr().addr();
        let mut at = Vec::new();
        for chunk in &chunks {
            name(chunk);
            let from = chunk.as_ptr().addr().saturating_sub(start);
            at.push(from..from.saturating_add(chunk.len()));
        }
        Ok((
            meta,
            Self::Encoded {
                bytes: bytes.clone(),
                at,
            },
        ))
    }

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
            Self::Encoded { at, .. } => at.len(),
            Self::Checkpoint { after, .. } => after.len(),
        }
    }

    /// The state whole, as it was before it was cut.
    pub(crate) fn whole(&self) -> SnapshotData {
        match self {
            Self::Encoded { bytes, .. } => SnapshotData::Encoded(bytes.clone()),
            Self::Checkpoint { checkpoint, .. } => SnapshotData::Checkpoint(checkpoint.clone()),
        }
    }

    /// The bytes of chunk `index`, if there is one.
    ///
    /// # Errors
    ///
    /// When the checkpoint's pages cannot be read.
    pub(crate) fn part(&self, index: usize) -> io::Result<Option<Vec<u8>>> {
        Ok(match self {
            Self::Encoded { bytes, at } => at
                .get(index)
                .and_then(|range| bytes.as_slice().get(range.clone()))
                .map(<[u8]>::to_vec),
            Self::Checkpoint { checkpoint, after } => match after.get(index) {
                Some(None) => checkpoint.chunks_after(None).nth(index).transpose()?,
                Some(Some(after)) => checkpoint.chunks_after(Some(after)).next().transpose()?,
                None => None,
            }
            .map(|(chunk, _)| chunk),
        })
    }
}

/// A snapshot put in new pages whole, to take the place of a replica's
/// own.
#[derive(Debug, Clone)]
pub struct Staged {
    dir: PathBuf,
}

impl Staged {
    /// The snapshot put whole in the pages in `dir`.
    pub(crate) const fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// Where the pages are.
    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }
}

/// The error for a snapshot put in new pages, which is installed and
/// never sent.
pub(crate) fn unsent() -> io::Error {
    io::Error::other("a snapshot put in new pages is installed, not sent")
}

impl From<SnapshotBytes> for SnapshotData {
    fn from(bytes: SnapshotBytes) -> Self {
        Self::Encoded(bytes)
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
    pub(crate) fn encode<T: Meta, M: Medium>(
        meta: &T,
        state: &ShardStateOn<M>,
    ) -> io::Result<Self> {
        Self::of_chunks(meta, &state.chunks()?)
    }

    /// Encodes the state in `chunks`, as [`ShardState::chunks`] cuts it,
    /// with `meta`.
    pub(crate) fn of_chunks<T: Meta>(meta: &T, chunks: &[Vec<u8>]) -> io::Result<Self> {
        let mut head = Vec::new();
        meta.put(&mut head);
        let framed = FORMAT.write(Vec::new(), |out| {
            out.write_all(&head)?;
            put_state(out, chunks)
        })?;
        Ok(Self::from_vec(framed))
    }

    /// The metadata and the state.
    pub(crate) fn decode<T: Meta>(&self) -> Result<(T, ShardState), SnapshotDamage> {
        decode(&self.0).map_err(SnapshotDamage::Format)
    }

    /// The metadata and the state's chunks, as [`ShardState::chunks`] cut
    /// them, without putting the state together.
    pub(crate) fn chunks<T: Meta>(&self) -> Result<(T, Vec<&[u8]>), DecodeError> {
        let mut reader = FORMAT.read(&self.0)?;
        let meta = T::read(&mut reader)?;
        let chunks = state_chunks(&mut reader)?;
        reader.finish()?;
        Ok((meta, chunks))
    }
}

fn decode<T: Meta>(framed: &[u8]) -> Result<(T, ShardState), DecodeError> {
    let mut reader = FORMAT.read(framed)?;
    let meta = T::read(&mut reader)?;
    let state = state(&mut reader)?;
    reader.finish()?;
    Ok((meta, state))
}

/// The directory that holds a replica's snapshot.
#[derive(Debug)]
pub(crate) struct SnapshotDir {
    dir: PathBuf,
}

impl SnapshotDir {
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

    /// The stored snapshot, if there is one.
    pub(crate) fn load(&self) -> Result<Option<SnapshotBytes>> {
        match fs::read(self.path()) {
            Ok(bytes) => Ok(Some(SnapshotBytes::from_vec(bytes))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Replaces the stored snapshot with `snapshot`, durably.
    pub(crate) fn store(&self, snapshot: &SnapshotBytes) -> Result<()> {
        disk::replace(&self.dir, &self.path(), TEMP_PREFIX, |file| {
            file.write_all(snapshot.as_slice())
        })?;
        Ok(())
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

    /// The error for a damaged stored snapshot.
    pub(crate) fn damaged(&self, damage: SnapshotDamage) -> Error {
        Error::Snapshot {
            path: self.path(),
            damage,
        }
    }

    fn path(&self) -> PathBuf {
        self.dir.join(FILE)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Format};
    use oleaph_shard::ShardState;
    use oleaph_storage::{Command, WriteBatch};

    use super::{SnapshotBytes, SnapshotDir};
    use crate::error::SnapshotDamage;
    use crate::types::testing::membership;
    use crate::types::{LeaderId, LogId, NodeId, SnapshotMeta, StoredMembership};

    fn meta() -> SnapshotMeta {
        let log_id = |index| {
            LogId::new(
                LeaderId {
                    term: 2,
                    node_id: NodeId::new(1),
                },
                index,
            )
        };
        SnapshotMeta {
            last_log_id: Some(log_id(9)),
            last_membership: StoredMembership::new(Some(log_id(1)), membership(&[1, 2, 3], &[4])),
        }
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
        assert_eq!(bytes.decode(), Ok((meta(), state())), "roundtrip");
        let empty = SnapshotMeta::default();
        let empty_bytes = SnapshotBytes::encode(&empty, &ShardState::default()).unwrap();
        assert_eq!(
            empty_bytes.decode::<SnapshotMeta>(),
            Ok((empty, ShardState::default())),
            "empty roundtrip"
        );
    }

    #[test]
    fn damage_is_detected() {
        let bytes = SnapshotBytes::encode(&meta(), &state()).unwrap();
        let mut flipped = bytes.as_slice().to_vec();
        flipped[10] ^= 1;
        assert_eq!(
            SnapshotBytes::from_vec(flipped).decode::<SnapshotMeta>(),
            Err(SnapshotDamage::Format(DecodeError::Checksum)),
            "bit flip"
        );
        assert_eq!(
            SnapshotBytes::from_vec(vec![1, 2]).decode::<SnapshotMeta>(),
            Err(SnapshotDamage::Format(DecodeError::Checksum)),
            "too short"
        );
        let foreign = Format::new(*b"OLSN", 1)
            .write(Vec::new(), |_| Ok(()))
            .unwrap();
        assert_eq!(
            SnapshotBytes::from_vec(foreign).decode::<SnapshotMeta>(),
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
        assert_eq!(snapshots.load().unwrap(), None, "none yet");
        let first =
            SnapshotBytes::encode(&SnapshotMeta::default(), &ShardState::default()).unwrap();
        let second = SnapshotBytes::encode(&meta(), &state()).unwrap();
        snapshots.store(&first).unwrap();
        snapshots.store(&second).unwrap();
        assert_eq!(snapshots.load().unwrap(), Some(second), "newest");
    }
}
