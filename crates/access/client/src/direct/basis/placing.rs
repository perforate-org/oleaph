//! Where a client sends a new vertex: to the shard its neighbors are on.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use oleaph_graph::{GlobalVertexId, Numbered, Place, Vgp};
use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::group::Slot;

use crate::across::partition_start;
use crate::shards::{Error, Shards};

/// A slot drawn at random: the one the next transaction's id falls in.
pub(in crate::direct) fn draw(shards: &impl Shards) -> Slot {
    Slot::of(&shards.next_txn().get().to_le_bytes())
}

/// The shard of `space` that holds the most of `neighbors`, the first
/// of those that hold as many, and where there a vertex may go: to their
/// partitions, or to one close by when none is worth it, so that a community
/// that outgrows a partition stays on its shard. `drawn`, a slot drawn at
/// random, says which, and where a vertex without neighbors goes, as it is
/// `numbered`.
pub(in crate::direct) fn place(
    shards: &impl Shards,
    space: SpaceId,
    neighbors: &[GlobalVertexId],
    (drawn, numbered): (Slot, Numbered),
) -> Result<(ShardId, Place), Error> {
    let locate = |start: [u8; 3]| shards.locate(space, &start).ok_or(Error::Unmapped(space));
    let mut held = BTreeMap::<ShardId, BTreeMap<Vgp, usize>>::new();
    for vgp in neighbors.iter().map(|vertex| vertex.vgp()) {
        let shard = locate(partition_start(vgp)?)?;
        let count = held.entry(shard).or_default().entry(vgp).or_default();
        *count = count.saturating_add(1);
    }
    let most = held.into_iter().max_by_key(|(shard, near)| {
        let all = near
            .values()
            .fold(0, |all, count| count.saturating_add(all));
        (all, Reverse(*shard))
    });
    let anywhere = Vgp::new(drawn.get());
    let holds = |shard: ShardId| {
        move |vgp: Vgp| Slot::new(vgp.get()).is_some_and(|slot| locate(slot.start()) == Ok(shard))
    };
    let near = most.and_then(|(shard, near)| {
        let near = near
            .into_iter()
            .flat_map(|(vgp, count)| std::iter::repeat_n(vgp, count));
        Some((shard, Place::among(near, anywhere, holds(shard))?))
    });
    near.map_or_else(
        || {
            let shard = locate(drawn.start())?;
            Ok((shard, Place::anywhere(anywhere, numbered, holds(shard))))
        },
        Ok,
    )
}
