//! The records of the meta shard, and the registry they make.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io;
use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::NodeId;
use oleaph_shard::{NamespaceId, Shard, ShardId, ShardMap};
use oleaph_storage::{
    Allowance, AppName, Curb, Destinations, Editions, Grants, KvStateOn, Limits, Medium,
    Searchable, Spent, WriteBatch, Writers,
};
use oleaph_wal::{Protection, Signer};

use crate::Unread;
use crate::apps::{Apps, Day};

use crate::namespace::durability::{DURABILITIES, DURABILITIES_END, Durability};
use crate::namespace::mix::{MIXES, MIXES_END, Mix};
use crate::namespace::signing::{self, SIGNED, SIGNED_END};
use crate::namespace::{Assurance, Namespace, NamespaceName};
use crate::nodes::announcement::{GATEWAYS, GATEWAYS_END, Gateway};
use crate::nodes::announcement::{JUDGES, JUDGES_END, JudgeNode};
use crate::nodes::keepers::layout::Layout;
use crate::nodes::keepers::{self, Keeper, LAYOUTS, Layouts};
use crate::nodes::placement::Placement;

/// The key of the next id.
pub(crate) const NEXT: &[u8] = b"next";
/// The key of the next namespace's id.
pub(crate) const NEXT_NAMESPACE: &[u8] = b"next-namespace";
/// The prefix of every placement's key.
const SHARDS: &[u8] = b"shard/";
/// The first key after every placement's.
const SHARDS_END: &[u8] = b"shard0";
/// The prefix of every namespace's key.
const NAMESPACES: &[u8] = b"namespace/";
/// The first key after every namespace's.
const NAMESPACES_END: &[u8] = b"namespace0";

/// The key of the namespace called `name`, so that no two share one.
pub(crate) fn namespace_key(name: &NamespaceName) -> Vec<u8> {
    [NAMESPACES, name.as_str().as_bytes()].concat()
}

/// Every namespace, by name: the default and those the records hold. No
/// two share a name or an id.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Namespaces(BTreeMap<NamespaceName, Namespace>);

impl Namespaces {
    /// The default namespace alone.
    fn founding() -> Self {
        Self(BTreeMap::from([(
            NamespaceName::default_name(),
            Namespace::founding(),
        )]))
    }

    /// Adds `namespace`, called `name`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Invalid`] when a namespace has that name or that id
    /// already.
    fn add(&mut self, name: NamespaceName, namespace: Namespace) -> Result<(), DecodeError> {
        let taken =
            self.0.contains_key(&name) || self.0.values().any(|other| other.id() == namespace.id());
        if taken {
            return Err(DecodeError::Invalid);
        }
        let _new: Option<Namespace> = self.0.insert(name, namespace);
        Ok(())
    }

    /// `mix`, when both its namespaces are here.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Invalid`] when one is not.
    fn mix(&self, mix: Mix) -> Result<Mix, DecodeError> {
        let (low, high) = mix.namespaces();
        let has = |id| {
            self.0
                .values()
                .any(|namespace: &Namespace| namespace.id() == id)
        };
        if has(low) && has(high) {
            Ok(mix)
        } else {
            Err(DecodeError::Invalid)
        }
    }

    /// `durability` for the namespace `id`, when it is here and may be
    /// kept so: only a crash fault tolerant one may sync only so often.
    /// [`Durability::Sync`] has no record, so it is not taken either.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Invalid`] when it may not.
    fn keeps(
        &self,
        id: NamespaceId,
        durability: Durability,
    ) -> Result<(NamespaceId, Durability), DecodeError> {
        let crash_tolerant = self
            .0
            .values()
            .any(|namespace| namespace.id() == id && namespace.assurance() == Assurance::Cft);
        if crash_tolerant && durability != Durability::Sync {
            Ok((id, durability))
        } else {
            Err(DecodeError::Invalid)
        }
    }

    /// The namespace `id`, when it is here and its replicas may sign:
    /// only a crash fault tolerant one's choose to.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Invalid`] when they may not.
    fn signs(&self, id: NamespaceId) -> Result<NamespaceId, DecodeError> {
        self.crash_tolerant(id)
    }

    /// The namespace `id`, when it is here and the operator installs its
    /// apps: only a crash fault tolerant one's.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Invalid`] when the operator does not.
    fn installs(&self, id: NamespaceId) -> Result<NamespaceId, DecodeError> {
        self.crash_tolerant(id)
    }

    /// The namespace `id`, when it is here and crash fault tolerant.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Invalid`] when it is not.
    fn crash_tolerant(&self, id: NamespaceId) -> Result<NamespaceId, DecodeError> {
        let crash_tolerant = self
            .0
            .values()
            .any(|namespace| namespace.id() == id && namespace.assurance() == Assurance::Cft);
        if crash_tolerant {
            Ok(id)
        } else {
            Err(DecodeError::Invalid)
        }
    }

    /// Every namespace a cluster makes, which every registry does not
    /// hold from the start: all but the default.
    fn made(&self) -> impl Iterator<Item = (&NamespaceName, &Namespace)> {
        self.0
            .iter()
            .filter(|(_, namespace)| namespace.id() != NamespaceId::DEFAULT)
    }
}

/// The id stored as `next-namespace`, or the first id after
/// [`NamespaceId::DEFAULT`] when none is.
pub(crate) fn next_namespace(stored: Option<&[u8]>) -> Result<NamespaceId, DecodeError> {
    let Some(bytes) = stored else {
        return Ok(NamespaceId::new(
            NamespaceId::DEFAULT.get().saturating_add(1),
        ));
    };
    let raw: [u8; 4] = bytes.try_into().map_err(|_| DecodeError::Invalid)?;
    Ok(NamespaceId::new(u32::from_le_bytes(raw)))
}

/// The key of the placement of `id`. Big-endian, so placements sort by id.
pub(crate) fn shard_key(id: ShardId) -> Vec<u8> {
    [SHARDS, &id.get().to_be_bytes()].concat()
}

/// The bounds of every placement's key.
pub(crate) const fn shard_keys() -> (Bound<&'static [u8]>, Bound<&'static [u8]>) {
    (Bound::Included(SHARDS), Bound::Excluded(SHARDS_END))
}

/// The id stored as `next`, or the first id after [`ShardId::FIRST`] when
/// none is.
pub(crate) fn next_id(stored: Option<&[u8]>) -> Result<ShardId, DecodeError> {
    let Some(bytes) = stored else {
        return Ok(first_free());
    };
    let raw: [u8; 8] = bytes.try_into().map_err(|_| DecodeError::Invalid)?;
    Ok(ShardId::new(u64::from_le_bytes(raw)))
}

/// The id after the shards a cluster is founded with.
const fn first_free() -> ShardId {
    ShardId::new(ShardId::FIRST.get().saturating_add(1))
}

/// What the meta shard records: every namespace, every shard but itself,
/// where its replicas are, and the id the next split gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registry {
    namespaces: Namespaces,
    mixes: BTreeSet<Mix>,
    /// The durability of each namespace not kept [`Durability::Sync`].
    durabilities: BTreeMap<NamespaceId, Durability>,
    /// The namespaces whose replicas sign their logs, with which key.
    signed: BTreeMap<NamespaceId, Signer>,
    /// The apps installed in each namespace, and who may write it: boxed,
    /// as most namespaces have none.
    apps: Box<Apps>,
    placements: BTreeMap<ShardId, Placement>,
    /// Where each node that serves Redis clients serves them.
    gateways: BTreeMap<NodeId, Gateway>,
    /// Each node that runs a judge, and its model.
    judges: BTreeMap<NodeId, JudgeNode>,
    /// Each node that keeps pieces of chunks.
    keepers: BTreeMap<NodeId, Keeper>,
    /// Which each of them keeps.
    layouts: Layouts,
    next: ShardId,
}

impl Registry {
    /// What to write to the meta shard of a cluster restored with the
    /// shards `planted`, for it to record them and no other, whose records
    /// may be of a little earlier or later: where they are, and an id for
    /// the next split that none of them has. The records of namespaces kept
    /// otherwise than crash fault tolerant stay as they are.
    ///
    /// # Errors
    ///
    /// When a placement is too long to encode.
    pub fn reconcile(&self, planted: &[Placement]) -> io::Result<WriteBatch> {
        let kept: BTreeSet<ShardId> = planted.iter().map(Placement::id).collect();
        let crash_tolerant: BTreeSet<NamespaceId> = self
            .namespaces()
            .filter(|(_, namespace)| namespace.assurance() == Assurance::Cft)
            .map(|(_, namespace)| namespace.id())
            .collect();
        let gone = self.placements().filter(|placement| {
            placement.is_among(&crash_tolerant) && !kept.contains(&placement.id())
        });
        let mut batch = gone.fold(WriteBatch::new(), |batch, placement| {
            batch.delete(shard_key(placement.id()))
        });
        for placement in planted {
            let mut value = Vec::new();
            placement.encode(&mut value)?;
            batch = batch.put(shard_key(placement.id()), value);
        }
        let after = kept.last().map_or(0, |id| id.get().saturating_add(1));
        let next = self.next().get().max(after);
        Ok(batch.put(NEXT, next.to_le_bytes()))
    }

    /// The registry the meta shard's state `kv` holds. The default
    /// namespace is there from the start, and so is its first shard, at
    /// its first epoch, until a report replaces it; its replicas are not
    /// known until then.
    ///
    /// # Errors
    ///
    /// When a record does not decode, is stored under another shard's
    /// key, or a namespace's key names no namespace, or the default, or
    /// two namespaces share an id, or a leave to mix names a namespace
    /// there is not.
    pub fn read<M: Medium>(kv: &KvStateOn<M>) -> Result<Self, Unread<M::Error>> {
        let mut namespaces = Namespaces::founding();
        for entry in kv.range(Bound::Included(NAMESPACES), Bound::Excluded(NAMESPACES_END)) {
            let (key, value) = entry.map_err(Unread::Medium)?;
            let name = key.strip_prefix(NAMESPACES).ok_or(DecodeError::Invalid)?;
            let name = NamespaceName::from_bytes(name)?;
            namespaces.add(name, Namespace::decode(&value)?)?;
        }
        let mut mixes = BTreeSet::new();
        for entry in kv.range(Bound::Included(MIXES), Bound::Excluded(MIXES_END)) {
            let (key, _) = entry.map_err(Unread::Medium)?;
            let _new: bool = mixes.insert(namespaces.mix(Mix::from_key(&key)?)?);
        }
        let mut durabilities = BTreeMap::new();
        let kept = (
            Bound::Included(DURABILITIES),
            Bound::Excluded(DURABILITIES_END),
        );
        for entry in kv.range(kept.0, kept.1) {
            let (key, value) = entry.map_err(Unread::Medium)?;
            let durability = Durability::from_record(&value)?;
            let (id, durability) = namespaces.keeps(Durability::namespace(&key)?, durability)?;
            let _earlier: Option<Durability> = durabilities.insert(id, durability);
        }
        let mut signed = BTreeMap::new();
        for entry in kv.range(Bound::Included(SIGNED), Bound::Excluded(SIGNED_END)) {
            let (key, value) = entry.map_err(Unread::Medium)?;
            let mut reader = Reader::new(&value);
            let chosen = signing::decode_signer(&mut reader)?;
            reader.finish()?;
            let id = namespaces.signs(signing::namespace(&key)?)?;
            let _earlier: Option<Signer> = signed.insert(id, chosen);
        }
        let apps = Box::new(Apps::read(kv, |id| namespaces.installs(id))?);
        let (start, end) = shard_keys();
        let mut placements = BTreeMap::new();
        for entry in kv.range(start, end) {
            let (key, value) = entry.map_err(Unread::Medium)?;
            let placement = Placement::decode(&value)?;
            let id = placement.id();
            if key != shard_key(id) {
                return Err(DecodeError::Invalid.into());
            }
            drop(placements.insert(id, placement));
        }
        let _founding: &mut Placement = placements
            .entry(ShardId::FIRST)
            .or_insert_with(|| Placement::new(Shard::first(), BTreeSet::new(), 0));
        let mut gateways = BTreeMap::new();
        for entry in kv.range(Bound::Included(GATEWAYS), Bound::Excluded(GATEWAYS_END)) {
            let (key, value) = entry.map_err(Unread::Medium)?;
            let gateway = Gateway::from_record(&key, &value)?;
            let _earlier: Option<Gateway> = gateways.insert(gateway.node(), gateway);
        }
        let mut judges = BTreeMap::new();
        for entry in kv.range(Bound::Included(JUDGES), Bound::Excluded(JUDGES_END)) {
            let (key, value) = entry.map_err(Unread::Medium)?;
            let judge = JudgeNode::from_record(&key, &value)?;
            let _earlier: Option<JudgeNode> = judges.insert(judge.node(), judge);
        }
        Ok(Self {
            namespaces,
            mixes,
            durabilities,
            signed,
            apps,
            placements,
            gateways,
            judges,
            keepers: keepers::read(kv)?,
            layouts: Layouts::from_record(kv.get(LAYOUTS).map_err(Unread::Medium)?.as_deref())?,
            next: next_id(kv.get(NEXT).map_err(Unread::Medium)?.as_deref())?,
        })
    }

    /// Whether one transaction may span `one` and `other`, namespaces of
    /// different assurances: whether the operator gave the pair leave.
    #[must_use]
    pub fn mixes(&self, one: NamespaceId, other: NamespaceId) -> bool {
        Mix::new(one, other).is_some_and(|mix| self.mixes.contains(&mix))
    }

    /// Every pair given leave to mix.
    pub fn mixed(&self) -> impl Iterator<Item = &Mix> {
        self.mixes.iter()
    }

    /// How durably the replicas of the namespace `id` keep its writes:
    /// [`Durability::Sync`] unless the operator said otherwise.
    #[must_use]
    pub fn durability(&self, id: NamespaceId) -> Durability {
        self.durabilities.get(&id).copied().unwrap_or_default()
    }

    /// How the replicas of the namespace `id` protect the entries their
    /// logs hold: those of a crash fault tolerant one
    /// [`Protection::Checksum`] unless the operator said otherwise, and
    /// those of a Byzantine fault tolerant one always
    /// [`Protection::Signature`] with a key that stands against a quantum
    /// computer.
    #[must_use]
    pub fn protection(&self, id: NamespaceId) -> Protection {
        // @ael-label bft-namespaces-sign
        let byzantine = self
            .namespaces
            .0
            .values()
            .any(|namespace| namespace.id() == id && namespace.assurance() == Assurance::Bft);
        if byzantine {
            Protection::Signature(Signer::PostQuantum)
        } else {
            self.signed.get(&id).map_or(Protection::Checksum, |signer| {
                Protection::Signature(*signer)
            })
        }
    }

    /// The apps installed in `namespace`, each with the versions of it
    /// kept, in order of their names.
    pub fn apps(&self, namespace: NamespaceId) -> impl Iterator<Item = (&AppName, &Editions)> {
        self.apps.of(namespace)
    }

    /// Who may write `namespace`'s keys.
    #[must_use]
    pub fn writers(&self, namespace: NamespaceId) -> Writers {
        self.apps.writers(namespace)
    }

    /// What a call in `namespace` may use: what [`Allowance::DEFAULT`] says
    /// but for what the operator said.
    #[must_use]
    pub fn allowance(&self, namespace: NamespaceId) -> Allowance {
        self.apps.allowance(namespace)
    }

    /// Where the apps of `namespace` may call out to: nowhere unless the
    /// operator said where.
    #[must_use]
    pub fn destinations(&self, namespace: NamespaceId) -> Destinations {
        self.apps.destinations(namespace)
    }

    /// Whether the replicas of `namespace` index its values for search:
    /// not unless the operator said so.
    #[must_use]
    pub fn searchable(&self, namespace: NamespaceId) -> Searchable {
        self.apps.searchable(namespace)
    }

    /// What each app of `namespace` granted any keys outside its space
    /// may reach, by name: nothing unless the operator granted it.
    pub fn grants(&self, namespace: NamespaceId) -> impl Iterator<Item = (&AppName, &Grants)> {
        self.apps.grants(namespace)
    }

    /// What each app of `namespace` that spent anything spent on all its
    /// shards together, as their leaders last reported, by name.
    pub fn spent(&self, namespace: NamespaceId) -> impl Iterator<Item = (&AppName, Spent)> {
        self.apps.spent(namespace)
    }

    /// What each app of `namespace` with limits may spend, by name.
    pub fn limits(&self, namespace: NamespaceId) -> impl Iterator<Item = (&AppName, Limits)> {
        self.apps.limits(namespace)
    }

    /// What curbs each app of `namespace` that spent more than its
    /// limits let it, its fuel counted from the start of `today`, by
    /// name: the leader of each of the namespace's shards installs it.
    pub fn curbs(
        &self,
        namespace: NamespaceId,
        today: Day,
    ) -> impl Iterator<Item = (&AppName, Curb)> {
        self.apps.curbs(namespace, today)
    }

    /// The namespace called `name`, if there is one.
    #[must_use]
    pub fn namespace(&self, name: &NamespaceName) -> Option<&Namespace> {
        self.namespaces.0.get(name)
    }

    /// Every namespace, by name.
    pub fn namespaces(&self) -> impl Iterator<Item = (&NamespaceName, &Namespace)> {
        self.namespaces.0.iter()
    }

    /// The placement of `id`, if the registry records it.
    #[must_use]
    pub fn placement(&self, id: ShardId) -> Option<&Placement> {
        self.placements.get(&id)
    }

    /// Every placement, by id.
    pub fn placements(&self) -> impl Iterator<Item = &Placement> {
        self.placements.values()
    }

    /// Where `node` serves Redis clients, if it does.
    #[must_use]
    pub fn gateway(&self, node: NodeId) -> Option<&Gateway> {
        self.gateways.get(&node)
    }

    /// Every node that serves Redis clients, by id.
    pub fn gateways(&self) -> impl Iterator<Item = &Gateway> {
        self.gateways.values()
    }

    /// Every node that runs a judge, by id.
    pub fn judges(&self) -> impl Iterator<Item = &JudgeNode> {
        self.judges.values()
    }

    /// Every node that keeps pieces of chunks, by id.
    pub fn keepers(&self) -> impl Iterator<Item = &Keeper> {
        self.keepers.values()
    }

    /// Each of them with how many seats it has in the layout there is.
    pub fn seated(&self) -> impl Iterator<Item = (&Keeper, usize)> {
        let shares = self.layouts.now().map(Layout::shares).unwrap_or_default();
        self.keepers().map(move |keeper| {
            let seats = shares.get(&keeper.node()).copied().unwrap_or(0);
            (keeper, seats)
        })
    }

    /// The code the chunks are kept in, and how many layouts there have
    /// been, for an operator to read.
    #[must_use]
    pub const fn coding(&self) -> &(impl fmt::Display + use<>) {
        &self.layouts
    }

    /// Which piece of which chunk each of the keepers keeps, for whoever
    /// goes by that alone.
    #[must_use]
    pub fn into_layouts(self) -> Layouts {
        self.layouts
    }

    /// The id the next split will get.
    #[must_use]
    pub const fn next(&self) -> ShardId {
        self.next
    }

    /// The map clients route by in `namespace`, or `None` while the shards
    /// recorded there do not hold every key of it exactly once: a split
    /// reported by one half, or a namespace there is not.
    #[must_use]
    pub fn map(&self, namespace: NamespaceId) -> Option<ShardMap> {
        let shards = self.placements().map(|placement| placement.shard().clone());
        ShardMap::from_shards(namespace, shards)
    }

    /// Writes the registry as `next u64 | count u32 | bytes(placement)*
    /// | count u32 (bytes(name) bytes(namespace))* | count u32 (low u32
    /// high u32)* | count u32 (namespace u32 durability)* | count u32
    /// namespace u32* | apps | count u32 (node u64 addr)* | count u32 (node u64
    /// model [u8; 32])* | keepers | layouts`, placements by
    /// id, namespaces by name, pairs given leave to mix, durabilities and
    /// the namespaces that sign by namespace in order, the apps as
    /// the apps module encodes them, the keepers and layouts as theirs does, and
    /// gateways and judges by node,
    /// each as [`Placement::encode`],
    /// [`Namespace::encode`] and a durability's record write it. The
    /// default namespace is left out, since every registry holds it, and
    /// so is every durability that is [`Durability::Sync`].
    ///
    /// # Errors
    ///
    /// When `out` fails, or something is too long for its prefix.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.next.get().to_le_bytes());
        let count = u32::try_from(self.placements.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        for placement in self.placements.values() {
            let mut encoded = Vec::new();
            placement.encode(&mut encoded)?;
            put_bytes(out, &encoded)?;
        }
        let made_count = u32::try_from(self.namespaces.made().count()).map_err(io::Error::other)?;
        out.extend_from_slice(&made_count.to_le_bytes());
        for (name, namespace) in self.namespaces.made() {
            put_bytes(out, name.as_str().as_bytes())?;
            let mut encoded = Vec::new();
            namespace.encode(&mut encoded)?;
            put_bytes(out, &encoded)?;
        }
        let mix_count = u32::try_from(self.mixes.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&mix_count.to_le_bytes());
        for mix in &self.mixes {
            mix.encode(out);
        }
        let kept_count = u32::try_from(self.durabilities.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&kept_count.to_le_bytes());
        for (id, durability) in &self.durabilities {
            out.extend_from_slice(&id.get().to_le_bytes());
            durability.encode(out);
        }
        let signed_count = u32::try_from(self.signed.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&signed_count.to_le_bytes());
        for (id, signer) in &self.signed {
            out.extend_from_slice(&id.get().to_le_bytes());
            signing::encode_signer(*signer, out);
        }
        self.apps.encode(out)?;
        let gateway_count = u32::try_from(self.gateways.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&gateway_count.to_le_bytes());
        for gateway in self.gateways.values() {
            gateway.encode(out);
        }
        let judge_count = u32::try_from(self.judges.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&judge_count.to_le_bytes());
        for judge in self.judges.values() {
            judge.encode(out);
        }
        keepers::encode(&self.keepers, out)?;
        self.layouts.encode(out)
    }

    /// Reads a registry written by [`Registry::encode`] off the front of
    /// `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode, or names a shard, a namespace or a pair
    /// twice or out of order, or names the meta shard, or the default
    /// namespace or its id, or pairs a namespace there is not.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let next = ShardId::new(reader.read()?);
        let mut placements = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let placement = Placement::decode(reader.bytes()?)?;
            let id = placement.id();
            let ascending = placements
                .last_key_value()
                .is_none_or(|(last, _)| *last < id);
            if !ascending || id == ShardId::META {
                return Err(DecodeError::Invalid);
            }
            drop(placements.insert(id, placement));
        }
        let mut namespaces = Namespaces::founding();
        for _ in 0..reader.read::<u32>()? {
            let name = NamespaceName::from_bytes(reader.bytes()?)?;
            // Above the last, so in order and once.
            if namespaces
                .made()
                .last()
                .is_some_and(|(last, _)| *last >= name)
            {
                return Err(DecodeError::Invalid);
            }
            namespaces.add(name, Namespace::decode(reader.bytes()?)?)?;
        }
        let mut mixes = BTreeSet::new();
        for _ in 0..reader.read::<u32>()? {
            let mix = namespaces.mix(Mix::decode(reader)?)?;
            // Above the last, so in order and once.
            if mixes.last().is_some_and(|last| *last >= mix) {
                return Err(DecodeError::Invalid);
            }
            let _new: bool = mixes.insert(mix);
        }
        let mut durabilities = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let id = NamespaceId::new(reader.read()?);
            let (id, durability) = namespaces.keeps(id, Durability::decode(reader)?)?;
            // Above the last, so in order and once.
            if durabilities
                .last_key_value()
                .is_some_and(|(last, _)| *last >= id)
            {
                return Err(DecodeError::Invalid);
            }
            let _earlier: Option<Durability> = durabilities.insert(id, durability);
        }
        let mut signed = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let id = namespaces.signs(NamespaceId::new(reader.read()?))?;
            let chosen = signing::decode_signer(reader)?;
            // Above the last, so in order and once.
            if signed.last_key_value().is_some_and(|(last, _)| *last >= id) {
                return Err(DecodeError::Invalid);
            }
            let _earlier: Option<Signer> = signed.insert(id, chosen);
        }
        let apps = Box::new(Apps::decode(reader, |id| namespaces.installs(id))?);
        let mut gateways = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let gateway = Gateway::decode(reader)?;
            // Above the last, so in order and once.
            if gateways
                .last_key_value()
                .is_some_and(|(last, _)| *last >= gateway.node())
            {
                return Err(DecodeError::Invalid);
            }
            let _earlier: Option<Gateway> = gateways.insert(gateway.node(), gateway);
        }
        let mut judges = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let judge = JudgeNode::decode(reader)?;
            // Above the last, so in order and once.
            if judges
                .last_key_value()
                .is_some_and(|(last, _)| *last >= judge.node())
            {
                return Err(DecodeError::Invalid);
            }
            let _earlier: Option<JudgeNode> = judges.insert(judge.node(), judge);
        }
        let keepers = keepers::decode(reader)?;
        let layouts = Layouts::decode(reader)?;
        Ok(Self {
            namespaces,
            mixes,
            durabilities,
            signed,
            apps,
            placements,
            gateways,
            judges,
            keepers,
            layouts,
            next,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use oleaph_codec::DecodeError;
    use oleaph_consensus::NodeId;
    use oleaph_shard::{Epoch, NamespaceId, Shard, ShardId, ShardMap, Split};
    use oleaph_storage::{Allowance, Command, Heap, KvState, Version, WriteBatch};

    use oleaph_codec::{Reader, put_bytes};

    use super::{NEXT, Registry, namespace_key, next_namespace, shard_key};
    use crate::Unread;
    use crate::namespace::durability::{Durability, Period};
    use crate::namespace::mix::Mix;
    use crate::namespace::signing;
    use crate::namespace::{Assurance, Namespace, NamespaceName};
    use crate::nodes::announcement::Gateway;
    use crate::nodes::announcement::{JudgeNode, Model, judge_key};
    use crate::nodes::placement::Placement;
    use oleaph_wal::{Protection, Signer};

    fn record(state: &mut KvState, version: u64, key: Vec<u8>, value: Vec<u8>) {
        let write = WriteBatch::new().put(key, value);
        let _outcome = state.apply(Version::new(version), Command::Kv(write));
    }

    fn placed(shard: &Shard) -> Placement {
        Placement::new(shard.clone(), BTreeSet::from([NodeId::new(1)]), 1)
    }

    fn encoded(placement: &Placement) -> Vec<u8> {
        let mut out = Vec::new();
        placement.encode(&mut out).unwrap();
        out
    }

    #[test]
    fn an_empty_meta_shard_holds_the_first_shard() {
        let registry = Registry::read(&KvState::default()).unwrap();
        assert_eq!(
            registry.map(NamespaceId::DEFAULT),
            Some(ShardMap::new()),
            "the first shard"
        );
        assert_eq!(registry.next(), ShardId::new(2), "the next id");
        let first = registry.placement(ShardId::FIRST).unwrap();
        assert!(first.replicas().is_empty(), "no replicas known");
        assert_eq!(registry.placement(ShardId::new(2)), None, "nothing else");
    }

    #[test]
    fn the_map_tiles_only_once_both_halves_are_recorded() {
        let halves = Shard::first()
            .split(&Split::new("m", ShardId::new(2), Epoch::ZERO))
            .unwrap();
        let mut state = KvState::default();
        let left = placed(halves.left());
        record(&mut state, 1, shard_key(ShardId::FIRST), encoded(&left));
        assert_eq!(
            Registry::read(&state).unwrap().map(NamespaceId::DEFAULT),
            None,
            "a gap"
        );
        let right = placed(halves.right());
        record(&mut state, 2, shard_key(ShardId::new(2)), encoded(&right));
        record(&mut state, 3, NEXT.to_vec(), 3_u64.to_le_bytes().to_vec());
        let registry = Registry::read(&state).unwrap();
        let mut expected = ShardMap::new();
        expected.split(&halves).unwrap();
        assert_eq!(
            registry.map(NamespaceId::DEFAULT),
            Some(expected),
            "both halves"
        );
        assert_eq!(registry.next(), ShardId::new(3), "next");
        assert_eq!(registry.placements().count(), 2, "two");
        assert_eq!(registry.placement(ShardId::new(2)), Some(&right), "by id");
    }

    #[test]
    fn a_registry_tells_what_each_app_is_granted() {
        let name: NamespaceName = "games".parse().unwrap();
        let games = NamespaceId::new(1);
        let namespace = Namespace::new(games, Assurance::Cft);
        let mut bytes = Vec::new();
        namespace.encode(&mut bytes).unwrap();
        let mut state = KvState::default();
        record(&mut state, 1, namespace_key(&name), bytes);
        let key = [&b"grants/"[..], &games.get().to_be_bytes(), b"shop"].concat();
        record(&mut state, 2, key, b"read:users/".to_vec());
        let registry = Registry::read(&state).unwrap();
        let granted: Vec<(String, String)> = registry
            .grants(games)
            .map(|(app, grants)| (app.to_string(), grants.to_string()))
            .collect();
        assert_eq!(granted, [("shop".to_owned(), "read:users/".to_owned())]);
        assert_eq!(registry.grants(NamespaceId::DEFAULT).count(), 0, "none");
    }

    #[test]
    fn a_registry_tells_what_a_call_may_use() {
        let name: NamespaceName = "games".parse().unwrap();
        let games = NamespaceId::new(1);
        let namespace = Namespace::new(games, Assurance::Cft);
        let mut bytes = Vec::new();
        namespace.encode(&mut bytes).unwrap();
        let mut state = KvState::default();
        record(&mut state, 1, namespace_key(&name), bytes);
        let key = [&b"heap/"[..], &games.get().to_be_bytes()].concat();
        record(&mut state, 2, key, b"256MiB".to_vec());
        let registry = Registry::read(&state).unwrap();
        assert_eq!(
            registry.allowance(games),
            Allowance::DEFAULT.holding(Heap::new(256).unwrap()),
            "as the operator said"
        );
        assert_eq!(registry.allowance(NamespaceId::DEFAULT), Allowance::DEFAULT);
    }

    #[test]
    fn namespaces_route_by_their_own_shards() {
        let name: NamespaceName = "payments".parse().unwrap();
        let other = NamespaceId::new(1);
        let namespace = Namespace::new(other, Assurance::Cft);
        let mut bytes = Vec::new();
        namespace.encode(&mut bytes).unwrap();
        let mut state = KvState::default();
        record(&mut state, 1, namespace_key(&name), bytes);
        let own = Shard::whole(other, ShardId::new(2));
        record(&mut state, 2, shard_key(own.id()), encoded(&placed(&own)));
        let registry = Registry::read(&state).unwrap();
        assert_eq!(registry.namespace(&name), Some(&namespace), "by name");
        let default = registry.namespace(&NamespaceName::default_name());
        assert_eq!(default, Some(&Namespace::founding()), "the default");
        let names: Vec<&str> = registry
            .namespaces()
            .map(|(called, _)| called.as_str())
            .collect();
        assert_eq!(names, ["default", "payments"], "both, by name");
        assert_eq!(
            registry.map(NamespaceId::DEFAULT),
            Some(ShardMap::new()),
            "default"
        );
        let own_map = registry.map(other).unwrap();
        assert_eq!(own_map.locate(b"k"), &own, "its own shard");
        assert_eq!(registry.map(NamespaceId::new(9)), None, "no such namespace");
        let mut out = Vec::new();
        registry.encode(&mut out).unwrap();
        let mut reader = Reader::new(&out);
        assert_eq!(Registry::decode(&mut reader), Ok(registry), "roundtrip");
        assert!(reader.finish().is_ok(), "nothing left");
    }

    #[test]
    fn a_restored_registry_forgets_the_crash_tolerant_shards_that_are_gone() {
        let name: NamespaceName = "ledger".parse().unwrap();
        let ledger = NamespaceId::new(1);
        let mut bytes = Vec::new();
        Namespace::new(ledger, Assurance::Bft)
            .encode(&mut bytes)
            .unwrap();
        let mut state = KvState::default();
        record(&mut state, 1, namespace_key(&name), bytes);
        let kept = Shard::whole(ledger, ShardId::new(5));
        let gone = Shard::whole(NamespaceId::DEFAULT, ShardId::new(3));
        for (version, shard) in [(2, &kept), (3, &gone)] {
            let placement = encoded(&placed(shard));
            record(&mut state, version, shard_key(shard.id()), placement);
        }
        let first = placed(&Shard::first());
        let registry = Registry::read(&state).unwrap();
        let batch = registry.reconcile(std::slice::from_ref(&first)).unwrap();
        let _outcome = state.apply(Version::new(4), Command::Kv(batch));
        let righted = Registry::read(&state).unwrap();
        assert_eq!(righted.placement(ShardId::FIRST), Some(&first));
        assert_eq!(righted.placement(kept.id()), Some(&placed(&kept)), "BFT");
        assert_eq!(righted.placement(gone.id()), None, "not restored");
    }

    #[test]
    fn pairs_given_leave_mix_and_name_namespaces_there_are() {
        let name: NamespaceName = "ledger".parse().unwrap();
        let ledger = NamespaceId::new(3);
        let mut bytes = Vec::new();
        Namespace::new(ledger, Assurance::Bft)
            .encode(&mut bytes)
            .unwrap();
        let mut state = KvState::default();
        record(&mut state, 1, namespace_key(&name), bytes);
        let mix = Mix::new(ledger, NamespaceId::DEFAULT).unwrap();
        record(&mut state, 2, mix.key(), Vec::new());
        let registry = Registry::read(&state).unwrap();
        assert!(registry.mixes(NamespaceId::DEFAULT, ledger), "given leave");
        assert!(registry.mixes(ledger, NamespaceId::DEFAULT), "either way");
        assert!(!registry.mixes(ledger, ledger), "not with itself");
        assert!(
            !registry.mixes(ledger, NamespaceId::new(4)),
            "not with another"
        );
        assert_eq!(registry.mixed().collect::<Vec<_>>(), [&mix], "listed");
        let mut out = Vec::new();
        registry.encode(&mut out).unwrap();
        let mut reader = Reader::new(&out);
        assert_eq!(Registry::decode(&mut reader), Ok(registry), "roundtrip");
        let stranger = Mix::new(ledger, NamespaceId::new(4)).unwrap();
        record(&mut state, 3, stranger.key(), Vec::new());
        assert_eq!(
            Registry::read(&state),
            Err(Unread::Record(DecodeError::Invalid)),
            "a namespace there is not"
        );
        let mixed_wire = |pairs: &[Mix]| {
            let mut listed = wire(&[("ledger", 3), ("payments", 4)]);
            let at = listed.len().saturating_sub(78);
            listed.truncate(at);
            listed.extend_from_slice(&u32::try_from(pairs.len()).unwrap().to_le_bytes());
            for pair in pairs {
                pair.encode(&mut listed);
            }
            listed.extend_from_slice(&[0; 74]);
            let mut rest = Reader::new(&listed);
            let decoded = Registry::decode(&mut rest)?;
            rest.finish().map(|()| decoded)
        };
        let later = Mix::new(NamespaceId::new(4), NamespaceId::DEFAULT).unwrap();
        assert!(mixed_wire(&[mix, later]).is_ok(), "in order");
        for (pairs, why) in [([later, mix], "out of order"), ([mix, mix], "twice")] {
            assert_eq!(mixed_wire(&pairs), Err(DecodeError::Invalid), "{why}");
        }
    }

    #[test]
    fn a_crash_fault_tolerant_namespace_syncs_as_its_record_says() {
        let interval = Durability::Interval(Period::from_millis(100).unwrap());
        let mut state = KvState::default();
        let payments: NamespaceName = "payments".parse().unwrap();
        record(&mut state, 1, namespace_key(&payments), namespace(2));
        let kept = Durability::key(NamespaceId::new(2));
        record(&mut state, 2, kept.clone(), interval.record().unwrap());
        let default = Durability::key(NamespaceId::DEFAULT);
        record(&mut state, 3, default, interval.record().unwrap());
        let registry = Registry::read(&state).unwrap();
        assert_eq!(registry.durability(NamespaceId::new(2)), interval, "kept");
        assert_eq!(
            registry.durability(NamespaceId::DEFAULT),
            interval,
            "the default"
        );
        assert_eq!(
            registry.durability(NamespaceId::new(9)),
            Durability::Sync,
            "no record"
        );
        let mut out = Vec::new();
        registry.encode(&mut out).unwrap();
        let mut reader = Reader::new(&out);
        assert_eq!(Registry::decode(&mut reader), Ok(registry), "roundtrip");

        for (key, value, why) in [
            (kept.clone(), vec![0], "sync has no record"),
            (
                Durability::key(NamespaceId::new(9)),
                interval.record().unwrap(),
                "no such namespace",
            ),
            (kept.clone(), vec![1, 0], "damaged"),
            (
                b"durability/\0\0\x02".to_vec(),
                interval.record().unwrap(),
                "a short key",
            ),
        ] {
            let mut bad = state.clone();
            record(&mut bad, 4, key, value);
            assert!(Registry::read(&bad).is_err(), "{why}");
        }
        let mut ledger = KvState::default();
        let name: NamespaceName = "ledger".parse().unwrap();
        let mut bytes = Vec::new();
        Namespace::new(NamespaceId::new(2), Assurance::Bft)
            .encode(&mut bytes)
            .unwrap();
        record(&mut ledger, 1, namespace_key(&name), bytes);
        record(&mut ledger, 2, kept, interval.record().unwrap());
        assert_eq!(
            Registry::read(&ledger),
            Err(Unread::Record(DecodeError::Invalid)),
            "a bft namespace syncs each write"
        );

        let kept_wire = |ids: &[u32]| {
            let mut listed = wire(&[("ledger", 1), ("payments", 2)]);
            let at = listed.len().saturating_sub(74);
            listed.truncate(at);
            listed.extend_from_slice(&u32::try_from(ids.len()).unwrap().to_le_bytes());
            for id in ids {
                listed.extend_from_slice(&id.to_le_bytes());
                interval.encode(&mut listed);
            }
            listed.extend_from_slice(&[0; 70]);
            Registry::decode(&mut Reader::new(&listed))
        };
        assert!(kept_wire(&[1, 2]).is_ok(), "in order");
        for (ids, why) in [
            (&[2, 1][..], "out of order"),
            (&[1, 1][..], "twice"),
            (&[3][..], "no such namespace"),
        ] {
            assert_eq!(kept_wire(ids), Err(DecodeError::Invalid), "{why}");
        }
    }

    #[test]
    fn a_crash_fault_tolerant_namespace_signs_as_its_record_says() {
        let mut state = KvState::default();
        let payments: NamespaceName = "payments".parse().unwrap();
        record(&mut state, 1, namespace_key(&payments), namespace(2));
        let signed = signing::key(NamespaceId::new(2));
        record(&mut state, 2, signed.clone(), vec![1]);
        let registry = Registry::read(&state).unwrap();
        assert_eq!(
            registry.protection(NamespaceId::new(2)),
            Protection::Signature(Signer::PostQuantum),
            "signed"
        );
        let mut fast = state.clone();
        record(&mut fast, 3, signed.clone(), vec![2]);
        assert_eq!(
            Registry::read(&fast)
                .unwrap()
                .protection(NamespaceId::new(2)),
            Protection::Signature(Signer::Classical),
            "signed by Ed25519"
        );
        assert_eq!(
            registry.protection(NamespaceId::DEFAULT),
            Protection::Checksum,
            "no record"
        );
        let mut out = Vec::new();
        registry.encode(&mut out).unwrap();
        assert_eq!(
            Registry::decode(&mut Reader::new(&out)),
            Ok(registry),
            "roundtrip"
        );
        for (key, value, why) in [
            (signed.clone(), Vec::new(), "no signer"),
            (signed.clone(), vec![0], "a checksum"),
            (signed.clone(), vec![1, 1], "more"),
            (
                signing::key(NamespaceId::new(9)),
                vec![1],
                "no such namespace",
            ),
            (b"signed/\0\0\x02".to_vec(), vec![1], "a short key"),
        ] {
            let mut bad = state.clone();
            record(&mut bad, 3, key, value);
            assert!(Registry::read(&bad).is_err(), "{why}");
        }
        let mut ledger = KvState::default();
        let name: NamespaceName = "ledger".parse().unwrap();
        let mut bytes = Vec::new();
        Namespace::new(NamespaceId::new(2), Assurance::Bft)
            .encode(&mut bytes)
            .unwrap();
        record(&mut ledger, 1, namespace_key(&name), bytes);
        assert_eq!(
            Registry::read(&ledger)
                .unwrap()
                .protection(NamespaceId::new(2)),
            Protection::Signature(Signer::PostQuantum),
            "a bft namespace signs without a record"
        );
        record(&mut ledger, 2, signed, vec![1]);
        assert_eq!(
            Registry::read(&ledger),
            Err(Unread::Record(DecodeError::Invalid)),
            "a bft namespace always signs"
        );

        let signed_wire = |ids: &[u32]| {
            let mut listed = wire(&[("ledger", 1), ("payments", 2)]);
            let at = listed.len().saturating_sub(70);
            listed.truncate(at);
            listed.extend_from_slice(&u32::try_from(ids.len()).unwrap().to_le_bytes());
            for id in ids {
                listed.extend_from_slice(&id.to_le_bytes());
                listed.push(1);
            }
            listed.extend_from_slice(&[0; 66]);
            Registry::decode(&mut Reader::new(&listed))
        };
        assert!(signed_wire(&[1, 2]).is_ok(), "in order");
        for (ids, why) in [
            (&[2, 1][..], "out of order"),
            (&[1, 1][..], "twice"),
            (&[3][..], "no such namespace"),
        ] {
            assert_eq!(signed_wire(ids), Err(DecodeError::Invalid), "{why}");
        }
    }

    #[test]
    fn nodes_serve_redis_clients_where_their_records_say() {
        let mut state = KvState::default();
        let two = Gateway::new(NodeId::new(2), "127.0.0.1:6380".parse().unwrap());
        let one = Gateway::new(NodeId::new(1), "[::1]:6379".parse().unwrap());
        record(&mut state, 1, two.key(), two.value());
        record(&mut state, 2, one.key(), one.value());
        let registry = Registry::read(&state).unwrap();
        assert_eq!(registry.gateway(NodeId::new(2)), Some(&two));
        assert_eq!(registry.gateway(NodeId::new(3)), None, "no record");
        assert_eq!(
            registry.gateways().collect::<Vec<_>>(),
            [&one, &two],
            "by node"
        );
        let mut out = Vec::new();
        registry.encode(&mut out).unwrap();
        assert_eq!(
            Registry::decode(&mut Reader::new(&out)),
            Ok(registry),
            "roundtrip"
        );
        let mut bad = state.clone();
        record(&mut bad, 3, b"gateway/\x01".to_vec(), one.value());
        assert!(Registry::read(&bad).is_err(), "a short key");
        let listed = |gateways: &[Gateway]| {
            let mut listed = wire(&[]);
            let at = listed.len().saturating_sub(22);
            listed.truncate(at);
            listed.extend_from_slice(&u32::try_from(gateways.len()).unwrap().to_le_bytes());
            for gateway in gateways {
                gateway.encode(&mut listed);
            }
            listed.extend_from_slice(&[0; 18]);
            Registry::decode(&mut Reader::new(&listed))
        };
        assert!(listed(&[one, two]).is_ok(), "in order");
        assert_eq!(
            listed(&[two, one]),
            Err(DecodeError::Invalid),
            "out of order"
        );
        assert_eq!(listed(&[one, one]), Err(DecodeError::Invalid), "twice");
    }

    #[test]
    fn nodes_run_judges_as_their_records_say() {
        let mut state = KvState::default();
        let two = JudgeNode::new(NodeId::new(2), Model::new([2; 32]));
        let one = JudgeNode::new(NodeId::new(1), Model::new([1; 32]));
        for (version, judge) in [(1, two), (2, one)] {
            record(
                &mut state,
                version,
                judge_key(judge.node()),
                judge.model().digest().to_vec(),
            );
        }
        let registry = Registry::read(&state).unwrap();
        assert_eq!(
            registry.judges().collect::<Vec<_>>(),
            [&one, &two],
            "by node"
        );
        let mut out = Vec::new();
        registry.encode(&mut out).unwrap();
        assert_eq!(
            Registry::decode(&mut Reader::new(&out)),
            Ok(registry),
            "roundtrip"
        );
        let mut bad = state.clone();
        record(&mut bad, 3, b"judge/\x01".to_vec(), vec![1; 32]);
        assert!(Registry::read(&bad).is_err(), "a short key");
        let listed = |judges: &[JudgeNode]| {
            let mut listed = wire(&[]);
            let at = listed.len().saturating_sub(18);
            listed.truncate(at);
            listed.extend_from_slice(&u32::try_from(judges.len()).unwrap().to_le_bytes());
            for judge in judges {
                judge.encode(&mut listed);
            }
            listed.extend_from_slice(&[0; 14]);
            Registry::decode(&mut Reader::new(&listed))
        };
        assert!(listed(&[one, two]).is_ok(), "in order");
        assert_eq!(
            listed(&[two, one]),
            Err(DecodeError::Invalid),
            "out of order"
        );
        assert_eq!(listed(&[one, one]), Err(DecodeError::Invalid), "twice");
    }

    /// A namespace's record.
    fn namespace(id: u32) -> Vec<u8> {
        let mut out = Vec::new();
        Namespace::new(NamespaceId::new(id), Assurance::Cft)
            .encode(&mut out)
            .unwrap();
        out
    }

    /// The bytes of a registry with no placements and `namespaces`, each
    /// a name and its record, in the order given.
    fn wire(namespaces: &[(&str, u32)]) -> Vec<u8> {
        let mut out = 2_u64.to_le_bytes().to_vec();
        out.extend_from_slice(&0_u32.to_le_bytes());
        out.extend_from_slice(&u32::try_from(namespaces.len()).unwrap().to_le_bytes());
        for (name, id) in namespaces {
            put_bytes(&mut out, name.as_bytes()).unwrap();
            put_bytes(&mut out, &namespace(*id)).unwrap();
        }
        // No pairs mix, every namespace syncs, none signs, none has apps,
        // anyone writes each, every call may use the default allowance, no
        // app calls out, none is searchable, no app is granted keys outside its
        // space or spent anything, no node serves Redis clients, none runs
        // a judge, and none keeps pieces, nor ever did.
        out.extend_from_slice(&[0; 78]);
        out
    }

    #[test]
    fn misnamed_or_twice_numbered_namespaces_are_rejected() {
        let payments: NamespaceName = "payments".parse().unwrap();
        let ledger: NamespaceName = "ledger".parse().unwrap();
        let mut misnamed = KvState::default();
        record(&mut misnamed, 1, b"namespace/Bad".to_vec(), namespace(1));
        assert_eq!(
            Registry::read(&misnamed),
            Err(Unread::Record(DecodeError::Invalid)),
            "misnamed"
        );
        let mut twice = KvState::default();
        record(&mut twice, 1, namespace_key(&payments), namespace(1));
        record(&mut twice, 2, namespace_key(&ledger), namespace(1));
        assert_eq!(
            Registry::read(&twice),
            Err(Unread::Record(DecodeError::Invalid)),
            "an id twice"
        );
        let mut default_id = KvState::default();
        record(&mut default_id, 1, namespace_key(&ledger), namespace(0));
        assert_eq!(
            Registry::read(&default_id),
            Err(Unread::Record(DecodeError::Invalid)),
            "the default's id"
        );
        let mut default_name = KvState::default();
        let default = NamespaceName::default_name();
        record(&mut default_name, 1, namespace_key(&default), namespace(3));
        assert_eq!(
            Registry::read(&default_name),
            Err(Unread::Record(DecodeError::Invalid)),
            "the default's name"
        );
        let decode =
            |namespaces: &[(&str, u32)]| Registry::decode(&mut Reader::new(&wire(namespaces)));
        assert!(
            decode(&[("ledger", 2), ("payments", 1)]).is_ok(),
            "in order"
        );
        for (bad, why) in [
            (&[("payments", 1), ("ledger", 2)][..], "out of order"),
            (&[("ledger", 1), ("ledger", 2)][..], "a name twice"),
            (&[("ledger", 1), ("payments", 1)][..], "an id twice"),
            (&[("default", 1)][..], "the default's name"),
            (&[("ledger", 0)][..], "the default's id"),
            (&[("Ledger", 1)][..], "a bad name"),
        ] {
            assert_eq!(decode(bad), Err(DecodeError::Invalid), "{why}");
        }
    }

    #[test]
    fn next_namespace_ids_follow_the_default() {
        assert_eq!(next_namespace(None), Ok(NamespaceId::new(1)), "first");
        let stored = 5_u32.to_le_bytes();
        assert_eq!(
            next_namespace(Some(&stored)),
            Ok(NamespaceId::new(5)),
            "stored"
        );
        assert_eq!(
            next_namespace(Some(&[1])),
            Err(DecodeError::Invalid),
            "short"
        );
    }

    #[test]
    fn misfiled_or_damaged_records_are_rejected() {
        let mut misfiled = KvState::default();
        let first = encoded(&placed(&Shard::first()));
        record(&mut misfiled, 1, shard_key(ShardId::new(7)), first);
        assert_eq!(
            Registry::read(&misfiled),
            Err(Unread::Record(DecodeError::Invalid)),
            "misfiled"
        );
        let mut damaged = KvState::default();
        record(&mut damaged, 1, shard_key(ShardId::FIRST), vec![1]);
        assert_eq!(
            Registry::read(&damaged),
            Err(Unread::Record(DecodeError::Truncated)),
            "damaged"
        );
        let mut short = KvState::default();
        record(&mut short, 1, NEXT.to_vec(), vec![1, 2]);
        assert_eq!(
            Registry::read(&short),
            Err(Unread::Record(DecodeError::Invalid)),
            "a short next"
        );
    }
}
