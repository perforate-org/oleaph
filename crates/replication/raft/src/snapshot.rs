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
use std::num::NonZeroU64;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use oleaph_codec::{DecodeError, Format};
use oleaph_levels::Release;
use oleaph_shard::{Mark, Marked, ShardCheckpoint, ShardState, ShardStateOn};
use oleaph_storage::Medium;
use oleaph_wal::At as _;
use oleaph_wal::disk::{self, Draft};

use crate::error::{Error, Result, SnapshotDamage};
use crate::snapshot::codec::{Meta, length, put_state, state};

pub(crate) mod codec;

/// Version 2 added peers to the membership, version 3 the readable
/// versions of each key, version 4 the shard.
const FORMAT: Format = Format::new(*b"OLRS", 1);
/// The file that holds a snapshot, in its directory.
pub(crate) const FILE: &str = "snapshot";
const TEMP_PREFIX: &str = ".snapshot-";

/// The least bytes of a span of [`Pieces::parts`]: fewer come over as fast one
/// after another.
const PART: NonZeroU64 = match NonZeroU64::new(4 << 20) {
    Some(part) => part,
    None => NonZeroU64::MIN,
};

/// A snapshot's state by its chunks, as [`ShardState::chunks_after`] cuts it,
/// each taken when it is asked for.
#[derive(Debug)]
pub(crate) enum Pieces {
    /// The file that stores it, each chunk a range of its bytes, with where it
    /// ends. The file stays, open, once a newer snapshot takes its place.
    Stored { file: File, at: Vec<(Mark, Stored)> },
    /// A checkpoint of pages, each chunk cut when it is asked for.
    Checkpoint(Box<ShardCheckpoint>),
}

impl Pieces {
    /// About how many bytes they take, by what is counted of them.
    ///
    /// # Errors
    ///
    /// When the checkpoint cannot be read.
    pub(crate) fn size(&self) -> io::Result<u64> {
        match self {
            Self::Stored { at, .. } => {
                let sizes = at.iter().map(|(_, stored)| stored.plain);
                Ok(sizes.fold(0, u64::saturating_add))
            }
            Self::Checkpoint(checkpoint) => {
                let keys = checkpoint.kv().footprint().map_err(io::Error::other)?;
                let graph = checkpoint.graph().footprints().map(|(_, bytes)| bytes);
                Ok(graph.fold(keys.bytes(), u64::saturating_add))
            }
        }
    }

    /// The first chunk after `after`, or of all, if it ends at `until` or
    /// before: see [`ShardStateOn::chunk_in`]. Where it is stored, it is one of
    /// those it was stored in, whatever the marks say.
    ///
    /// # Errors
    ///
    /// When the file or the checkpoint's pages cannot be read.
    pub(crate) fn first(
        &self,
        after: Option<&Mark>,
        until: Option<&Mark>,
    ) -> io::Result<Option<Marked>> {
        let (file, at) = match self {
            Self::Checkpoint(checkpoint) => return checkpoint.chunk_in(after, until),
            Self::Stored { file, at } => (file, at),
        };
        let next = at.partition_point(|(end, _)| Some(end) <= after);
        let within = |(end, _): &&(Mark, _)| until.is_none_or(|until| end <= until);
        let Some((end, stored)) = at.get(next).filter(within) else {
            return Ok(None);
        };
        let len = stored.at.end.saturating_sub(stored.at.start);
        let mut packed = vec![0; usize::try_from(len).map_err(io::Error::other)?];
        file.read_exact_at(&mut packed, stored.at.start)?;
        let bytes = codec::unpack(&packed).map_err(io::Error::other)?;
        Ok(Some((bytes, end.clone())))
    }

    /// Up to `count` marks that part them into spans of about the same size.
    ///
    /// # Errors
    ///
    /// When the checkpoint cannot be read.
    pub(crate) fn parts(&self, count: usize) -> io::Result<Vec<Mark>> {
        let count = u64::try_from(count).unwrap_or(u64::MAX);
        match self {
            Self::Stored { .. } => Ok(Vec::new()),
            Self::Checkpoint(checkpoint) => checkpoint.parts(count, PART).map_err(io::Error::other),
        }
    }
}

/// A chunk as a file stores it.
#[derive(Debug, Clone)]
pub(crate) struct Stored {
    /// Where it lies, packed.
    at: Range<u64>,
    /// How many bytes it has.
    plain: u64,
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
        Ok(Self::from_vec(
            encoded(Vec::new(), &head, codec::cut(state))?.0,
        ))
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
) -> io::Result<(W, Vec<Stored>)> {
    let mut taken = Vec::new();
    let out = FORMAT.write(out, |out| {
        out.write_all(meta)?;
        taken = put_state(out, chunks)?;
        Ok(())
    })?;
    let mut end = length(Format::HEADER_LEN.saturating_add(meta.len()));
    let at = taken.into_iter().map(|taken| {
        let start = end.saturating_add(4);
        end = start.saturating_add(taken.packed());
        Stored {
            at: start..end,
            plain: taken.plain(),
        }
    });
    Ok((out, at.collect()))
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
    at: Vec<(Mark, Stored)>,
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
        let _pieces = self.put(self.draft(meta, state.chunks_after(None))?)?;
        Ok(())
    }

    /// Writes the snapshot of the state in `chunks`, each with its mark, with `meta` beside the
    /// stored one, for [`SnapshotDir::put`]. It holds one chunk in memory
    /// at a time.
    pub(crate) fn draft<T: Meta, C: AsRef<[u8]>>(
        &self,
        meta: &T,
        chunks: impl IntoIterator<Item = io::Result<(C, Mark)>>,
    ) -> io::Result<Drafted> {
        let mut head = Vec::new();
        meta.put(&mut head);
        let mut at = Vec::new();
        let mut ends = Vec::new();
        let chunks = chunks.into_iter().map(|chunk| {
            let (bytes, end) = chunk?;
            ends.push(end);
            Ok(bytes)
        });
        let draft = Draft::write(&self.dir, TEMP_PREFIX, |file| {
            let (out, chunks) = encoded(BufWriter::new(file), &head, chunks)?;
            at = chunks;
            out.into_inner()
                .map_err(io::IntoInnerError::into_error)
                .map(drop)
        })?;
        let at = ends.into_iter().zip(at).collect();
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
    use oleaph_levels::{Course, Release};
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
