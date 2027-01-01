//! A snapshot sent to a replica that keeps its keys in pages, put in new
//! pages a chunk at a time as it comes in, beside the replica's own:
//! once whole, they take the place of its own, and their checkpoint is
//! its snapshot. The snapshot is never in memory whole.
//!
//! What was checkpointed of it outlives the replica's process: one that starts
//! again goes on from there, unless it failed.

use std::cell::RefCell;
use std::io;
use std::path::{Path, PathBuf};

use oleaph_codec::{DecodeError, Reader};
use oleaph_levels::Release;
use oleaph_shard::{Mark, ShardState, ShardStateOn, Taken, Unheld};
use oleaph_storage::{Medium as _, Paged, PagedError, Pages};
use oleaph_wal::disk;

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
    /// Which release goes on from the state.
    release: Release,
    /// The state, once its head is in, with the snapshot's meta.
    state: Option<(T, Taking)>,
    /// Bytes put in since the last checkpoint.
    unsaved: u64,
}

/// The state being put in pages, as [`ShardStateOn::cut`] takes it.
#[derive(Debug)]
struct Taking(ShardStateOn<Paged>);

impl AsMut<ShardStateOn<Paged>> for Taking {
    fn as_mut(&mut self) -> &mut ShardStateOn<Paged> {
        &mut self.0
    }
}

/// What the snapshot says that the pages in `dir` were last checkpointed of:
/// `None` when they never were, do not open, or `release` cannot go on from
/// them.
pub(crate) fn left_in<T: Meta>(dir: &Path, release: Release) -> Option<T> {
    if !Pages::is_checkpointed_at(dir) {
        return None;
    }
    let keys = Paged::fill(dir).ok()?;
    T::read(release, &mut Reader::new(keys.checkpointed()?)).ok()
}

impl<T: Meta + Clone> Staging<T> {
    /// The pages in `dir` as they were last checkpointed, with some of a
    /// snapshot in that `fits`; empty ones if it does not, or they do not open.
    ///
    /// # Errors
    ///
    /// When pages that are not gone on with cannot be removed.
    pub(crate) fn resume(
        dir: PathBuf,
        release: Release,
        fits: impl FnOnce(&T) -> bool,
    ) -> Result<Self> {
        let Some(meta) = left_in(&dir, release).filter(fits) else {
            return Self::open(dir, release);
        };
        let opened = Paged::fill(&dir).map_err(Error::Medium).and_then(|keys| {
            let none = (meta, ShardState::default());
            ShardStateOn::open(
                keys,
                none,
                |reader: &mut Reader<'_>| T::read(release, reader),
                |_, _| true,
            )
            .map_err(Error::from)
        });
        let Ok((kept, state, _)) = opened else {
            return Self::open(dir, release);
        };
        Ok(Self {
            dir,
            release,
            state: Some((kept, Taking(state))),
            unsaved: 0,
        })
    }

    /// New pages in `dir`, which go first if they are there.
    ///
    /// # Errors
    ///
    /// When `dir` cannot be removed.
    pub(crate) fn open(dir: PathBuf, release: Release) -> Result<Self> {
        disk::clear_dir(&dir)?;
        Ok(Self {
            dir,
            release,
            state: None,
            unsaved: 0,
        })
    }

    /// Whether a head is in, and maybe some of what follows it.
    pub(crate) const fn has_begun(&self) -> bool {
        self.state.is_some()
    }

    /// Puts in the head of the snapshot that `meta` names, before all else of
    /// it: over the keys that are in, if some of an older snapshot are.
    ///
    /// # Errors
    ///
    /// When the head does not decode, or the pages fail.
    pub(crate) fn begin(&mut self, meta: T, head: &[u8]) -> Result<()> {
        let state = if let Some((_, Taking(older))) = self.state.take() {
            older.under(head).map_err(damaged)?
        } else {
            let fresh = ShardState::assemble([head]).map_err(damaged)?;
            let keys = Paged::fill(&self.dir).map_err(Error::Medium)?;
            let read = |reader: &mut Reader<'_>| T::read(self.release, reader);
            let opened = ShardStateOn::open(keys, (meta.clone(), fresh), read, |_, _| false);
            opened.map_err(Error::from)?.1
        };
        self.state = Some((meta, Taking(state)));
        Ok(())
    }

    /// Puts in `chunk`, which lies between two marks, in place of what does.
    /// Checkpoints the pages every [`SAVE_EVERY`] bytes.
    ///
    /// # Errors
    ///
    /// When no head is in, the chunk does not decode or lies elsewhere, or the
    /// pages fail.
    pub(crate) fn put(&mut self, between: (&Mark, &Mark), chunk: &[u8]) -> Result<()> {
        self.headed()?
            .put_chunk(between, chunk)
            .map_err(Error::Medium)?
            .map_err(damaged)?;
        let length = u64::try_from(chunk.len()).unwrap_or(u64::MAX);
        self.unsaved = self.unsaved.saturating_add(length);
        if self.unsaved >= SAVE_EVERY {
            self.save()?;
        }
        Ok(())
    }

    /// Removes what lies after `after` up to `until`, or to the end.
    ///
    /// # Errors
    ///
    /// When no head is in, or the pages fail.
    pub(crate) fn clear(&mut self, after: &Mark, until: Option<&Mark>) -> Result<()> {
        let state = self.headed()?;
        state.clear(after, until).map_err(Error::Medium)
    }

    /// The first chunk after `after` of what is in, if it ends at `until` or
    /// before.
    ///
    /// # Errors
    ///
    /// When the pages fail.
    pub(crate) fn first(
        &self,
        after: &Mark,
        until: Option<&Mark>,
    ) -> io::Result<Option<(Vec<u8>, Mark)>> {
        let Some((_, Taking(state))) = &self.state else {
            return Ok(None);
        };
        state.chunk_in(Some(after), until)
    }

    /// Lets the pages go for good.
    ///
    /// # Errors
    ///
    /// When they cannot be removed.
    pub(crate) fn discard(self) -> io::Result<()> {
        drop(self.state);
        disk::clear_dir(&self.dir)
    }

    /// The pages made whole: checkpointed as of the snapshot, with its
    /// meta, then let go.
    ///
    /// # Errors
    ///
    /// When no head was put in, or the pages fail.
    pub(crate) fn finish(mut self) -> Result<Staged> {
        self.save()?;
        drop(self.state);
        Ok(Staged::new(self.dir))
    }

    /// The state, once its head is in.
    fn headed(&mut self) -> Result<&mut ShardStateOn<Paged>> {
        let state = self.state.as_mut();
        let state = state.map(|(_, Taking(state))| state);
        state.ok_or_else(|| damaged(DecodeError::Truncated))
    }

    /// Checkpoints the pages with the snapshot's meta.
    fn save(&mut self) -> Result<()> {
        let Some((meta, state)) = &mut self.state else {
            return Err(damaged(DecodeError::Truncated));
        };
        let cell = RefCell::new(state);
        let taken = ShardStateOn::cut(
            || cell.borrow_mut(),
            |_| {
                let mut prefix = Vec::new();
                meta.put(&mut prefix);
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
    use std::collections::BTreeMap;

    use oleaph_cft::{Index, Members};
    use oleaph_levels::{Course, Release, Step};
    use oleaph_shard::ShardState;
    use oleaph_storage::{Command, Version, WriteBatch};

    use super::{Staging, left_in};
    use crate::replica::cft::machine::Held;
    use crate::types::NodeId;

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
        let chunks = state
            .chunks_after(None)
            .collect::<std::io::Result<Vec<_>>>()
            .unwrap();
        assert!(chunks.len() > 2, "several chunks");
        let mut staging = Staging::open(dir.clone(), Release::OURS).unwrap();
        staging.begin(Held::default(), &chunks[0].0).unwrap();
        for ends in chunks.windows(2) {
            let [(_, after), (chunk, end)] = ends else {
                panic!("two")
            };
            staging.put((after, end), chunk).unwrap();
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

    /// A release starts anew rather than go on with an image of a level that
    /// it does not know.
    #[test]
    fn what_is_left_is_of_use_only_to_a_release_that_knows_its_level() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("pages.new");
        let raised = Course::first(Release::OURS).then(Step::Raise).unwrap();
        let next = Release::of(raised.level());
        let members = Members::new([NodeId::new(1)].into(), [].into());
        let held = Held::founding(raised, Index::new(3), members, BTreeMap::new());
        let chunks = ShardState::default()
            .chunks_after(None)
            .collect::<std::io::Result<Vec<_>>>()
            .unwrap();
        let mut staging = Staging::open(dir.clone(), next).unwrap();
        staging.begin(held.clone(), &chunks[0].0).unwrap();
        let _staged = staging.finish().unwrap();
        assert_eq!(left_in(&dir, next), Some(held));
        assert_eq!(left_in::<Held>(&dir, Release::OURS), None);
        assert!(
            Staging::<Held>::resume(dir.clone(), next, |_| true)
                .unwrap()
                .has_begun()
        );
        assert!(
            !Staging::<Held>::resume(dir.clone(), Release::OURS, |_| true)
                .unwrap()
                .has_begun()
        );
        assert_eq!(left_in::<Held>(&dir, next), None, "it is gone");
    }
}
