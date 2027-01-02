//! The files a checkpoint and a merge write, on any thread, while the space
//! goes on.

use std::collections::BTreeMap;
use std::io;
use std::mem;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use oleaph_wal::disk::{self, GoesOn};

use super::claims::Run;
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

/// Overlays to merge, with each other or with the base. While it is there, no
/// other merge is of them.
#[derive(Debug)]
#[must_use = "a merge does nothing until it is written and installed"]
pub struct Merging {
    dir: PathBuf,
    number: u64,
    into: Into,
    overlays: Arc<Run>,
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
    /// `overlays` to be merged `into` the file of that number in the
    /// directory.
    pub(super) fn new((dir, number): (PathBuf, u64), into: Into, overlays: Arc<Run>) -> Self {
        Self {
            dir,
            number,
            into,
            overlays,
        }
    }

    /// Writes the new file: on any thread, while the space goes on.
    ///
    /// # Errors
    ///
    /// When a file cannot be read or written.
    pub fn write(self) -> Result<Merged, PagesError> {
        self.write_while(&|| Ok(()))
    }

    /// As [`Merging::write`], but only while it `goes_on`: to write a large
    /// base takes long.
    ///
    /// # Errors
    ///
    /// As [`Merging::write`], and that of `goes_on`.
    pub fn write_while(self, goes_on: GoesOn<'_>) -> Result<Merged, PagesError> {
        let overlays: Vec<&Overlay> = self.overlays.files().collect();
        let (made, place) = match &self.into {
            Into::Base(base) => {
                let held = base.as_ref().map(|base| &base.file);
                let ends = overlays.iter().map(|overlay| overlay.end());
                let count = ends.fold(held.map_or(0, Base::count), u64::max);
                let path = self.dir.join(base_name(self.number));
                let draft = self.draft(goes_on, |file| Base::fold(file, count, held, &overlays))?;
                let file = Base::open(draft.path())?.placed(path.clone());
                let number = self.number;
                (
                    Made::Base(Arc::new(Numbered { number, file })),
                    (draft, path),
                )
            }
            Into::Overlay => {
                let path = self.dir.join(overlay_name(self.number));
                let draft = self.draft(goes_on, |file| Overlay::squash(file, &overlays))?;
                let file = Overlay::open(draft.path())?.placed(path.clone());
                let number = self.number;
                let made = Made::Overlay(Arc::new(Numbered { number, file }));
                (made, (draft, path))
            }
        };
        Ok(Merged {
            made,
            place,
            overlays: self.overlays,
        })
    }

    /// The new file as `fill` writes it, which goes in its place once it is
    /// installed: the directory may be another space's by then.
    fn draft(
        &self,
        goes_on: GoesOn<'_>,
        fill: impl FnOnce(&mut disk::Sheet<'_>) -> Result<(), PagesError>,
    ) -> Result<disk::Draft, PagesError> {
        let whole = disk::Draft::write_while(goes_on, (&self.dir, TEMPORARY), |file| {
            fill(file).map_err(carried)
        });
        whole.map_err(brought)
    }
}

/// A merge written, to be installed.
#[derive(Debug)]
#[must_use = "a merge counts only once it is installed"]
pub struct Merged {
    made: Made,
    /// The file, and where it goes.
    place: (disk::Draft, PathBuf),
    /// Those it merged.
    overlays: Arc<Run>,
}

impl Merged {
    /// The file it made, where that goes, and the overlays it merged.
    pub(super) fn into_parts(self) -> (Made, (disk::Draft, PathBuf), Arc<Run>) {
        (self.made, self.place, self.overlays)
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
    fill: impl FnOnce(&mut disk::Sheet<'_>) -> Result<(), PagesError>,
) -> Result<(), PagesError> {
    disk::replace(dir, path, TEMPORARY, |file| fill(file).map_err(carried)).map_err(brought)
}

/// `error` as the file system's, to be [brought](brought) back.
fn carried(error: PagesError) -> io::Error {
    match error {
        PagesError::Io(error) => error,
        other @ (PagesError::Current(_)
        | PagesError::Header { .. }
        | PagesError::Damaged { .. }
        | PagesError::Stale
        | PagesError::Unmatched { .. }
        | PagesError::Taken) => io::Error::other(other),
    }
}

/// The error that the file system's carried, or that one.
fn brought(error: io::Error) -> PagesError {
    error
        .downcast::<PagesError>()
        .unwrap_or_else(PagesError::Io)
}
