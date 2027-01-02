//! Where a replica keeps its shard's keys: in memory, or in pages on
//! disk, which it checkpoints with each snapshot it takes, as of the
//! snapshot's entry, as [`ShardStateOn::cut`] does.

use std::path::Path;
use std::sync::mpsc::SyncSender;

use oleaph_shard::{Shard, ShardId, ShardState, ShardStateOn, SpaceId};
use oleaph_storage::{
    AnyMedium, Budget, Entered, HistoryLimit, KvState, Layering, Paged, PagedError, Restrata,
    Returning, Room, Spans, Stretch,
};

use crate::error::{Error, Result};
use crate::layout::Home;

/// Moves `state`'s keys, kept at `home`, a step towards keeping the keys
/// of the spans `paged` in pages alone and of the rest as many in memory as
/// `room` holds: see [`ShardStateOn::restrata`]; only the spans' keys in the
/// shard's span count. A state in memory alone is given pages to put them
/// in, the first time some go into pages.
pub(crate) fn restrata(
    state: &mut ShardStateOn<AnyMedium>,
    home: &Home,
    (paged, room): (&Spans, Room),
) -> Result<Restrata> {
    // Only the spans' keys in the shard count: a replica given none stays
    // as it is.
    let clipped = paged.within(state.shard().keys());
    let layering = || Layering::new(&clipped, Budget::STEP).within(room);
    let step = state.restrata(layering()).map_err(Error::Medium)?;
    if step != Restrata::Unpaged {
        return Ok(step);
    }
    let dir = home.fresh_pages()?;
    let given = layering().with_pages(Paged::open(&dir).map_err(Error::Medium)?);
    state.restrata(given).map_err(Error::Medium)
}

/// The keys of `state` that memory is to hold next, to read without a lock on
/// it: see [`restrata`], which reads them under one.
pub(crate) fn returning(
    state: &mut ShardStateOn<AnyMedium>,
    (paged, room): (&Spans, Room),
) -> Option<Returning> {
    let clipped = paged.within(state.shard().keys());
    state.returning(Layering::new(&clipped, Budget::APART).within(room))
}

/// Some keys on their way into memory, or why they could not be read.
pub(crate) type ReadOut = std::result::Result<Stretch, PagedError>;

/// Hands on all of `returning` to `reads`, until they fail or nobody takes
/// them.
pub(crate) fn read_out(mut returning: Returning, reads: &SyncSender<ReadOut>) {
    while let Some(stretch) = returning.read(Budget::APART).transpose() {
        if reads.send(stretch).is_err() {
            break;
        }
    }
}

/// Has the memory of `state` hold `stretches`, until one is stale.
pub(crate) fn enter(
    state: &mut ShardStateOn<AnyMedium>,
    stretches: impl IntoIterator<Item = ReadOut>,
) -> Result<Entered> {
    for stretch in stretches {
        if state.enter(stretch.map_err(Error::Medium)?) == Entered::Stale {
            return Ok(Entered::Stale);
        }
    }
    Ok(Entered::Taken)
}

/// The whole of `shard`, empty: the state a replica starts from when it
/// holds none, before any entry.
pub(crate) fn empty(shard: ShardId) -> ShardState {
    founded(Shard::whole(SpaceId::DEFAULT, shard))
}

/// `shard` as it is founded, empty: what every replica of it, and a rewind
/// of its log, plays its entries on.
pub(crate) fn founded(shard: Shard) -> ShardState {
    ShardState::new(shard, KvState::default().limited(HistoryLimit::DEFAULT))
}

/// Where the replica at `home` keeps its keys: in its pages when it keeps
/// them in pages, else in memory.
///
/// # Errors
///
/// When the pages cannot be read.
pub(crate) fn keys_at(home: &Home) -> Result<AnyMedium> {
    let dir = home.pages();
    if !dir.is_dir() {
        return Ok(AnyMedium::default());
    }
    paged_at(&dir)
}

/// Keys kept in the pages in `dir`.
///
/// # Errors
///
/// When the pages cannot be read.
pub(crate) fn paged_at(dir: &Path) -> Result<AnyMedium> {
    Ok(AnyMedium::from(Paged::open(dir).map_err(Error::Medium)?))
}
