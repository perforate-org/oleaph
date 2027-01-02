//! A checkpoint, and its pages held open.

use super::Files;
use crate::page::{Page, ZEROS};
use crate::{PageId, PagesError};

/// A checkpoint: the space as it was frozen, with its owner's bytes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Checkpoint {
    seq: u64,
    meta: Vec<u8>,
}

impl Checkpoint {
    /// The one numbered `seq`, with its owner's bytes `meta`.
    pub(super) const fn new(seq: u64, meta: Vec<u8>) -> Self {
        Self { seq, meta }
    }

    /// The same, with the owner's bytes `meta`.
    pub(super) fn with(self, meta: Vec<u8>) -> Self {
        Self { meta, ..self }
    }

    /// How many checkpoints were installed before it and it: 0 for an
    /// empty space that was never checkpointed.
    #[must_use]
    pub const fn seq(&self) -> u64 {
        self.seq
    }

    /// The owner's bytes, as they were given to [`Pages::freeze`](crate::Pages::freeze).
    #[must_use]
    pub fn meta(&self) -> &[u8] {
        &self.meta
    }
}

/// A checkpoint's pages, held open: see [`Pages::pinned`](crate::Pages::pinned).
#[derive(Debug, Clone)]
pub struct Pinned(Files);

impl Pinned {
    /// Those of `files`, which their checkpoint keeps open.
    pub(super) fn of(files: &Files) -> Self {
        Self(files.clone())
    }

    /// The checkpoint they are.
    #[must_use]
    pub const fn checkpoint(&self) -> &Checkpoint {
        &self.0.checkpoint
    }

    /// Has the system read the pages `ids` while the caller goes on, as
    /// [`Pages::foretell`](crate::Pages::foretell) does.
    pub fn foretell(&self, ids: impl IntoIterator<Item = PageId>) -> u64 {
        self.0.foretell(ids.into_iter())
    }

    /// Page `id` as the checkpoint holds it: zeros when it never wrote it.
    ///
    /// # Errors
    ///
    /// When a file cannot be read, or the page in it is damaged.
    pub fn read(&self, id: PageId) -> Result<Page<'static>, PagesError> {
        let page = self.0.read(id)?;
        Ok(page.map_or_else(|| Page::lent(&ZEROS), Page::shared))
    }
}
