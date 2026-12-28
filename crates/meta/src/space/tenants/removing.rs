//! Shards that the directory had founded, and removes again.
//!
//! One goes once it holds no space and has erased all it ever held: at the word
//! of a steward, or of anyone if it was one space's alone, as nobody else
//! is ever to go there. The directory forgets where it stood, and notes for
//! good that its id was used: the nodes that hold it delete it on a proof of that
//! note, and none founds another under that id. Whoever reads an old state of
//! the directory, which says that the shard was born, can tell by the note that
//! it is no more.
//!
//! One that the directory only asked for, and whose committee did not consent
//! yet, is asked for no longer, and leaves no note: nobody holds it.
//!
//! ```text
//! tenants/removed/<shard>          empty: a shard of this id was removed
//! ```

use std::ops::Bound;

use oleaph_bft::Errand;
use oleaph_shard::ShardId;
use oleaph_storage::{FieldedState, WriteBatch};

use super::founding::{self, Stage};
use super::{Load, SHARED, Unlistable, numbered, standings};

const REMOVED: &[u8] = b"tenants/removed/";

/// The key that the directory holds once it removed `shard`, and never
/// before.
#[must_use]
pub fn key(shard: ShardId) -> Vec<u8> {
    numbered(REMOVED, shard.get())
}

/// Refuses an id that a shard had which the directory in `kv` removed.
pub(super) fn unused(kv: &FieldedState, shard: ShardId) -> Result<(), Unlistable> {
    match kv.get(&key(shard))? {
        Some(_) => Err(Unlistable::Removed(shard)),
        None => Ok(()),
    }
}

/// The shards that the directory in `kv` had founded for one space each, which
/// is not there any more: anyone may ask that it removes them.
///
/// # Errors
///
/// When what `kv` holds of them does not read.
pub fn idle(kv: &FieldedState) -> Result<Vec<ShardId>, Unlistable> {
    let born = founding::born(kv)?.into_iter();
    let idle = born.filter_map(|(_beside, shard)| {
        let removable = is_idle(kv, shard).and_then(|is_idle| {
            Ok(match removable(kv, shard) {
                Err(Unlistable::Founder(..) | Unlistable::Inhabited(_)) => false,
                checked => checked.map(|()| is_idle)?,
            })
        });
        removable
            .map(|is_removable| is_removable.then_some(shard))
            .transpose()
    });
    idle.collect()
}

/// Whether `shard`, which was founded, is for nobody: the space it was
/// founded or reserved for is not there.
pub(super) fn is_idle(kv: &FieldedState, shard: ShardId) -> Result<bool, Unlistable> {
    if let Some(load) = Load::of(kv, shard)? {
        return Ok(load.only().is_some() && load.held == 0);
    }
    let waits = founding::all(kv)?;
    Ok(waits.iter().all(|(_, wanted)| wanted.shard() != shard))
}

/// Refuses to remove `shard` while others were founded beside it, or are to
/// be, and until it proved that it erased all it held: what asked it to open or
/// expect a space is kept until then.
fn removable(kv: &FieldedState, shard: ShardId) -> Result<(), Unlistable> {
    let born = founding::born(kv)?.into_iter();
    let waits = founding::all(kv)?.into_iter();
    let mut besides = born.chain(waits.map(|(beside, wanted)| (beside, wanted.shard())));
    if let Some((_, child)) = besides.find(|(beside, _)| *beside == shard) {
        return Err(Unlistable::Founder(shard, child));
    }
    let (first, last) = (Errand::key(shard, 0), Errand::key(shard, u64::MAX));
    let mut errands = kv.range(Bound::Included(&first), Bound::Included(&last));
    if errands.next().transpose()?.is_some() {
        return Err(Unlistable::Inhabited(shard));
    }
    Ok(())
}

/// What the directory in `kv` holds once it removed `shard`.
pub(super) fn remove(kv: &FieldedState, shard: ShardId) -> Result<WriteBatch, Unlistable> {
    let waits = founding::all(kv)?;
    let waiting = waits.iter().find(|(_, wanted)| wanted.shard() == shard);
    let batch = waiting.map_or_else(WriteBatch::new, |(beside, _)| {
        WriteBatch::new().delete(founding::key(*beside))
    });
    if waiting.is_some_and(|(_, wanted)| wanted.stage() == Stage::Wanted) {
        return Ok(batch);
    }
    let mut born = founding::born(kv)?.into_iter();
    let (beside, _) = born
        .find(|(_, one)| *one == shard)
        .ok_or(Unlistable::Unfounded(shard))?;
    removable(kv, shard)?;
    Ok(standings::forget(kv, batch, shard)?
        .delete(numbered(SHARED, shard.get()))
        .delete(founding::born_key(beside, shard))
        .put(key(shard), []))
}
