//! The upkeep of a replica's pages: merges of their files, which go on beside
//! its checkpoints, since one of a large shard takes long.

use std::io;
use std::sync::Arc;

use oleaph_cft::{Kept, Upkeep};
use oleaph_shard::ShardStateOn;
use oleaph_storage::{Merging, PagesError};

use super::ShardMachine;
use crate::error::Error;

/// A merge of some files of a machine's pages.
#[derive(Debug)]
pub(super) struct Merge {
    of: ShardMachine,
    merging: Merging,
}

impl Merge {
    /// `merging`, which is of the pages of `of`.
    pub(super) const fn new(of: ShardMachine, merging: Merging) -> Self {
        Self { of, merging }
    }
}

impl Upkeep for Merge {
    fn run(self: Box<Self>, goes_on: &dyn Fn() -> io::Result<()>) -> io::Result<Kept> {
        let Self { of, merging } = *self;
        let merged = match merging.write_while(goes_on) {
            Ok(merged) => merged,
            // A leader's state came with pages of its own: the files are still
            // open, but the directory was not there for the new one.
            Err(PagesError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Kept::Moot);
            }
            Err(error) => return Err(Error::from(error).into_io()),
        };
        // No checkpoint is written, nor the directory another's, meanwhile.
        let checkpointing = Arc::clone(&of.0.read().checkpointing);
        let _held = checkpointing.lock();
        match ShardStateOn::merged(|| of.0.write(), merged) {
            Ok(()) => Ok(Kept::Done),
            Err(error) if error.is_stale() => Ok(Kept::Moot),
            Err(error) => Err(Error::from(error).into_io()),
        }
    }
}
