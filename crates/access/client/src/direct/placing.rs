//! Where a client sends a new vertex: to the shard its neighbors are on.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use oleaph_graph::{GlobalVertexId, Place, Vgp};
use oleaph_shard::{NamespaceId, ShardId};
use oleaph_storage::group::Slot;

use crate::across::partition_start;
use crate::shards::{Error, Shards};

/// The bits by which the number of a partition close to another differs
/// from it: 64 of them stay together when a shard splits, nearly always.
const CLOSE: u16 = 0x3f;

/// A slot drawn at random: the one the next transaction's id falls in.
pub(super) fn draw(shards: &impl Shards) -> Slot {
    Slot::of(&shards.next_txn().get().to_le_bytes())
}

/// The shard of `namespace` that holds the most of `neighbors`, the first
/// of those that hold as many, and where there a vertex may go: to their
/// partitions, or to one close by when none is worth it, so that a community
/// that outgrows a partition stays on its shard. `drawn`, a slot drawn at
/// random, says which, and where a vertex without neighbors goes.
pub(super) fn place(
    shards: &impl Shards,
    namespace: NamespaceId,
    neighbors: &[GlobalVertexId],
    drawn: Slot,
) -> Result<(ShardId, Place), Error> {
    let locate = |start: [u8; 3]| {
        shards
            .locate(namespace, &start)
            .ok_or(Error::Unmapped(namespace))
    };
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
    let busiest = most.and_then(|(shard, near)| {
        let (busiest, _) = near.iter().max_by_key(|(_, count)| **count)?;
        Some((shard, *busiest, near))
    });
    let Some((shard, busiest, near)) = busiest else {
        let anywhere = Place::from(Vgp::new(drawn.get()));
        return Ok((locate(drawn.start())?, anywhere));
    };
    // Close by, as long as the shard holds it too.
    let close = Slot::new(busiest.get() ^ (drawn.get() & CLOSE))
        .filter(|slot| locate(slot.start()) == Ok(shard))
        .map_or(busiest, |slot| Vgp::new(slot.get()));
    let near = near
        .into_iter()
        .flat_map(|(vgp, count)| std::iter::repeat_n(vgp, count));
    Ok((shard, Place::near(near, close)))
}
