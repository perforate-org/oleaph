//! The parts of an app's body on their way to the shards of a Byzantine
//! fault tolerant namespace.
//!
//! Apps have the parts of their engines in common, and versions of one app
//! more than that, so a shard is asked which of the parts it lacks, and is
//! sent those alone, as a registry of container images is of layers. What
//! it answers is taken on trust: one that says it has a part that it lacks
//! refuses the body, and is then sent them all.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

use oleaph_shard::ShardId;
use oleaph_storage::{Digest, Manifest, Packed};

use crate::remote::{Call, Reply, Request};
use crate::shards::Shards;

/// How many parts are packed before they are sent: the client does nothing
/// else in the meantime, and packs a few at once on as many cores.
const BATCH: usize = 8;

/// The parts of one body, each packed once however many shards take it.
#[derive(Debug)]
pub(super) struct Shipment<'body> {
    manifest: Manifest,
    /// The parts, in their order.
    parts: Vec<&'body [u8]>,
    packed: BTreeMap<Digest, Packed>,
}

impl<'body> Shipment<'body> {
    /// That of `body`.
    pub(super) fn of(body: &'body [u8]) -> Self {
        let (manifest, parts) = Manifest::of(body);
        Self {
            manifest,
            parts,
            packed: BTreeMap::new(),
        }
    }

    /// What the body is made of.
    pub(super) const fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// Which of the parts `shard` lacks, as the first of its members to
    /// answer says: every one when none does.
    pub(super) async fn lacked<S: Shards>(&self, shards: &S, shard: ShardId) -> BTreeSet<Digest> {
        let digests = self.manifest.parts();
        for member in shards.holders(shard).unwrap_or_default() {
            let asked = Request::Shard(shard, Call::Lacking(digests.to_vec()));
            if let Some(Reply::Lacking(lacked)) = shards.ask_one(member, asked).await {
                return lacked.into_iter().collect();
            }
        }
        digests.iter().copied().collect()
    }

    /// The parts `wanted` names, each once, in batches to be packed as
    /// they are sent.
    pub(super) fn batches(&self, wanted: &BTreeSet<Digest>) -> Vec<Vec<(Digest, &'body [u8])>> {
        let mut seen = BTreeSet::new();
        let named = self.manifest.parts().iter().copied();
        let parts: Vec<_> = named
            .zip(self.parts.iter().copied())
            .filter(|(digest, _)| wanted.contains(digest) && seen.insert(*digest))
            .collect();
        parts.chunks(BATCH).map(<[_]>::to_vec).collect()
    }

    /// The parts of `batch`, packed.
    pub(super) fn pack(&mut self, batch: &[(Digest, &[u8])]) -> Vec<Packed> {
        let fresh: Vec<_> = batch
            .iter()
            .filter(|(digest, _)| !self.packed.contains_key(digest))
            .copied()
            .collect();
        let parts: Vec<_> = fresh.iter().map(|(_, part)| *part).collect();
        for ((digest, _), packed) in fresh.into_iter().zip(Packed::each(&parts)) {
            if let Entry::Vacant(entry) = self.packed.entry(digest) {
                let _packed = entry.insert(packed);
            }
        }
        batch
            .iter()
            .filter_map(|(digest, _)| self.packed.get(digest).cloned())
            .collect()
    }
}
