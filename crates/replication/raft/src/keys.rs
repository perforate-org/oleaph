//! Where a replica keeps its shard's keys: in memory, or in pages on
//! disk, which it checkpoints with each snapshot it takes, as of the
//! snapshot's entry, as [`ShardStateOn::cut`] does.

use std::io;
use std::path::Path;

use oleaph_shard::{Shard, ShardId, ShardState, ShardStateOn, SpaceId, Taken};
use oleaph_storage::{
    AnyMedium, Budget, HistoryLimit, KvState, Layering, Paged, Restrata, Room, Spans,
};
use parking_lot::Mutex;

use crate::error::{Error, Result};
use crate::layout::Home;
use crate::snapshot::codec::Meta;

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
    let pages = Paged::open(&dir).map_err(Error::Medium)?;
    let given = layering().with_pages(pages);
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

/// Checkpoints `right`, the right half of a split in pages, as of
/// `meta`, the seed's: its pages then open as the new shard's.
///
/// # Errors
///
/// When the pages cannot be written.
pub(crate) fn sow_pages<T: Meta>(right: ShardStateOn<AnyMedium>, meta: &T) -> Result<()> {
    let right = Mutex::new(Sowing(right));
    let ((), taken) = ShardStateOn::cut(
        || right.lock(),
        |_| {
            let mut checkpoint = Vec::new();
            meta.put(&mut checkpoint);
            ((), checkpoint)
        },
    )
    .map_err(Error::from)?;
    let Taken::Checkpoint(_) = taken else {
        return Err(Error::from(io::Error::other(
            "a seed in pages was not cut as a checkpoint",
        )));
    };
    Ok(())
}

/// The right half of a split in pages, being sown.
struct Sowing(ShardStateOn<AnyMedium>);

impl AsMut<ShardStateOn<AnyMedium>> for Sowing {
    fn as_mut(&mut self) -> &mut ShardStateOn<AnyMedium> {
        &mut self.0
    }
}
