//! Where a client sends a new vertex: to the shard its neighbors are on.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use oleaph_graph::{GlobalVertexId, Opening, Place, Vgp};
use oleaph_shard::{ShardId, SpaceId};

use crate::across::partition_start;
use crate::shards::{Error, Shards};

/// A partition drawn at random, by the next transaction's id.
pub(in crate::direct) fn draw(shards: &impl Shards) -> Vgp {
    let id = shards.next_txn().get();
    let half = |bits: u128| u64::try_from(bits & u128::from(u64::MAX)).unwrap_or_default();
    Vgp::drawn(half(id) ^ half(id >> 64))
}

/// The shard of `space` that holds the most of `neighbors`, the first
/// of those that hold as many, and where there a vertex may go: to their
/// partitions, or to one close by when none is worth it, so that a community
/// that outgrows a partition stays on its shard. `drawn`, one drawn at
/// random, says which, and where a vertex without neighbors goes, by
/// the `opening`.
pub(in crate::direct) fn place(
    shards: &impl Shards,
    space: SpaceId,
    neighbors: &[GlobalVertexId],
    (drawn, opening): (Vgp, Opening),
) -> Result<(ShardId, Place), Error> {
    let locate = |start: [u8; 6]| shards.locate(space, &start).ok_or(Error::Unmapped(space));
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
    let holds = |shard: ShardId| move |vgp: Vgp| partition_start(vgp).and_then(locate) == Ok(shard);
    let near = most.and_then(|(shard, near)| {
        let near = near
            .into_iter()
            .flat_map(|(vgp, count)| std::iter::repeat_n(vgp, count));
        Some((shard, Place::among(near, drawn, holds(shard))?))
    });
    near.map_or_else(
        || {
            let shard = locate(partition_start(drawn)?)?;
            Ok((shard, Place::anywhere(drawn, opening, holds(shard))))
        },
        Ok,
    )
}

#[cfg(test)]
mod tests {
    use oleaph_graph::Vgp;
    use oleaph_shard::{Shard, ShardId, SpaceId};
    use oleaph_storage::{Deadline, TxnId};

    use super::draw;
    use crate::remote::{Call, Reply};
    use crate::shards::Shards;

    /// Shards whose next transaction has this id.
    struct Next(u128);

    impl Shards for Next {
        fn locate(&self, _space: SpaceId, _key: &[u8]) -> Option<ShardId> {
            None
        }

        fn assurance(&self, _space: SpaceId) -> Option<oleaph_meta::Assurance> {
            None
        }

        async fn refresh(&self) -> Vec<Shard> {
            Vec::new()
        }

        async fn call(&self, _shard: ShardId, _call: Call) -> Option<Reply> {
            None
        }

        fn now(&self) -> Deadline {
            Deadline::from_millis(0)
        }

        fn next_txn(&self) -> TxnId {
            TxnId::new(self.0)
        }
    }

    #[test]
    fn a_partition_is_drawn_by_both_halves_of_an_id() {
        for (high, low) in [(0, 0), (0, 5), (5, 0), (6, 3), (u64::MAX, 3)] {
            let id = (u128::from(high) << 64) | u128::from(low);
            assert_eq!(draw(&Next(id)), Vgp::drawn(high ^ low), "{id:x}");
        }
        assert!(Next(1).meets().is_none(), "these keep no note of it");
    }
}
