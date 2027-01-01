//! A snapshot sent to a replica that keeps its keys in pages, put in new
//! pages a chunk at a time as it comes in, beside the replica's own:
//! once whole, they take the place of its own, and their checkpoint is
//! its snapshot. The snapshot is never in memory whole.

use std::cell::RefCell;
use std::io;
use std::path::{Path, PathBuf};

use oleaph_codec::{DecodeError, Reader};
use oleaph_release::Release;
use oleaph_shard::{Mark, ShardState, ShardStateOn, Taken, Unheld};
use oleaph_storage::{AnyMedium, Paged, PagedError};

use crate::error::{Error, Result};
use crate::snapshot::codec::Meta;

/// How many bytes of chunks the new pages take before they are
/// checkpointed, so that the pages they hold in memory stay few.
const SAVE_EVERY: u64 = 64 << 20;

/// A snapshot put in new pages whole, to take the place of a replica's
/// own.
#[derive(Debug, Clone)]
pub(crate) struct Staged {
    dir: PathBuf,
}

impl Staged {
    /// The snapshot put whole in the pages in `dir`.
    const fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// Where the pages are.
    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }
}

/// New pages a snapshot is being put in.
#[derive(Debug)]
pub(crate) struct Staging<T> {
    dir: PathBuf,
    meta: T,
    /// Which release goes on from the state.
    release: Release,
    /// The state, once its head is in.
    state: Option<Taking>,
    /// Where the last chunk put in ends.
    last: Option<Mark>,
    /// Bytes put in since the last checkpoint.
    unsaved: u64,
}

/// The state being put in pages, as [`ShardStateOn::cut`] takes it.
#[derive(Debug)]
struct Taking(ShardStateOn<AnyMedium>);

impl AsMut<ShardStateOn<AnyMedium>> for Taking {
    fn as_mut(&mut self) -> &mut ShardStateOn<AnyMedium> {
        &mut self.0
    }
}

impl<T: Meta + Clone> Staging<T> {
    /// New pages in `dir`, which go first if they are there, for the
    /// snapshot `meta` names.
    ///
    /// # Errors
    ///
    /// When `dir` cannot be removed or made.
    pub(crate) fn open(dir: PathBuf, meta: T, release: Release) -> Result<Self> {
        match oleaph_wal::disk::remove_dir_all(&dir) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
            Ok(()) | Err(_) => {}
        }
        Ok(Self {
            dir,
            meta,
            release,
            state: None,
            last: None,
            unsaved: 0,
        })
    }

    /// Puts the next chunk in: the head first, then the chunks of keys
    /// in order. Checkpoints the pages every [`SAVE_EVERY`] bytes.
    ///
    /// # Errors
    ///
    /// When the chunk does not decode or its keys do not follow the
    /// last chunk's, or the pages fail.
    pub(crate) fn take(&mut self, chunk: &[u8]) -> Result<()> {
        match &mut self.state {
            None => self.state = Some(Taking(self.headed(chunk)?)),
            Some(Taking(state)) => {
                let last = state
                    .take_chunk(chunk, self.last.as_ref())
                    .map_err(Error::Medium)?
                    .map_err(damaged)?;
                self.last = Some(last);
            }
        }
        let length = u64::try_from(chunk.len()).unwrap_or(u64::MAX);
        self.unsaved = self.unsaved.saturating_add(length);
        if self.unsaved >= SAVE_EVERY {
            self.save()?;
        }
        Ok(())
    }

    /// The pages made whole: checkpointed as of the snapshot, with its
    /// meta, then let go.
    ///
    /// # Errors
    ///
    /// When no head was put in, or the pages fail.
    pub(crate) fn finish(mut self) -> Result<Staged> {
        if self.state.is_none() {
            return Err(damaged(DecodeError::Truncated));
        }
        self.save()?;
        drop(self.state);
        Ok(Staged::new(self.dir))
    }

    /// The state whose head is `head`, in new pages.
    fn headed(&self, head: &[u8]) -> Result<ShardStateOn<AnyMedium>> {
        let state = ShardState::assemble([head]).map_err(damaged)?;
        let keys = AnyMedium::from(Paged::open(&self.dir).map_err(Error::Medium)?);
        let read = |reader: &mut Reader<'_>| T::read(self.release, reader);
        let (_, opened, _) =
            ShardStateOn::open(keys, (self.meta.clone(), state), read, |_, _| false)
                .map_err(Error::from)?;
        Ok(opened)
    }

    /// Checkpoints the pages with the snapshot's meta.
    fn save(&mut self) -> Result<()> {
        let Some(state) = &mut self.state else {
            return Ok(());
        };
        let cell = RefCell::new(state);
        let taken = ShardStateOn::cut(
            || cell.borrow_mut(),
            |_| {
                let mut prefix = Vec::new();
                self.meta.put(&mut prefix);
                Some(((), prefix))
            },
        )
        .map_err(Error::from)?;
        let Some(((), Taken::Checkpoint(_))) = taken else {
            return Err(Error::from(Unheld::Io(io::Error::other(
                "new pages hold no checkpoint",
            ))));
        };
        self.unsaved = 0;
        Ok(())
    }
}

/// The error for a chunk that does not decode.
const fn damaged(error: DecodeError) -> Error {
    Error::Medium(PagedError::Damaged(error))
}

#[cfg(test)]
mod tests {
    use oleaph_release::Release;
    use oleaph_shard::ShardState;
    use oleaph_storage::{Command, Version, WriteBatch};

    use super::Staging;
    use crate::replica::cft::machine::Held;

    /// Chunks well under the bytes the pages take between checkpoints are
    /// not checkpointed until the pages are whole.
    #[test]
    fn small_chunks_are_checkpointed_once_whole() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("pages.new");
        let mut state = ShardState::default();
        let batch = (0..6000_u32).fold(WriteBatch::new(), |batch, key| {
            batch.put(key.to_be_bytes(), [3; 1024])
        });
        let _put = state.apply(Version::new(1), Command::Kv(batch));
        let chunks = crate::snapshot::codec::cut(&state)
            .collect::<std::io::Result<Vec<_>>>()
            .unwrap();
        assert!(chunks.len() > 2, "several chunks");
        let mut staging = Staging::open(dir.clone(), Held::default(), Release::OURS).unwrap();
        for chunk in &chunks {
            staging.take(chunk).unwrap();
        }
        let checkpointed = || {
            dir.read_dir()
                .unwrap()
                .any(|entry| entry.unwrap().file_name() == "CURRENT")
        };
        assert!(!checkpointed(), "not yet");
        let staged = staging.finish().unwrap();
        assert_eq!(staged.dir(), dir);
        assert!(checkpointed(), "once whole");
    }
}
