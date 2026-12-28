//! Shards that a steward has emptied: no space opens there or comes from
//! another, and those on it move to others, until it is shared again.
//!
//! Anyone moves a space from there by an [`Ask::Unload`](super::Ask::Unload),
//! on proofs of what it holds and of the room there is where it goes.
//! What a shard proves of its room is of a while ago, and says nothing
//! of the spaces that are on their way there. So that many go at a time, the directory
//! counts what it pledged of that room since, and pledges no more than there was. It
//! begins to count anew on a word of a later minute than any by which those
//! that it sent there came to their place.

use oleaph_bft::{Burden, Proofs, Residence, Tenant};
use oleaph_shard::ShardId;
use oleaph_storage::{FieldedState, WriteBatch};

use super::{Door, Load, ROOMY, SHARED, Taking, Unlistable, numbered};

/// What the directory in `kv` holds once spaces leave `shard`, and none comes.
pub(super) fn empty(kv: &FieldedState, shard: ShardId) -> Result<WriteBatch, Unlistable> {
    let load = Load::of(kv, shard)?.ok_or(Unlistable::Unshared(shard))?;
    match load.taking() {
        Taking::Only(tenant) => Err(Unlistable::Reserved(shard, tenant)),
        Taking::Nothing => Err(Unlistable::Shut(shard)),
        Taking::Any => {
            let shut = load.behind(Door::Shut);
            Ok(WriteBatch::new().put(numbered(SHARED, shard.get()), shut.to_bytes()))
        }
    }
}

/// How loaded the shard `to` is once `tenant` comes there from `from`, which is to
/// be empty, if `proofs` show that there is room for it.
pub(super) fn taking(
    kv: &FieldedState,
    proofs: &Proofs<'_>,
    (tenant, from, to): (Tenant, ShardId, ShardId),
) -> Result<Load, Unlistable> {
    let taker = Load::of(kv, to)?.ok_or(Unlistable::Unshared(to))?;
    let shown = Burden::shown(proofs, from).zip(Burden::shown(proofs, to));
    let pledged = Residence::shown_holding(proofs, from, tenant)
        .zip(shown)
        .filter(|(_, (giver, roomy))| giver.minute().abs_diff(roomy.minute()) <= 1)
        .and_then(|(stored, (giver, roomy))| taker.pledging(roomy, (stored.bytes(), giver)));
    pledged.ok_or(Unlistable::Unladen(tenant))
}

/// Where to move each of `held`, spaces with the bytes each holds on a shard.
///
/// That one carries `giver` and is to be empty: the largest goes first, each to
/// the shard of `roomy` that then holds the least, of those with ample room. One that finds none
/// stays.
#[must_use]
pub fn spread(
    held: &[(Tenant, u64)],
    giver: Burden,
    roomy: &[(ShardId, Burden)],
) -> Vec<(Tenant, ShardId)> {
    let mut left = roomy.to_vec();
    let mut largest = held.to_vec();
    largest.sort_by_key(|(_, bytes)| std::cmp::Reverse(*bytes));
    let goes = largest.into_iter().filter_map(|(tenant, bytes)| {
        let filled = left.iter_mut().map(|(to, burden)| {
            let after = burden.with(bytes, giver);
            (*to, burden, after)
        });
        let ample = filled.filter(|(.., after)| !after.is_filled(ROOMY));
        let (to, burden, least) = ample.min_by_key(|(.., after)| after.held())?;
        *burden = least;
        Some((tenant, to))
    });
    goes.collect()
}
