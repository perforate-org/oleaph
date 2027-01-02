//! What keeps the files of a state's pages few: merges, which are written
//! while entries go on applying and checkpoints are taken.

use std::ops::DerefMut;

use oleaph_graph::{Checkpointed, StoredError};
use oleaph_storage::{Checkpoints, Medium, Merged, Merging, PagesError};

use super::{ShardStateOn, Unheld};

/// How many pages of its graph are told where a new checkpoint has them while
/// the state is held: that takes a fraction of a millisecond.
const REST_STEP: usize = 4096;

impl<M: Medium> ShardStateOn<M> {
    /// The next merge of the files of its pages, if enough piled up: it is
    /// written on any thread, without a lock on the state, and then
    /// [put in place](Self::merged). Several may be under way.
    pub fn merging(&mut self) -> Option<Merging> {
        self.kv.checkpoints()?.merging()
    }

    /// How far its merges are behind: see
    /// [`Pages::strain`](oleaph_storage::Checkpoints::strain).
    pub fn strain(&mut self) -> u32 {
        let checkpoints = self.kv.checkpoints();
        checkpoints.map_or(0, |checkpoints| checkpoints.strain())
    }

    /// Puts what was `merged` in the place of the files it was merged of. No
    /// checkpoint is taken meanwhile. The lock that `lock` takes is held for
    /// what is told the state alone, and never while a file is written.
    ///
    /// # Errors
    ///
    /// [`PagesError::Stale`] when those are not the state's files any more; or
    /// when a file cannot be written, or its graph does not open again.
    pub fn merged<G>(mut lock: impl FnMut() -> G, merged: Merged) -> Result<(), Unheld>
    where
        G: DerefMut,
        G::Target: AsMut<Self>,
    {
        let of_graph = matches!(merged, Merged::Graph(_));
        let folding = Self::checkpoints(&mut lock, |now| now.folding(merged))?;
        let folded = folding.write()?;
        let told = Self::checkpoints(&mut lock, |now| Ok((now.folded(folded)?, now.resting())));
        let (unlisted, resting) = told?;
        unlisted.remove()?;
        if of_graph {
            Self::rest(&mut lock, resting)?;
        }
        Ok(())
    }

    /// Has the pages of its graph be found in the files `resting` holds open,
    /// a few at a time under the lock.
    ///
    /// # Errors
    ///
    /// When the graph does not open again.
    pub(super) fn rest<G>(
        lock: &mut impl FnMut() -> G,
        mut resting: Checkpointed,
    ) -> Result<(), Unheld>
    where
        G: DerefMut,
        G::Target: AsMut<Self>,
    {
        while resting
            .rest_some(&mut lock().as_mut().graph, REST_STEP)?
            .is_continue()
        {}
        Ok(())
    }

    /// Tells the checkpoints of its pages something, under the lock alone.
    ///
    /// # Errors
    ///
    /// When it has none any more, or `tell` fails.
    pub(super) fn checkpoints<G, T>(
        lock: &mut impl FnMut() -> G,
        tell: impl FnOnce(&mut Checkpoints<'_>) -> Result<T, StoredError>,
    ) -> Result<T, Unheld>
    where
        G: DerefMut,
        G::Target: AsMut<Self>,
    {
        let mut guard = lock();
        let mut checkpoints = guard.as_mut().kv.checkpoints().ok_or(PagesError::Stale)?;
        Ok(tell(&mut checkpoints)?)
    }
}
