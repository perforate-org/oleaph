//! The upkeep of a replica's pages: merges of their files, which go on beside
//! its checkpoints, since one of a large shard takes long.

use std::io;

use oleaph_cft::{Kept, Upkeep};
use oleaph_shard::Unheld;
use oleaph_storage::{Merged, Merging, PagesError};

use crate::error::Error;

/// A merge of some files of a machine's pages, which `install` puts in their
/// place.
pub(super) struct Merge<I> {
    merging: Merging,
    install: I,
}

impl<I> Merge<I> {
    pub(super) const fn new(merging: Merging, install: I) -> Self {
        Self { merging, install }
    }
}

impl<I: FnOnce(Merged) -> Result<(), Unheld> + Send> Upkeep for Merge<I> {
    fn run(self: Box<Self>, goes_on: &dyn Fn() -> io::Result<()>) -> io::Result<Kept> {
        let Self { merging, install } = *self;
        let merged = match merging.write_while(goes_on) {
            Ok(merged) => merged,
            // A leader's state came with pages of its own: the files are still
            // open, but the directory was not there for the new one.
            Err(PagesError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Kept::Moot);
            }
            Err(error) => return Err(Error::from(error).into_io()),
        };
        match install(merged) {
            Ok(()) => Ok(Kept::Done),
            Err(error) if error.is_stale() => Ok(Kept::Moot),
            Err(error) => Err(Error::from(error).into_io()),
        }
    }
}
