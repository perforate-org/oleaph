//! A backup of the whole cluster, though this node may hold a part of its
//! shards: the rest comes from the nodes that lead them.

use std::collections::BTreeSet;
use std::io;
use std::time::Duration;

use oleaph_meta::{Assurance, Meta, MetaError, Placement, Registry, Space, SpaceName};
use oleaph_net::{Quic, Store};
use oleaph_raft::{Backup, NodeId};
use oleaph_shard::{ShardId, ShardMap, SpaceId};

use crate::charter::past::restore::{self, Unrestored};

/// Why no backup holds the whole cluster.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Ungathered {
    /// A shard of this node cannot be read.
    #[error(transparent)]
    Raft(#[from] oleaph_raft::Error),
    /// The meta shard does not say which shards there are.
    #[error(transparent)]
    Meta(#[from] MetaError),
    /// No node that holds the shard sent a copy of it: the last reason.
    #[error("no copy of {0}: {1}")]
    Uncopied(ShardId, io::Error),
    /// Shards of the space split or were made for as long as it tried.
    #[error("the shards of {0} kept changing")]
    Changing(SpaceName),
    /// The replica of the meta shard here did not get the body of an app
    /// that a shard installed.
    #[error(transparent)]
    Incomplete(#[from] Unrestored),
}

/// How many times it begins again, as a shard splits or changes its leader
/// meanwhile.
const TRIES: usize = 20;

/// How long it waits before it begins again: about an election.
const PAUSE: Duration = Duration::from_millis(500);

/// Every CFT shard of the cluster of `store`: those it holds as it last
/// applied them, and the others as their leaders did, asked through `quic`.
/// A node that holds no replica of the meta shard knows of no other.
///
/// # Errors
///
/// As [`Ungathered`] says.
pub(crate) async fn whole(store: &Store, quic: &Quic) -> Result<Backup, Ungathered> {
    let Some(meta) = store.inbox().replica(ShardId::META) else {
        return Ok(Backup::of(store)?);
    };
    let calls = Meta::new(&meta, quic);
    for _ in 1..TRIES {
        let registry = calls.registry().await?;
        match gathered(store, quic, &registry).await {
            Err(Ungathered::Uncopied(..) | Ungathered::Changing(_) | Ungathered::Incomplete(_)) => {
                tokio::time::sleep(PAUSE).await;
            }
            done => return done,
        }
    }
    gathered(store, quic, &calls.registry().await?).await
}

/// The shards `registry` records, as [`whole`] gathers them, once. One
/// whose members leave this node out it may hold still, but as it was then:
/// it takes that from the leader too.
async fn gathered(store: &Store, quic: &Quic, registry: &Registry) -> Result<Backup, Ungathered> {
    let me = store.inbox().id();
    let mut backup = Backup::of(store)?;
    let held: BTreeSet<ShardId> = backup.shards().map(|state| state.shard().id()).collect();
    for placement in elsewhere(registry, &held, me) {
        let uncopied = |why| Ungathered::Uncopied(placement.id(), why);
        let copy = copied(store, quic, placement).await.map_err(uncopied)?;
        let damaged = |why| uncopied(io::Error::other(why));
        backup.add(&copy).map_err(damaged)?;
    }
    if let Some(space) = torn(registry, &backup) {
        return Err(Ungathered::Changing(space.clone()));
    }
    // The meta shard's copy is the first, so it may lack an app that a shard
    // installed meanwhile.
    restore::completed(&mut backup, || {
        let meta = store.inbox().replica(ShardId::META);
        Ok(meta.map(|meta| meta.copied()).transpose()?)
    })?;
    Ok(backup)
}

/// The CFT shards `registry` records, but those of `held` that it places on
/// `me`.
fn elsewhere<'registry>(
    registry: &'registry Registry,
    held: &BTreeSet<ShardId>,
    me: NodeId,
) -> Vec<&'registry Placement> {
    let crash = registry.spaces().map(|(_, space)| space);
    let crash = crash.filter(|space| space.assurance() == Assurance::Cft);
    let crash: BTreeSet<SpaceId> = crash.map(Space::id).collect();
    let placements = registry.placements().filter(|placement| {
        let here = held.contains(&placement.id()) && placement.replicas().contains(&me);
        crash.contains(&placement.shard().space()) && !here
    });
    placements.collect()
}

/// A copy of the shard of `placement` from the node that leads it, or the
/// last reason why none of its nodes sent one.
async fn copied(store: &Store, quic: &Quic, placement: &Placement) -> io::Result<Vec<u8>> {
    let nodes = store.inbox().memberships().nodes();
    let mut last = io::Error::other("no node known to lead it");
    for node in placement.replicas() {
        let Some(peer) = nodes.get(node) else {
            continue;
        };
        match quic.copy(*node, peer, placement.id()).await {
            Ok(Some(copy)) => return Ok(copy),
            Ok(None) => {}
            Err(error) => last = error,
        }
    }
    Err(last)
}

/// A CFT space whose shards in `backup` do not hold every key of it exactly
/// once: one split since the first of them was copied, or `registry` does
/// not record it yet.
fn torn<'a>(registry: &'a Registry, backup: &Backup) -> Option<&'a SpaceName> {
    let whole = |space| {
        let shards = backup.shards().map(|state| state.shard().clone());
        ShardMap::from_shards(space, shards).is_some()
    };
    registry
        .spaces()
        .find(|(_, space)| space.assurance() == Assurance::Cft && !whole(space.id()))
        .map(|(name, _)| name)
}

#[cfg(test)]
mod tests {
    use oleaph_meta::{Registry, SpaceName};
    use oleaph_raft::{Backup, NodeId};
    use oleaph_shard::{Epoch, Shard, ShardId, ShardState, SpaceId, Split};
    use oleaph_storage::{KvStateOn, Memory, Sure as _};

    use super::{elsewhere, torn};
    use crate::chores::balance::homes::tests::{placed, recording};

    #[test]
    fn a_shard_comes_from_elsewhere_unless_this_node_holds_it_as_a_member() {
        let own = SpaceId::DEFAULT;
        let registry = recording(&[
            placed((own, 1), &[1, 2], 1),
            placed((own, 2), &[2, 3], 1),
            placed((own, 3), &[1, 2], 1),
            placed((SpaceId::new(9), 4), &[2, 3], 1),
        ]);
        let held = [1, 2].map(ShardId::new).into();
        let copied = elsewhere(&registry, &held, NodeId::new(1));
        let copied: Vec<u64> = copied.iter().map(|placed| placed.id().get()).collect();
        assert_eq!(copied, [2, 3], "it was left out of the second");
    }

    #[test]
    fn a_backup_that_misses_a_part_of_a_space_is_torn() {
        let registry = Registry::read(ShardState::default().kv()).unwrap();
        let default = SpaceName::default_name();
        assert_eq!(torn(&registry, &Backup::default()), Some(&default));
        let mut left = ShardState::default();
        assert_eq!(torn(&registry, &Backup::new([(left.clone(), 1)])), None);
        let split = Split::new("m", ShardId::new(2), Epoch::ZERO);
        let (_, right) = left.split(&split, Memory::default()).sure().unwrap();
        let half = Backup::new([(left.clone(), 1)]);
        assert_eq!(torn(&registry, &half), Some(&default), "half of it");
        let meta = Shard::whole(SpaceId::DEFAULT, ShardId::META);
        let meta = ShardState::new(meta, KvStateOn::default());
        let both = Backup::new([(meta, 1), (left, 1), (right, 1)]);
        assert_eq!(torn(&registry, &both), None);
    }
}
