//! The parts of an app's body on their way to the shards of a Byzantine
//! fault tolerant space.
//!
//! Apps have the parts of their engines in common, and versions of one app
//! more than that, so a shard is asked which of the parts it lacks, and is
//! sent those alone, as a registry of container images is of layers. One
//! that replaces a part of the version before goes packed over that, which
//! the shard is asked for first: whoever builds an app has rarely kept it.
//! What it answers is taken on trust: one that says it has a part that it
//! lacks refuses the body, and is then sent the rest whole.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

use futures_util::future::join_all;
use oleaph_shard::ShardId;
use oleaph_storage::{AppName, Digest, Lacked, Manifest, Packed, Unpacked};

use crate::remote::{Call, Parted, Parting, Reply, Request};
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
    /// Those sent so far, by their digest and that of the one it was to be
    /// packed over.
    packed: BTreeMap<(Digest, Option<Digest>), Packed>,
    /// Those of the versions before that others are packed over.
    bases: BTreeMap<Digest, Packed>,
}

impl<'body> Shipment<'body> {
    /// That of `body`.
    pub(super) fn of(body: &'body [u8]) -> Self {
        let (manifest, parts) = Manifest::of(body);
        Self {
            manifest,
            parts,
            packed: BTreeMap::new(),
            bases: BTreeMap::new(),
        }
    }

    /// What the body is made of.
    pub(super) const fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// Which of the parts of the next version of `app` `shard` lacks, as the
    /// first of its members to answer says: every one when none does.
    pub(super) async fn lacked<S: Shards>(
        &self,
        shards: &S,
        shard: ShardId,
        app: &AppName,
    ) -> Vec<Lacked> {
        let parts = self.manifest.parts();
        for member in shards.holders(shard).unwrap_or_default() {
            let asked = Parting::Lacking {
                app: Some(app.clone()),
                parts: parts.to_vec(),
            };
            let asked = Request::Shard(shard, Call::Parting(asked));
            if let Some(Reply::Parted(Parted::Lacking(lacked))) =
                shards.ask_one(member, asked).await
            {
                return lacked;
            }
        }
        self.unpaired(|_| true)
    }

    /// The parts a shard that was sent `lacked` and still refuses the body
    /// may lack: those it said it has, and those packed over one it said it
    /// has.
    pub(super) fn doubted(&self, lacked: &[Lacked]) -> Vec<Lacked> {
        let whole = lacked.iter().filter(|part| part.base().is_none());
        let sent: BTreeSet<Digest> = whole.map(|part| part.part()).collect();
        self.unpaired(|part| !sent.contains(&part))
    }

    /// Those of the parts that are `wanted`, packed over none.
    fn unpaired(&self, wanted: impl Fn(Digest) -> bool) -> Vec<Lacked> {
        let parts = self.manifest.parts().iter().copied();
        parts
            .filter(|part| wanted(*part))
            .map(|part| Lacked::new(part, None))
            .collect()
    }

    /// Asks the members of `shard` for the parts that some of `lacked` are to
    /// be packed over. One that none gives leaves those to be packed whole.
    pub(super) async fn learn<S: Shards>(&mut self, shards: &S, shard: ShardId, lacked: &[Lacked]) {
        let named: BTreeSet<Digest> = lacked.iter().filter_map(|part| part.base()).collect();
        let unknown = named
            .into_iter()
            .filter(|base| !self.bases.contains_key(base));
        let asked =
            unknown.map(|base| async move { Some((base, part_held(shards, shard, base).await?)) });
        let learned = join_all(asked).await;
        self.bases.extend(learned.into_iter().flatten());
    }

    /// The parts `wanted` names, each once, in batches to be packed as
    /// they are sent.
    pub(super) fn batches(&self, wanted: &[Lacked]) -> Vec<Vec<Unpacked<'body>>> {
        let picked = self.manifest.pick(&self.parts, wanted, &self.bases);
        picked.chunks(BATCH).map(<[_]>::to_vec).collect()
    }

    /// The parts of `batch`, packed.
    pub(super) fn pack(&mut self, batch: &[Unpacked<'_>]) -> Vec<Packed> {
        let name = |part: &Unpacked<'_>| (part.lacked().part(), part.lacked().base());
        let fresh: Vec<_> = batch
            .iter()
            .filter(|part| !self.packed.contains_key(&name(part)))
            .cloned()
            .collect();
        for (part, packed) in fresh.iter().zip(Packed::each(&fresh)) {
            if let Entry::Vacant(entry) = self.packed.entry(name(part)) {
                let _packed = entry.insert(packed);
            }
        }
        batch
            .iter()
            .filter_map(|part| self.packed.get(&name(part)).cloned())
            .collect()
    }
}

/// The part of `digest` as the first of the members of `shard` to give it
/// has it packed.
pub(crate) async fn part_held<S: Shards>(
    shards: &S,
    shard: ShardId,
    digest: Digest,
) -> Option<Packed> {
    for member in shards.holders(shard)? {
        let asked = Request::Shard(shard, Call::Parting(Parting::Held(digest)));
        if let Some(Reply::Parted(Parted::Held(Some(part)))) = shards.ask_one(member, asked).await {
            return Some(part);
        }
    }
    None
}
