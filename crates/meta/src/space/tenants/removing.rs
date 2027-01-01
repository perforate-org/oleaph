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

use oleaph_shard::ShardId;
use oleaph_storage::{Deadline, FieldedState, WriteBatch};

use super::founding::{self, Stage};
use super::{Load, SHARED, Unlistable, heirs, numbered, standings};

const REMOVED: &[u8] = b"tenants/removed/";

/// The key that the directory holds once it removed `shard`, and never
/// before.
#[must_use]
pub fn key(shard: ShardId) -> Vec<u8> {
    numbered(REMOVED, shard.get())
}

/// Refuses an id that a shard had which the directory in `kv` removed, or in
/// place of which another goes on.
pub(super) fn unused(kv: &FieldedState, shard: ShardId) -> Result<(), Unlistable> {
    if heirs::of(kv, shard)?.is_some() {
        return Err(Unlistable::Replaced(shard));
    }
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
/// founded or reserved for is not there. One in place of which another goes on
/// is its operators' to look at, before it is deleted.
pub(super) fn is_idle(kv: &FieldedState, shard: ShardId) -> Result<bool, Unlistable> {
    if let Some(load) = Load::of(kv, shard)? {
        return Ok(load.only().is_some() && load.held() == 0);
    }
    let waits = founding::all(kv)?;
    let is_waited_for = waits.iter().any(|(_, wanted)| wanted.shard() == shard);
    Ok(!is_waited_for && heirs::of(kv, shard)?.is_none())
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
    // What is yet to be led on from one before it goes there.
    let before = heirs::before(kv, shard)?;
    for one in before.into_iter().chain([shard]) {
        if !heirs::is_rid(kv, one)? {
            return Err(Unlistable::Inhabited(shard));
        }
    }
    Ok(())
}

/// What the directory in `kv` holds once it removed `shard` at `now`.
pub(super) fn remove(
    kv: &FieldedState,
    shard: ShardId,
    now: Deadline,
) -> Result<WriteBatch, Unlistable> {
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
    let batch = heirs::unclear(kv, batch, shard)?;
    Ok(standings::forget(kv, batch, shard, now)?
        .delete(numbered(SHARED, shard.get()))
        .delete(founding::born_key(beside, shard))
        .put(key(shard), []))
}
