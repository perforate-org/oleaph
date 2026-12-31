//! Where a replica keeps its shard's keys: in memory, or in pages on
//! disk, which it checkpoints with each snapshot it takes, as of the
//! snapshot's entry, as [`ShardStateOn::cut`] does.

use std::path::Path;

use oleaph_shard::{Shard, ShardId, ShardState, ShardStateOn, SpaceId};
use oleaph_storage::{
    AnyMedium, Budget, HistoryLimit, KvState, Layering, Paged, Restrata, Room, Spans,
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
