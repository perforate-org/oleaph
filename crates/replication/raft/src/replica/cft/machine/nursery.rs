//! The first states of the shards a split made on this node, kept in
//! memory beside the seeds sown for them until their replicas open.

use std::collections::BTreeMap;
use std::sync::Arc;

use oleaph_shard::{ShardId, ShardStateOn};
use oleaph_storage::AnyMedium;
use parking_lot::Mutex;

use super::Held;
use crate::layout::Home;

/// The first state of a shard a split made, as of the split: what the
/// seed sown for it decodes to.
pub(super) type Start = (Held, ShardStateOn<AnyMedium>);

/// The first states of the shards splits made here whose replicas have
/// not opened yet. A replica that opens on its seed takes its state from
/// here as it is, where decoding the seed would build it again key by
/// key. Clones share them; a restart forgets them, and the seeds stand in.
#[derive(Debug, Clone, Default)]
pub(crate) struct Nursery(Arc<Mutex<BTreeMap<ShardId, Start>>>);

impl Nursery {
    /// Keeps `start` as the first state of `shard`, whose seed is sown.
    pub(super) fn keep(&self, shard: ShardId, start: Start) {
        drop(self.0.lock().insert(shard, start));
    }

    /// The first state kept for `shard`, taken out.
    pub(super) fn take(&self, shard: ShardId) -> Option<Start> {
        self.0.lock().remove(&shard)
    }

    /// Forgets the first state kept for `shard`: its replica opens on
    /// what its home holds, which is not that state's seed alone.
    pub(crate) fn forget(&self, shard: ShardId) {
        drop(self.take(shard));
    }
}

/// Where a replica's state opens: its home, and the nursery where its
/// splits keep the first states of the shards they make.
#[derive(Debug, Clone)]
pub(crate) struct Ground {
    home: Home,
    nursery: Nursery,
}

impl Ground {
    /// The ground of a replica at `home`, whose splits keep their new
    /// shards' first states in `nursery`.
    pub(crate) const fn new(home: Home, nursery: Nursery) -> Self {
        Self { home, nursery }
    }

    /// Where the replica lives.
    pub(crate) const fn home(&self) -> &Home {
        &self.home
    }

    /// Its home and nursery.
    pub(super) fn into_parts(self) -> (Home, Nursery) {
        (self.home, self.nursery)
    }
}
