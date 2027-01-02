//! What a change of a space's list of files goes through: it is told under
//! the lock its owner keeps on the space, written outside, and holds in
//! memory once it is told back.

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use oleaph_wal::disk;

use super::claims::Run;
use super::{CURRENT, Files, Frozen, TEMPORARY};
use crate::PagesError;

/// Whether `dir` holds a list of files.
pub(super) fn is_in(dir: &Path) -> bool {
    dir.join(CURRENT).is_file()
}

/// Removes the list of files that `dir` holds, durably.
pub(super) fn remove(dir: &Path) -> io::Result<()> {
    disk::remove_file(&dir.join(CURRENT))?;
    disk::sync_dir(dir)
}

/// What a list of files is made for.
#[derive(Debug)]
pub(super) enum Cause {
    /// It names the checkpoint last frozen.
    Checkpointed,
    /// It lets go of the one before a staged one.
    Settled,
    /// It names a file in the place of others.
    Merged(Merger),
}

/// What a merge changes of the files: no other is of those it takes the place
/// of until the list is told back.
#[derive(Debug)]
pub(super) struct Merger {
    overlays: Arc<Run>,
    /// The name of the base it is in the place of, if it is.
    base: Option<String>,
    /// The file, and where it goes.
    place: Option<(disk::Draft, PathBuf)>,
}

impl Merger {
    /// The file `place` says goes in the place of `overlays`, and of `base`.
    pub(super) const fn new(
        overlays: Arc<Run>,
        base: Option<String>,
        place: (disk::Draft, PathBuf),
    ) -> Self {
        Self {
            overlays,
            base,
            place: Some(place),
        }
    }

    /// Puts the file in its place, durably, before a list names it.
    fn place(&mut self, dir: &Path) -> io::Result<()> {
        let Some((draft, path)) = self.place.take() else {
            return Ok(());
        };
        drop(draft.place(&path)?);
        disk::sync_dir(dir)
    }

    /// The files to remove.
    fn replaced(&self) -> Vec<String> {
        self.overlays.names().chain(self.base.clone()).collect()
    }
}

/// Which list of files a space was told of last, told apart from those of
/// every other space.
#[derive(Debug, Clone, Default)]
pub(super) struct Told(Arc<()>);

impl PartialEq for Told {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// A list of a space's files, to be written: see [`Pages::installing`].
///
/// One is made at a time: the space takes back none that another came
/// before.
///
/// [`Pages::installing`]: crate::Pages::installing
#[derive(Debug)]
#[must_use = "a list of files names none until it is written and told back"]
pub struct Listing {
    dir: PathBuf,
    /// The bytes of the list.
    bytes: Vec<u8>,
    files: Files,
    cause: Cause,
    /// Which list of the space's it comes after.
    after: Told,
}

impl Listing {
    /// The list of `files` in `dir`, made for `cause` after the list `after`.
    ///
    /// # Errors
    ///
    /// When a number or a length does not fit the list.
    pub(super) fn new(
        dir: PathBuf,
        files: Files,
        cause: Cause,
        after: Told,
    ) -> Result<Self, PagesError> {
        Ok(Self {
            dir,
            bytes: files.encode()?,
            files,
            cause,
            after,
        })
    }

    /// Writes the list, durably: on any thread, while the space goes on.
    ///
    /// # Errors
    ///
    /// When it cannot be written: whether a crash finds it is not known
    /// then, until the space is [thawed](crate::Pages::thaw) and its next
    /// checkpoint written.
    pub fn write(mut self) -> Result<Listed, PagesError> {
        if let Cause::Merged(merger) = &mut self.cause {
            merger.place(&self.dir)?;
        }
        replace(&self.dir, &self.bytes)?;
        Ok(Listed(self))
    }
}

/// Puts a list of `bytes` in its place in `dir`, durably.
pub(super) fn replace(dir: &Path, bytes: &[u8]) -> Result<(), PagesError> {
    disk::replace(dir, &dir.join(CURRENT), TEMPORARY, |file| {
        file.write_all(bytes)
    })?;
    Ok(())
}

/// A list of files written, for the space to go by: see
/// [`Pages::listed`](crate::Pages::listed).
#[derive(Debug)]
#[must_use = "the space reads the files of the list before until it is told"]
pub struct Listed(Listing);

impl Listed {
    /// The files of the list, if none came between it and `told`; with them
    /// what it lets go of. `cleared` tells the pages a checkpoint holds now.
    ///
    /// # Errors
    ///
    /// [`PagesError::Stale`] when another came between.
    pub(super) fn after(
        self,
        told: &Told,
        cleared: impl FnOnce() -> Frozen,
    ) -> Result<(Files, Replaced), PagesError> {
        let Self(listing) = self;
        if listing.after != *told {
            return Err(PagesError::Stale);
        }
        let (names, frozen) = match listing.cause {
            Cause::Checkpointed => (Vec::new(), cleared()),
            Cause::Settled => (Vec::new(), Frozen::default()),
            Cause::Merged(merger) => (merger.replaced(), Frozen::default()),
        };
        let replaced = Replaced {
            dir: listing.dir,
            names,
            _frozen: frozen,
        };
        Ok((listing.files, replaced))
    }
}

/// What a space let go of as it was told of a list: the files it names no
/// more, and pages in memory that a file holds now.
#[derive(Debug)]
#[must_use = "the files stay until they are removed"]
pub struct Replaced {
    dir: PathBuf,
    names: Vec<String>,
    _frozen: Frozen,
}

impl Replaced {
    /// Removes them, on any thread: that takes longer the more there is.
    ///
    /// # Errors
    ///
    /// When a file cannot be removed: opening the space removes it.
    pub fn remove(self) -> Result<(), PagesError> {
        if self.names.is_empty() {
            return Ok(());
        }
        for name in &self.names {
            disk::remove_apart(&self.dir.join(name))?;
        }
        disk::sync_dir(&self.dir)?;
        Ok(())
    }
}
