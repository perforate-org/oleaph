//! The files a checkpoint and a merge write, on any thread, while the space
//! goes on.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::mem;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use oleaph_wal::disk;

use super::{Checkpoint, Delta, Files, Numbered, TEMPORARY, base_name, listing, overlay_name};
use crate::layer::{Base, Overlay};
use crate::page::Bytes;
use crate::{PAGE, PageId, PagesError};

/// The pages a freeze set aside, to be written as an overlay.
#[derive(Debug)]
#[must_use = "the frozen pages are kept in memory until they are written and installed"]
pub struct Freezing {
    dir: PathBuf,
    number: u64,
    /// Newest first.
    layers: Vec<Arc<Delta>>,
    /// The files the space goes by, where the disk may name others.
    anew: Option<Files>,
    checkpoint: Checkpoint,
}

impl Freezing {
    /// `layers`, newest first, to be written in the directory `into` as the
    /// overlay of that number, which makes `checkpoint`: after the list of
    /// the files `anew`, if there are some.
    pub(super) fn new(
        (dir, number): (PathBuf, u64),
        layers: Vec<Arc<Delta>>,
        anew: Option<Files>,
        checkpoint: Checkpoint,
    ) -> Self {
        Self {
            dir,
            number,
            layers,
            anew,
            checkpoint,
        }
    }

    /// Writes the overlay, durably: on any thread, while the space goes
    /// on.
    ///
    /// # Errors
    ///
    /// When the file cannot be written.
    pub fn write(mut self) -> Result<Written, PagesError> {
        let layers = mem::take(&mut self.layers);
        let layers = layers.iter().rev();
        let changed: BTreeMap<PageId, &Bytes> = layers
            .flat_map(|layer| layer.iter())
            .map(|(page, bytes)| (page, &**bytes))
            .collect();
        self.overlay(changed.iter().map(|(page, bytes)| (*page, **bytes)))
    }

    /// As [`Freezing::write`], but of `pages`, ascending, and with `meta`: for
    /// an owner that keeps the pages it changes itself, and writes none to the
    /// space.
    ///
    /// # Errors
    ///
    /// As [`Freezing::write`].
    pub fn write_of(
        mut self,
        meta: Vec<u8>,
        pages: impl Iterator<Item = (PageId, [u8; PAGE])> + Clone,
    ) -> Result<Written, PagesError> {
        self.checkpoint = self.checkpoint.with(meta);
        self.overlay(pages)
    }

    /// Writes the overlay of `pages`, after the list of the present files where
    /// the disk may hold another.
    fn overlay(
        self,
        pages: impl Iterator<Item = (PageId, Bytes)> + Clone,
    ) -> Result<Written, PagesError> {
        self.list_anew()?;
        let path = self.dir.join(overlay_name(self.number));
        write_file(&self.dir, &path, |file| Overlay::write(file, pages))?;
        let file = Overlay::open(&path)?;
        Ok(Written {
            overlay: Arc::new(Numbered {
                number: self.number,
                file,
            }),
            checkpoint: self.checkpoint,
        })
    }

    /// Has the disk list the files that the space goes by, where a list that
    /// was not told back may have named others.
    fn list_anew(&self) -> Result<(), PagesError> {
        let Some(files) = &self.anew else {
            return Ok(());
        };
        if files.checkpoint.seq() > 0 {
            listing::replace(&self.dir, &files.encode()?)?;
        } else if listing::is_in(&self.dir) {
            // It never was checkpointed, so no list names its files.
            listing::remove(&self.dir)?;
        }
        Ok(())
    }
}

/// An overlay written, to be installed.
#[derive(Debug)]
#[must_use = "an overlay counts only once it is installed"]
pub struct Written {
    overlay: Arc<Numbered<Overlay>>,
    checkpoint: Checkpoint,
}

impl Written {
    /// The overlay, and the checkpoint it makes.
    pub(super) fn into_parts(self) -> (Arc<Numbered<Overlay>>, Checkpoint) {
        (self.overlay, self.checkpoint)
    }
}

/// Overlays to merge, with each other or with the base.
#[derive(Debug)]
#[must_use = "a merge does nothing until it is written and installed"]
pub struct Merging {
    dir: PathBuf,
    number: u64,
    into: Into,
    /// Oldest first.
    overlays: Vec<Arc<Numbered<Overlay>>>,
}

/// What a merge writes.
#[derive(Debug)]
pub(super) enum Into {
    /// A new base, of this one and the overlays.
    Base(Option<Arc<Numbered<Base>>>),
    /// One overlay, of the overlays.
    Overlay,
}

impl Merging {
    /// `overlays`, oldest first, to be merged `into` the file of that number in
    /// the directory.
    pub(super) fn new(
        (dir, number): (PathBuf, u64),
        into: Into,
        overlays: Vec<Arc<Numbered<Overlay>>>,
    ) -> Self {
        Self {
            dir,
            number,
            into,
            overlays,
        }
    }

    /// Writes the new file, durably: on any thread, while the space goes
    /// on.
    ///
    /// # Errors
    ///
    /// When a file cannot be read or written.
    pub fn write(self) -> Result<Merged, PagesError> {
        let folded = self.overlays.iter().map(|overlay| overlay.number).collect();
        let made = match &self.into {
            Into::Base(base) => {
                let path = self.dir.join(base_name(self.number));
                let base_end = base.as_ref().map_or(0, |base| base.file.count());
                let count = self
                    .overlays
                    .iter()
                    .map(|overlay| overlay.file.end())
                    .fold(base_end, u64::max);
                let layers: Vec<&Overlay> =
                    self.overlays.iter().map(|overlay| &overlay.file).collect();
                let held = base.as_ref().map(|base| &base.file);
                write_file(&self.dir, &path, |file| {
                    Base::fold(file, count, held, &layers)
                })?;
                Made::Base(Arc::new(Numbered {
                    number: self.number,
                    file: Base::open(&path)?,
                }))
            }
            Into::Overlay => {
                let path = self.dir.join(overlay_name(self.number));
                let squashed: Vec<&Overlay> =
                    self.overlays.iter().map(|overlay| &overlay.file).collect();
                write_file(&self.dir, &path, |file| Overlay::squash(file, &squashed))?;
                Made::Overlay(Arc::new(Numbered {
                    number: self.number,
                    file: Overlay::open(&path)?,
                }))
            }
        };
        Ok(Merged { made, folded })
    }
}

/// A merge written, to be installed.
#[derive(Debug)]
#[must_use = "a merge counts only once it is installed"]
pub struct Merged {
    made: Made,
    /// The overlays it merged, oldest first.
    folded: Vec<u64>,
}

impl Merged {
    /// The file it made, and the numbers of those it merged, oldest first.
    pub(super) fn into_parts(self) -> (Made, Vec<u64>) {
        (self.made, self.folded)
    }
}

/// The file a merge wrote.
#[derive(Debug)]
pub(super) enum Made {
    /// A new base, in the place of the base and the overlays it folded.
    Base(Arc<Numbered<Base>>),
    /// An overlay, in the place of those it merged.
    Overlay(Arc<Numbered<Overlay>>),
}

/// Writes the file at `path` in `dir` whole, durably, as `fill` writes it.
fn write_file(
    dir: &Path,
    path: &Path,
    fill: impl FnOnce(&mut fs::File) -> Result<(), PagesError>,
) -> Result<(), PagesError> {
    disk::replace(dir, path, TEMPORARY, |file| {
        fill(file).map_err(|error| match error {
            PagesError::Io(error) => error,
            // Carried through the file system's error, and back.
            other @ (PagesError::Current(_)
            | PagesError::Header { .. }
            | PagesError::Damaged { .. }
            | PagesError::Stale
            | PagesError::Unmatched { .. }
            | PagesError::Taken) => io::Error::other(other),
        })
    })
    .map_err(|error| {
        error
            .downcast::<PagesError>()
            .unwrap_or_else(PagesError::Io)
    })
}
