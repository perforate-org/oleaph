//! A state that is being taken, between when it was held and when it is written.

use std::io;

use oleaph_codec::DecodeError;
use oleaph_graph::{Partitions, StoredError};
use oleaph_storage::{Freezing, KvStateOn, Medium, PagesError, Refresh, TreeError};

use super::cursor::Cursor;

/// Why a state was not cut while entries went on applying: see
/// [`ShardStateOn::cut`](super::ShardStateOn::cut).
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unheld {
    /// A key, value or lock is too long for its prefix.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// The pages the keys are kept in were not checkpointed.
    #[error(transparent)]
    Pages(#[from] PagesError),
    /// Their checkpoint cannot be read.
    #[error(transparent)]
    Tree(#[from] TreeError),
    /// Their checkpoint's meta does not decode.
    #[error(transparent)]
    Damaged(#[from] DecodeError),
    /// The graph kept beside them was not checkpointed.
    #[error(transparent)]
    Graph(#[from] StoredError),
}

impl Unheld {
    /// Whether what was written is not of the state's files any more, as
    /// another state took its place.
    #[must_use]
    pub const fn is_stale(&self) -> bool {
        matches!(
            self,
            Self::Pages(PagesError::Stale) | Self::Graph(StoredError::Pages(PagesError::Stale))
        )
    }
}

/// A state that is being taken: see
/// [`ShardStateOn::begin_cut`](super::ShardStateOn::begin_cut).
#[derive(Debug)]
pub struct Begun {
    start: Start,
    /// The most chunks it is cut into.
    most: u64,
}

impl Begun {
    /// Begun with `start`, and cut into at most `most` chunks.
    pub(super) const fn new(start: Start, most: u64) -> Self {
        Self { start, most }
    }

    /// How it began, and the most chunks it is cut into.
    pub(super) fn into_parts(self) -> (Start, u64) {
        (self.start, self.most)
    }
}

/// How taking a state began: see [`ShardStateOn::cut`](super::ShardStateOn::cut).
#[derive(Debug)]
pub(super) enum Start {
    /// Kept in pages, to be checkpointed: as it was when it was taken.
    Paged(PagedKeys, Box<BesideKeys>),
    /// Held in memory, to be cut.
    Held(Box<Cursor>),
}

/// How the keys of a state get into a checkpoint of its pages.
#[derive(Debug)]
pub(super) enum PagedKeys {
    /// The pages hold them, and are set aside.
    Frozen(Box<Freezing>),
    /// They go into the pages first, while they go on changing in memory.
    Refreshing(Box<Refresh>),
}

/// What a checkpoint of the pages of a state holds besides its keys.
#[derive(Debug)]
pub(super) struct BesideKeys {
    meta: Vec<u8>,
    /// The head chunk, with which the meta ends.
    head: Vec<u8>,
    graph: Partitions,
}

impl BesideKeys {
    /// The checkpoint's `meta`, which ends with the chunk `head`, and `graph`.
    pub(super) const fn new(meta: Vec<u8>, head: Vec<u8>, graph: Partitions) -> Self {
        Self { meta, head, graph }
    }

    /// Sets the pages of `kv` aside, to be written with this.
    ///
    /// # Errors
    ///
    /// [`PagesError::Stale`] when it has none, or the last ones frozen were
    /// never made the newest; or when the graph cannot be stored.
    pub(super) fn freeze<M: Medium>(&self, kv: &mut KvStateOn<M>) -> Result<Freezing, Unheld> {
        let mut checkpoints = kv.checkpoints().ok_or(PagesError::Stale)?;
        let freezing = checkpoints.freeze(self.meta.clone(), &self.graph)?;
        Ok(freezing.ok_or(PagesError::Stale)?)
    }

    /// The head chunk, and the graph.
    pub(super) fn into_state(self) -> (Vec<u8>, Partitions) {
        (self.head, self.graph)
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use oleaph_graph::StoredError;
    use oleaph_storage::PagesError;

    use super::Unheld;

    #[test]
    fn what_was_written_is_stale_of_keys_or_of_a_graph() {
        assert!(Unheld::from(PagesError::Stale).is_stale());
        assert!(Unheld::from(StoredError::Pages(PagesError::Stale)).is_stale());
        assert!(!Unheld::from(PagesError::Taken).is_stale());
        assert!(!Unheld::from(io::Error::other("it is full")).is_stale());
    }
}
