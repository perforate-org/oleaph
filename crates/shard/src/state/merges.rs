//! What keeps the files of a state's pages few: merges, which are written
//! while entries go on applying and checkpoints are taken.

use std::ops::DerefMut;

use oleaph_graph::{Checkpointed, Partitions, StoredError};
use oleaph_storage::{Checkpoints, Merged, PagesError};

use super::Unheld;

/// How many pages of its graph are told where a new checkpoint has them while
/// the state is held: that takes a fraction of a millisecond.
const REST_STEP: usize = 4096;

/// A state that may keep its pages in files.
pub(super) trait Paged {
    /// The checkpoints of its pages, if it does.
    fn checkpoints(&mut self) -> Option<Checkpoints<'_>>;

    /// Its graph, whose pages are of those too.
    fn keyed_pages(&mut self) -> &mut Partitions;
}

/// What [`ShardStateOn::merged`](super::ShardStateOn::merged) does.
///
/// # Errors
///
/// As that.
pub(super) fn merged<S: Paged, G>(mut lock: impl FnMut() -> G, merged: Merged) -> Result<(), Unheld>
where
    G: DerefMut,
    G::Target: AsMut<S>,
{
    let of_graph = matches!(merged, Merged::Graph(_));
    let folding = checkpoints::<S, _, _>(&mut lock, |now| now.folding(merged))?;
    let folded = folding.write()?;
    let told = checkpoints::<S, _, _>(&mut lock, |now| Ok((now.folded(folded)?, now.resting())));
    let (unlisted, resting) = told?;
    unlisted.remove()?;
    if of_graph {
        rest::<S, _>(&mut lock, resting)?;
    }
    Ok(())
}

/// Has the pages of its graph be found in the files `resting` holds open,
/// a few at a time under the lock.
///
/// # Errors
///
/// When the graph does not open again.
pub(super) fn rest<S: Paged, G>(
    lock: &mut impl FnMut() -> G,
    mut resting: Checkpointed,
) -> Result<(), Unheld>
where
    G: DerefMut,
    G::Target: AsMut<S>,
{
    while resting
        .rest_some(lock().as_mut().keyed_pages(), REST_STEP)?
        .is_continue()
    {}
    Ok(())
}

/// Tells the checkpoints of its pages something, under the lock alone.
///
/// # Errors
///
/// When it has none any more, or `tell` fails.
pub(super) fn checkpoints<S: Paged, G, T>(
    lock: &mut impl FnMut() -> G,
    tell: impl FnOnce(&mut Checkpoints<'_>) -> Result<T, StoredError>,
) -> Result<T, Unheld>
where
    G: DerefMut,
    G::Target: AsMut<S>,
{
    let mut guard = lock();
    let mut checkpoints = guard.as_mut().checkpoints().ok_or(PagesError::Stale)?;
    Ok(tell(&mut checkpoints)?)
}
