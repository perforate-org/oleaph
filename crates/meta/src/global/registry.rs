//! The registry's state machine: how the meta shard reads a mutation
//! against the registry as it stands, into the key-value changes that
//! record it, or refuses it.
//!
//! The registry lives in the meta shard's key-value state, so that the
//! meta shard's state certificates, and the proofs that check against
//! them, vouch for it to every shard that follows it:
//!
//! ```text
//! registry/version             the count of mutations recorded, u64
//! registry/record/<version>    the mutation that made the version
//! registry/shard/<shard>       the shard's epoch, its vouchers, and
//!                              where its members listen
//! registry/operator/<principal> an admitted operator's key
//! registry/node/<node>         a node: its key and its operator
//! registry/pledge/<node>       the key a node votes with where it is
//!                              seated next, until a committee seats it
//! registry/pledged/<node><hash> each key a node ever pledged, by its hash
//! registry/namespace/<namespace> who holds it: an operator or a shard
//! registry/name/<name>         the namespace that goes by the name
//! registry/leave/<shard><namespace> a shard's leave to take its word
//! registry/feed/<shard><namespace><operator> the span of a shard the
//!                              operator may import the namespace into
//! registry/region/<principal> where an operator's region meta listens
//! registry/requirements        what members must meet, once set
//! registry/listen/<node>       where a node listens
//! registry/span/<shard>        a shard's namespace, span, and the
//!                              epoch its span is in, if it keeps one
//! registry/split/<shard><epoch> how the shard's span changed in the
//!                              epoch: a split, or a handover
//! registry/convey/<shard>      the handover the shard is to give or take
//!                              keys by, while it is open
//! registry/conveyed/<shard>    until when the last handover the shard
//!                              gave keys by could be made
//! ```
//!
//! Versions, shards, nodes and namespaces in keys are big-endian, so that they sort
//! in order. A record is never overwritten: each mutation is one version
//! further.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::ops::Bound;

use oleaph_bft::dag::Weight;
use oleaph_bft::{
    Certified, Change, Committee, Conveyance, Directory, Disallowed, Epoch, Fault, Feeds, Grant,
    Granted, Height, Listing, Peers, Rejection, Rules, Succession, Undone, Unproved, Vouched,
    Vouchers,
};
use oleaph_codec::{DecodeError, Reader};

use crate::whole;
use oleaph_consensus::{NodeId, Peer};
use oleaph_crypto::{DualKey, Principal, VerifyingKey};
use oleaph_shard::{NamespaceId, Shard, ShardId, Split};
use oleaph_storage::{
    Command, Deadline, End, Entry, FieldedState, PagedError, Span, Stage, WriteBatch,
};

use super::anchor::{Anchor, AnchorCertificate};
use super::conveying::{ConveyanceCertificate, Turn, parties};
use super::division::DivisionCertificate;
use super::enrolment::{
    Dissent, Node, NodeCertificate, OperatorCertificate, Pledge, PledgeCertificate, Unseat, seat,
};
use super::feeding::{FeedingCertificate, feed_of, recorded};
use super::listening::{Listening, ListeningCertificate, Successor};
use super::mutation::{CharterCertificate, Mutation};
use super::namespace::{ClaimCertificate, Holder, LeaveCertificate, Named};
use super::region::{Region, RegionCertificate};
use super::requirement::{Requirements, RequirementsCertificate, Shortfall};

use crate::NamespaceName;

/// The key of the count of mutations recorded.
const VERSION: &[u8] = b"registry/version";
/// Where the record of each version is kept.
const RECORDS: &[u8] = b"registry/record/";
/// Where the standing of each shard is kept.
const SHARDS: &[u8] = b"registry/shard/";
/// Where the key of each admitted operator is kept.
const OPERATORS: &[u8] = b"registry/operator/";
/// Where each node is kept.
const NODES: &[u8] = b"registry/node/";
/// Where the key each node votes with next is kept.
const PLEDGES: &[u8] = b"registry/pledge/";
/// Where each key a node ever pledged is kept, by its hash.
const PLEDGED: &[u8] = b"registry/pledged/";
/// Where the operator of each namespace is kept.
const NAMESPACES: &[u8] = b"registry/namespace/";
/// Where each shard's leaves are kept.
const LEAVES: &[u8] = b"registry/leave/";
/// Where each shard's feeds are kept.
const FEEDS: &[u8] = b"registry/feed/";
/// Where the namespace each name names is kept.
const NAMES: &[u8] = b"registry/name/";
/// Where the region meta of each operator is kept.
const REGIONS: &[u8] = b"registry/region/";
/// Where each node listens, as its operator says.
const LISTENINGS: &[u8] = b"registry/listen/";
/// The key of what the registry requires of members, once set.
const REQUIREMENTS: &[u8] = b"registry/requirements";
/// Where the span of each shard that keeps a namespace is kept.
const SPANS: &[u8] = b"registry/span/";
/// Where each turn of each shard's span is kept, by the epoch of the span
/// it changed.
const SPLITS: &[u8] = b"registry/split/";
/// Where the open conveyance of each shard is kept.
const CONVEYANCES: &[u8] = b"registry/convey/";
/// Where the moment of each giver's last conveyance is kept.
const CONVEYED: &[u8] = b"registry/conveyed/";

/// The derivation context of which standby node takes a seat.
const SEAT_CONTEXT: &str = "oleaph 2026-12 registry standby seat";

/// What the seat of `leaving` in `committee` draws lots with.
fn seed(committee: &Committee, leaving: NodeId) -> blake3::Hasher {
    let mut hasher = blake3::Hasher::new_derive_key(SEAT_CONTEXT);
    for member in committee.members() {
        let _member = hasher.update(&member.get().to_le_bytes());
    }
    let _leaving = hasher.update(&leaving.get().to_le_bytes());
    hasher
}

/// The lot of standby node `node` for the seat of `seed`: the node with
/// the least takes the seat.
fn drawn(seed: &blake3::Hasher, node: NodeId) -> [u8; 32] {
    let mut hasher = seed.clone();
    let _node = hasher.update(&node.get().to_le_bytes());
    *hasher.finalize().as_bytes()
}

/// Where the last ledger anchored of each shard is kept.
const ANCHORS: &[u8] = b"registry/anchor/";

/// The key of `shard`'s anchor.
fn anchor_key(shard: ShardId) -> Vec<u8> {
    [ANCHORS, &shard.get().to_be_bytes()].concat()
}

/// The key of the record of `version`.
fn record_key(version: u64) -> Vec<u8> {
    [RECORDS, &version.to_be_bytes()].concat()
}

/// The key of the standing of `shard`.
pub(super) fn shard_key(shard: ShardId) -> Vec<u8> {
    [SHARDS, &shard.get().to_be_bytes()].concat()
}

/// The key of `shard`'s span.
pub(super) fn span_key(shard: ShardId) -> Vec<u8> {
    [SPANS, &shard.get().to_be_bytes()].concat()
}

/// The prefix of `shard`'s splits.
fn splits_key(shard: ShardId) -> Vec<u8> {
    [SPLITS, &shard.get().to_be_bytes()].concat()
}

/// The key of the turn `shard`'s span took in `epoch`.
pub(super) fn split_key(shard: ShardId, epoch: oleaph_shard::Epoch) -> Vec<u8> {
    [splits_key(shard).as_slice(), &epoch.get().to_be_bytes()].concat()
}

/// The key of `shard`'s open conveyance.
fn conveyance_key(shard: ShardId) -> Vec<u8> {
    [CONVEYANCES, &shard.get().to_be_bytes()].concat()
}

/// The key of the moment of the last conveyance `giver` was to give by.
fn conveyed_key(giver: ShardId) -> Vec<u8> {
    [CONVEYED, &giver.get().to_be_bytes()].concat()
}

/// The key of `operator`'s key.
fn operator_key(operator: Principal) -> Vec<u8> {
    [OPERATORS, operator.as_bytes()].concat()
}

/// The key of `operator`'s region meta.
pub(super) fn region_key(operator: Principal) -> Vec<u8> {
    [REGIONS, operator.as_bytes()].concat()
}

/// The key of node `node`.
fn listening_key(node: NodeId) -> Vec<u8> {
    [LISTENINGS, &node.get().to_be_bytes()].concat()
}

/// The key of node `node`.
fn node_key(node: NodeId) -> Vec<u8> {
    [NODES, &node.get().to_be_bytes()].concat()
}

/// The key of the key `node` votes with next.
fn pledge_key(node: NodeId) -> Vec<u8> {
    [PLEDGES, &node.get().to_be_bytes()].concat()
}

/// The derivation context of the hash a pledged key is kept by.
const PLEDGED_CONTEXT: &str = "oleaph 2026-12 registry pledged key";

/// The key of the record that `node` pledged `key`.
fn pledged_key(node: NodeId, key: &VerifyingKey) -> Vec<u8> {
    let hash = blake3::derive_key(PLEDGED_CONTEXT, &encoded(|out| key.encode(out)));
    [PLEDGED, &node.get().to_be_bytes(), &hash].concat()
}

/// The key of the namespace named `name`.
pub(super) fn name_key(name: &NamespaceName) -> Vec<u8> {
    [NAMES, name.as_str().as_bytes()].concat()
}

/// The key of who holds `namespace`.
pub(super) fn namespace_key(namespace: NamespaceId) -> Vec<u8> {
    [NAMESPACES, &namespace.get().to_be_bytes()].concat()
}

/// The prefix of `shard`'s leaves.
fn leaves_key(shard: ShardId) -> Vec<u8> {
    [LEAVES, &shard.get().to_be_bytes()].concat()
}

/// The key of `shard`'s leave to take `namespace`'s word.
fn leave_key(shard: ShardId, namespace: NamespaceId) -> Vec<u8> {
    [leaves_key(shard).as_slice(), &namespace.get().to_be_bytes()].concat()
}

/// Where a shard stands: the epoch it is in, who vouches for it in that
/// epoch, and where they listen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Standing {
    epoch: Epoch,
    vouchers: Vouchers,
    peers: BTreeMap<NodeId, Peer>,
}

impl Standing {
    /// In `epoch`, vouched for by `vouchers`, who listen at `peers`.
    #[must_use]
    pub const fn new(epoch: Epoch, vouchers: Vouchers, peers: BTreeMap<NodeId, Peer>) -> Self {
        Self {
            epoch,
            vouchers,
            peers,
        }
    }

    /// The standing after `succession`, if a quorum of this one's
    /// committee closed its epoch so.
    fn after(&self, succession: &Succession) -> Result<Self, Rejection> {
        Ok(Self::new(
            succession.epoch(),
            succession.follow(&self.vouchers, self.epoch)?,
            succession.peers().collect(),
        ))
    }

    /// Where each member of the epoch's committee listens, and the key
    /// it proves itself with.
    #[must_use]
    pub const fn peers(&self) -> &BTreeMap<NodeId, Peer> {
        &self.peers
    }

    /// The epoch.
    #[must_use]
    pub const fn epoch(&self) -> Epoch {
        self.epoch
    }

    /// The committee of the epoch, and the domain it signs in.
    #[must_use]
    pub const fn vouchers(&self) -> &Vouchers {
        &self.vouchers
    }

    /// The epoch, `u64`, the vouchers, then each member's node, `u64`,
    /// and peer, in the committee's order: what the registry keeps of
    /// the shard.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = self.epoch.get().to_le_bytes().to_vec();
        // Writing to a vector does not fail, and a committee read from a
        // mutation holds fewer members than a `u32` counts.
        let _written = self.vouchers.encode(&mut bytes);
        for (node, peer) in &self.peers {
            bytes.extend_from_slice(&node.get().to_le_bytes());
            peer.encode(&mut bytes);
        }
        bytes
    }

    /// Reads what [`Standing::to_bytes`] wrote: a peer for each member
    /// of the committee.
    ///
    /// # Errors
    ///
    /// When the bytes are cut short, go on past it, or name no committee.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, DecodeError> {
        whole(bytes, |reader| {
            let epoch = Epoch::new(reader.read()?);
            let vouchers = Vouchers::decode(reader)?;
            let peers = vouchers
                .committee()
                .members()
                .map(|member| read_peer(reader, member))
                .collect::<Result<_, _>>()?;
            Ok(Self::new(epoch, vouchers, peers))
        })
    }
}

/// Reads `member`'s node, `u64`, and its peer.
fn read_peer(reader: &mut Reader<'_>, member: NodeId) -> Result<(NodeId, Peer), DecodeError> {
    if NodeId::new(reader.read()?) == member {
        Ok((member, Peer::decode(reader)?))
    } else {
        Err(DecodeError::Invalid)
    }
}

/// The side whose consent a mutation lacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Side {
    /// The meta shard's committee of today.
    Meta,
    /// A shard's committee of today.
    Committee,
}

impl fmt::Display for Side {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Meta => "the meta shard's committee",
            Self::Committee => "the committee of today",
        })
    }
}

/// Why the registry does not take a mutation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Refusal {
    /// The command is not a mutation.
    #[error("not a mutation: {0}")]
    Garbled(DecodeError),
    /// What the registry records could not be read: this replica failed.
    #[error(transparent)]
    Fault(#[from] Fault),
    /// A charter of the meta shard, which its first committee charters.
    #[error("the meta shard is chartered by its first committee")]
    Meta,
    /// A charter of a shard chartered before: an id is handed out once.
    #[error("{0} is chartered already")]
    Taken(ShardId),
    /// A change of a shard never chartered.
    #[error("{0} is not chartered")]
    Unknown(ShardId),
    /// A shard the registry records in an earlier epoch than the one it
    /// decides in: the registry has not recorded its last change yet.
    #[error("the registry records {0} in {1}")]
    Behind(ShardId, Epoch),
    /// A side that bears the mutation's risk does not consent to it.
    #[error("{side} does not consent: {rejection}")]
    Unendorsed {
        /// The side.
        side: Side,
        /// What is wrong with its signatures.
        rejection: Rejection,
    },
    /// The registry holds as many versions as a `u64` counts.
    #[error("the registry's versions are exhausted")]
    Exhausted,
    /// What the registry holds does not read.
    #[error("the registry does not read: {0}")]
    Unreadable(DecodeError),
    /// An operator admitted before.
    #[error("{0} is admitted already")]
    Admitted(Principal),
    /// An operator no one admitted.
    #[error("{0} is not an admitted operator")]
    Stranger(Principal),
    /// An operator that does not sign what it must.
    #[error("{0} does not consent")]
    Unvouched(Principal),
    /// A node recorded before: a node is its operator's for good.
    #[error("node {0} is recorded already")]
    Recorded(NodeId),
    /// A member that never said it votes with the key it is seated under.
    #[error("node {0} did not say it votes with that key")]
    Unseated(NodeId),
    /// A key the node pledged before: it seats the node once.
    #[error("node {0} pledged that key before")]
    Pledged(NodeId),
    /// A pledge its node did not sign.
    #[error("node {0} does not consent")]
    Unsigned(NodeId),
    /// A committee that seats two nodes of one operator, which may fail
    /// together.
    #[error("{0} runs two of the members")]
    Crowded(Principal),
    /// A committee that falls short of what the registry requires.
    #[error("the committee falls short: {0}")]
    Unfit(Shortfall),
    /// A node no operator vouched for.
    #[error("node {0} is not recorded")]
    Unrecorded(NodeId),
    /// A namespace held before: a namespace is its holder's for good.
    #[error("namespace {0} is held already")]
    Claimed(NamespaceId),
    /// A name a namespace goes by already.
    #[error("the name {0} is taken")]
    Named(NamespaceName),
    /// A namespace no operator claims.
    #[error("namespace {0} is not claimed")]
    Unclaimed(NamespaceId),
    /// A leave or a feed for the meta shard, which keeps only the
    /// registry.
    #[error("the meta shard takes no namespace's word or keys")]
    Registry,
    /// A leave the shard has already.
    #[error("{shard} takes namespace {namespace}'s word already")]
    Left {
        /// The shard.
        shard: ShardId,
        /// The namespace.
        namespace: NamespaceId,
    },
    /// A split of a shard that keeps no namespace: the meta shard, or one
    /// chartered without one.
    #[error("{0} keeps no span to split")]
    Unspanned(ShardId),
    /// A split at a key outside the shard's span, or not after its start,
    /// or of a span in another epoch than the shard's is in.
    #[error("the split does not fit {0}'s span")]
    Astray(ShardId),
    /// A ledger no later than the one the registry anchors of the
    /// shard: an anchor never goes back.
    #[error("{shard} is anchored at {height} already")]
    Anchored {
        /// The shard.
        shard: ShardId,
        /// The height anchored.
        height: Height,
    },
    /// A split or another handover of a shard whose handover is open: the
    /// giver's state settles it first.
    #[error("{0} is handing keys over, or taking them")]
    Conveying(ShardId),
    /// A proof of a shard that is to give no keys away.
    #[error("{0} has no keys to give away")]
    Settled(ShardId),
    /// A proof of the giver of a handover that may still be made.
    #[error("{0} may still give its keys away")]
    Undecided(ShardId),
    /// A proof that does not show what it claims.
    #[error("the proof shows nothing: {0}")]
    Unproved(Unproved),
    /// A region or requirements no newer than those recorded: each word
    /// says more than the one before it.
    #[error("the serial is not past {held}")]
    Outdated {
        /// The serial recorded.
        held: u64,
    },
}

/// The registry of the global meta shard: what its rules allow, from the
/// meta shard's id and its first committee.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registry {
    meta: ShardId,
    first: Standing,
}

impl Registry {
    /// The registry of meta shard `meta`, whose charter names `first`.
    #[must_use]
    pub fn new(meta: ShardId, first: &Change) -> Self {
        Self {
            meta,
            first: Standing::new(
                first.epoch(),
                Vouchers::first(meta, first),
                first.peers().clone(),
            ),
        }
    }

    /// The count of mutations `kv` records: its version.
    ///
    /// # Errors
    ///
    /// When what `kv` holds is not a count.
    pub fn version(kv: &FieldedState) -> Result<u64, Refusal> {
        kv.get(VERSION)?.as_deref().map_or(Ok(0), version_of)
    }

    /// The mutation that made `version` of the registry in `kv`, if it
    /// reached it.
    ///
    /// # Errors
    ///
    /// When what `kv` holds of it does not read.
    pub fn recorded(kv: &FieldedState, version: u64) -> Result<Option<Mutation>, Refusal> {
        kv.get(&record_key(version))?
            .map(|bytes| Mutation::decode(&bytes).map_err(Refusal::Unreadable))
            .transpose()
    }

    /// Where `shard` stands in `kv`, if it is chartered: the meta shard
    /// is, with its first committee, before the first record writes it down.
    ///
    /// # Errors
    ///
    /// When what `kv` holds of it does not read.
    pub fn standing(&self, kv: &FieldedState, shard: ShardId) -> Result<Option<Standing>, Refusal> {
        match kv.get(&shard_key(shard))? {
            Some(bytes) => Standing::from_bytes(&bytes)
                .map(Some)
                .map_err(Refusal::Unreadable),
            None if shard == self.meta => Ok(Some(self.first.clone())),
            None => Ok(None),
        }
    }

    /// Where every chartered shard stands in `kv`, the meta shard among
    /// them.
    ///
    /// # Errors
    ///
    /// When what `kv` holds of a shard does not read.
    pub fn shards(&self, kv: &FieldedState) -> Result<BTreeMap<ShardId, Standing>, Refusal> {
        let mut shards = Self::recorded_shards(kv)?;
        let _meta = shards
            .entry(self.meta)
            .or_insert_with(|| self.first.clone());
        Ok(shards)
    }

    /// Where every shard `kv` records stands: every chartered one, and
    /// the meta shard once anything is recorded.
    ///
    /// # Errors
    ///
    /// When what `kv` holds of a shard does not read.
    pub fn recorded_shards(kv: &FieldedState) -> Result<BTreeMap<ShardId, Standing>, Refusal> {
        let mut shards = BTreeMap::new();
        for record in records(kv, SHARDS) {
            let (key, bytes) = record?;
            let (shard, standing) = shard_of(&key, &bytes)?;
            drop(shards.insert(shard, standing));
        }
        Ok(shards)
    }

    /// The key of `operator`, if `kv` records it admitted.
    ///
    /// # Errors
    ///
    /// When what `kv` holds of it does not read.
    pub fn operator(kv: &FieldedState, operator: Principal) -> Result<Option<DualKey>, Refusal> {
        kv.get(&operator_key(operator))?
            .map(|bytes| whole(&bytes, DualKey::decode))
            .transpose()
            .map_err(Refusal::Unreadable)
    }

    /// Node `node`, if `kv` records it.
    ///
    /// # Errors
    ///
    /// When what `kv` holds of it does not read.
    pub fn node(kv: &FieldedState, node: NodeId) -> Result<Option<Node>, Refusal> {
        kv.get(&node_key(node))?
            .map(|bytes| whole(&bytes, Node::decode))
            .transpose()
            .map_err(Refusal::Unreadable)
    }

    /// Who holds `namespace`, if `kv` records it.
    ///
    /// # Errors
    ///
    /// When what `kv` holds of it does not read.
    pub fn namespace(kv: &FieldedState, namespace: NamespaceId) -> Result<Option<Holder>, Refusal> {
        kv.get(&namespace_key(namespace))?
            .map(|bytes| whole(&bytes, Holder::decode))
            .transpose()
            .map_err(Refusal::Unreadable)
    }

    /// The namespace named `name`, if `kv` records it.
    ///
    /// # Errors
    ///
    /// When what `kv` holds of it does not read.
    pub fn named(kv: &FieldedState, name: &NamespaceName) -> Result<Option<NamespaceId>, Refusal> {
        kv.get(&name_key(name))?
            .map(|bytes| whole(&bytes, read_id))
            .transpose()
            .map_err(Refusal::Unreadable)
    }

    /// What recording `holder` holds `namespace` writes, if neither its
    /// id nor its name is taken in `kv`.
    fn hold(kv: &FieldedState, namespace: &Named, holder: Holder) -> Result<WriteBatch, Refusal> {
        if Self::namespace(kv, namespace.id())?.is_some() {
            return Err(Refusal::Claimed(namespace.id()));
        }
        if Self::named(kv, namespace.name())?.is_some() {
            return Err(Refusal::Named(namespace.name().clone()));
        }
        Ok(WriteBatch::new()
            .put(namespace_key(namespace.id()), holder.to_bytes())
            .put(
                name_key(namespace.name()),
                namespace.id().get().to_le_bytes().to_vec(),
            ))
    }

    /// The namespaces whose word `shard` takes, as `kv` records them.
    ///
    /// # Errors
    ///
    /// When what `kv` holds of them does not read.
    pub fn leaves(kv: &FieldedState, shard: ShardId) -> Result<BTreeSet<NamespaceId>, Refusal> {
        let prefix = leaves_key(shard);
        records(kv, &prefix)
            .map(|record| left_of(&prefix, &record?.0))
            .collect()
    }

    /// Who may import keys into `shard`, and where, as `kv` records it.
    ///
    /// # Errors
    ///
    /// When what `kv` holds of them does not read.
    pub fn feeds(kv: &FieldedState, shard: ShardId) -> Result<Feeds, Refusal> {
        let prefix = [FEEDS, &shard.get().to_be_bytes()].concat();
        records(kv, &prefix)
            .map(|record| {
                let (key, bytes) = record?;
                feed_of(FEEDS, &key, &bytes)
                    .map(|(_, feed)| feed)
                    .ok_or(Refusal::Unreadable(DecodeError::Invalid))
            })
            .collect()
    }

    /// What `mutation` writes, if the registry in `kv` allows it.
    fn check(&self, kv: &FieldedState, mutation: &Mutation) -> Result<WriteBatch, Refusal> {
        match mutation {
            Mutation::Charter(certificate) => {
                let (shard, standing) = self.charter(kv, certificate)?;
                let batch = match certificate.charter().holding() {
                    Some((namespace, holder)) => Self::hold(kv, namespace, holder)?.put(
                        span_key(shard),
                        encoded(|out| Shard::whole(namespace.id(), shard).encode(out)),
                    ),
                    None => WriteBatch::new(),
                };
                Ok(batch.put(shard_key(shard), standing.to_bytes()))
            }
            Mutation::Change { shard, succession } => {
                let today = self.standing(kv, *shard)?.ok_or(Refusal::Unknown(*shard))?;
                let standing =
                    today
                        .after(succession)
                        .map_err(|rejection| Refusal::Unendorsed {
                            side: Side::Committee,
                            rejection,
                        })?;
                let committee = standing.vouchers().committee();
                let before = today.vouchers().committee();
                // The same members keep their seats, whatever the registry
                // requires of others since.
                if !before.members().eq(committee.members()) {
                    let _seated = fit(kv, committee)?;
                }
                Self::arrive(kv, before, committee)?;
                let batch = WriteBatch::new().put(shard_key(*shard), standing.to_bytes());
                seats(committee).try_fold(batch, |batch, seat| Self::redeem(kv, batch, &seat))
            }
            Mutation::Operator(certificate) => self.admit(kv, certificate),
            Mutation::Node(certificate) => self.vouch(kv, certificate),
            Mutation::Claim(certificate) => self.claim(kv, certificate),
            Mutation::Leave(certificate) => self.leave(kv, certificate),
            Mutation::Locate(certificate) => self.locate(kv, certificate),
            Mutation::Require(certificate) => self.require(kv, certificate),
            Mutation::Listen(certificate) => self.listen(kv, certificate),
            Mutation::Split(certificate) => self.split(kv, certificate),
            Mutation::Feed(certificate) => self.feed(kv, certificate),
            Mutation::Anchor(certificate) => self.anchor_with(kv, certificate),
            Mutation::Convey(certificate) => self.convey(kv, certificate),
            Mutation::Settle(giver) => self.settle(kv, giver),
            Mutation::Pledge(certificate) => self.pledge(kv, certificate),
        }
    }

    /// Checks that each member of `next` that `today` does not seat pledged
    /// the key it is seated under. The keys of the others are for the
    /// committee of today to know, which posted them in its blocks, or
    /// seats them anew under what they pledged.
    ///
    /// # Errors
    ///
    /// [`Refusal::Unseated`] of one that never pledged that key.
    fn arrive(kv: &FieldedState, today: &Committee, next: &Committee) -> Result<(), Refusal> {
        seats(next)
            .filter(|seat| today.key(seat.node()).is_none())
            .try_for_each(|seat| {
                kv.get(&pledged_key(seat.node(), seat.key()))?
                    .map(drop)
                    .ok_or_else(|| Refusal::Unseated(seat.node()))
            })
    }

    /// `batch`, after which `pledge`, whose node a committee seated so,
    /// seats it nowhere else. The node may have pledged another since, or
    /// have posted the key to the committee alone.
    fn redeem(
        kv: &FieldedState,
        batch: WriteBatch,
        pledge: &Pledge,
    ) -> Result<WriteBatch, Refusal> {
        let node = pledge.node();
        Ok(if Self::pledged(kv, node)?.as_ref() == Some(pledge) {
            batch.delete(pledge_key(node))
        } else {
            batch
        })
    }

    /// The key node `node` votes with where it is seated next, if it
    /// pledged one that no committee seated it under yet.
    ///
    /// # Errors
    ///
    /// When what `kv` holds of it does not read.
    pub fn pledged(kv: &FieldedState, node: NodeId) -> Result<Option<Pledge>, Refusal> {
        kv.get(&pledge_key(node))?
            .map(|bytes| whole(&bytes, Pledge::decode))
            .transpose()
            .map_err(Refusal::Unreadable)
    }

    /// Whether the registry in `kv` would take `pledge` of its node, which
    /// is enrolled under `enrolment`: it records the node so, and the node
    /// never pledged that key.
    ///
    /// # Errors
    ///
    /// When what `kv` holds of the node does not read.
    pub(super) fn awaits(
        kv: &FieldedState,
        pledge: &Pledge,
        enrolment: &VerifyingKey,
    ) -> Result<bool, Refusal> {
        let node = Self::node(kv, pledge.node())?;
        let ever = kv.get(&pledged_key(pledge.node(), pledge.key()))?;
        Ok(ever.is_none() && node.is_some_and(|node| node.enrolled(enrolment)))
    }

    /// What the pledge `certificate` names writes, if the registry in
    /// `kv` allows it: it takes the place of the one the node made before.
    fn pledge(
        &self,
        kv: &FieldedState,
        certificate: &PledgeCertificate,
    ) -> Result<WriteBatch, Refusal> {
        let id = certificate.node();
        let node = Self::node(kv, id)?.ok_or(Refusal::Unrecorded(id))?;
        let pledge = certificate
            .verified(&node, self.meta(kv)?.domain())
            .ok_or(Refusal::Unsigned(id))?;
        let ever = pledged_key(id, pledge.key());
        if kv.get(&ever)?.is_some() {
            return Err(Refusal::Pledged(id));
        }
        Ok(WriteBatch::new()
            .put(pledge_key(id), encoded(|out| pledge.encode(out)))
            .put(ever, Vec::new()))
    }

    /// The last ledger of `shard` that `kv` anchors, if any.
    ///
    /// # Errors
    ///
    /// When what `kv` holds of it does not read.
    pub fn anchor(kv: &FieldedState, shard: ShardId) -> Result<Option<Anchor>, Refusal> {
        kv.get(&anchor_key(shard))?
            .map(|bytes| whole(&bytes, Anchor::decode))
            .transpose()
            .map_err(Refusal::Unreadable)
    }

    /// What anchoring the ledger of `certificate` writes, if the
    /// registry in `kv` allows it: more than `f` of the shard's
    /// committee of today say they applied it, and it is past the one
    /// anchored before.
    fn anchor_with(
        &self,
        kv: &FieldedState,
        certificate: &AnchorCertificate,
    ) -> Result<WriteBatch, Refusal> {
        let shard = certificate.shard();
        let today = self.standing(kv, shard)?.ok_or(Refusal::Unknown(shard))?;
        certificate
            .consented(today.vouchers())
            .map_err(|rejection| Refusal::Unendorsed {
                side: Side::Committee,
                rejection,
            })?;
        let anchor = certificate.anchor(today.epoch());
        if let Some(held) = Self::anchor(kv, shard)?
            && !held.before(&anchor)
        {
            return Err(Refusal::Anchored {
                shard,
                height: held.applied().height(),
            });
        }
        Ok(WriteBatch::new().put(anchor_key(shard), encoded(|out| anchor.encode(out))))
    }

    /// The namespace, span and span's epoch of `shard`, if `kv` records
    /// that it keeps one.
    ///
    /// # Errors
    ///
    /// When what `kv` holds of it does not read.
    pub fn span(kv: &FieldedState, shard: ShardId) -> Result<Option<Shard>, Refusal> {
        kv.get(&span_key(shard))?
            .map(|bytes| whole(&bytes, Shard::decode))
            .transpose()
            .map_err(Refusal::Unreadable)
    }

    /// What splitting the shard `certificate` names writes, if the
    /// registry in `kv` allows it: both halves' spans, in the next epoch,
    /// and the new shard, under one id past every id the registry
    /// records, decided from its first epoch by the shard's committee of
    /// today under keys of their own there, taking the word of the
    /// namespaces the shard takes.
    fn split(
        &self,
        kv: &FieldedState,
        certificate: &DivisionCertificate,
    ) -> Result<WriteBatch, Refusal> {
        let shard = certificate.shard();
        let today = self.standing(kv, shard)?.ok_or(Refusal::Unknown(shard))?;
        let kept = Self::free(kv, shard)?;
        let heirs = certificate
            .consented(today.vouchers())
            .map_err(|rejection| Refusal::Unendorsed {
                side: Side::Committee,
                rejection,
            })?;
        let right = Self::fresh(kv)?;
        let halves = certificate
            .halves(&kept, right)
            .ok_or(Refusal::Astray(shard))?;
        let first = Change::new(Epoch::FIRST, heirs.clone(), today.peers().clone())
            .ok_or(Refusal::Unreadable(DecodeError::Invalid))?;
        let standing = Standing::new(
            Epoch::FIRST,
            Vouchers::first(right, &first),
            first.peers().clone(),
        );
        let split = Turn::Split(Split::new(halves.right().start(), right, kept.epoch()));
        let feeds = Self::feeds(kv, shard)?;
        let batch = Self::leaves(kv, shard)?.into_iter().fold(
            WriteBatch::new()
                .put(
                    split_key(shard, kept.epoch()),
                    encoded(|out| split.encode(out)),
                )
                .put(span_key(shard), encoded(|out| halves.left().encode(out)))
                .put(span_key(right), encoded(|out| halves.right().encode(out)))
                .put(shard_key(right), standing.to_bytes()),
            |batch, namespace| batch.put(leave_key(right, namespace), Vec::new()),
        );
        // The new shard takes the imports the shard takes, as it takes
        // the word the shard takes.
        Ok(feeds
            .iter()
            .fold(batch, |batch, feed| recorded(batch, FEEDS, right, &feed)))
    }

    /// The conveyance that `shard` is to give or take keys by, if `kv`
    /// holds one open.
    ///
    /// # Errors
    ///
    /// When what `kv` holds of it does not read.
    pub fn conveyance(kv: &FieldedState, shard: ShardId) -> Result<Option<Conveyance>, Refusal> {
        kv.get(&conveyance_key(shard))?
            .map(|bytes| whole(&bytes, Conveyance::decode))
            .transpose()
            .map_err(Refusal::Unreadable)
    }

    /// The span of `shard`, which may change: it keeps one, and no
    /// conveyance of it is open.
    fn free(kv: &FieldedState, shard: ShardId) -> Result<Shard, Refusal> {
        let kept = Self::span(kv, shard)?.ok_or(Refusal::Unspanned(shard))?;
        if Self::conveyance(kv, shard)?.is_some() {
            return Err(Refusal::Conveying(shard));
        }
        Ok(kept)
    }

    /// What opening the conveyance of `certificate` writes, if the
    /// registry in `kv` allows it: both shards' committees consent, and
    /// [`Registry::opens`] says so.
    fn convey(
        &self,
        kv: &FieldedState,
        certificate: &ConveyanceCertificate,
    ) -> Result<WriteBatch, Refusal> {
        let [giver, taker] = certificate.parties();
        let standing = |shard| self.standing(kv, shard)?.ok_or(Refusal::Unknown(shard));
        let (from, to) = (standing(giver)?, standing(taker)?);
        let conveyance = certificate
            .consented(from.vouchers(), to.vouchers())
            .map_err(|rejection| Refusal::Unendorsed {
                side: Side::Committee,
                rejection,
            })?;
        Self::opens(kv, conveyance)?;
        let until = conveyance.until().millis().to_le_bytes().to_vec();
        let batch = WriteBatch::new().put(conveyed_key(giver), until);
        Ok(parties(conveyance).into_iter().fold(batch, |batch, shard| {
            batch.put(conveyance_key(shard), encoded(|out| conveyance.encode(out)))
        }))
    }

    /// Whether the registry in `kv` opens `conveyance`, once both shards'
    /// committees consent to it: their spans are as it says and in no other
    /// conveyance, and it may be made until later than the giver's last, so
    /// that no consent opens one twice.
    ///
    /// # Errors
    ///
    /// Why it does not.
    pub fn opens(kv: &FieldedState, conveyance: &Conveyance) -> Result<(), Refusal> {
        let [giver, taker] = parties(conveyance);
        let spans = (Self::free(kv, giver)?, Self::free(kv, taker)?);
        if conveyance.handover(&spans.0, &spans.1).is_none() {
            return Err(Refusal::Astray(giver));
        }
        if let Some(bytes) = kv.get(&conveyed_key(giver))? {
            let held = version_of(&bytes)?;
            if conveyance.until().millis() <= held {
                return Err(Refusal::Outdated { held });
            }
        }
        Ok(())
    }

    /// Whether the registry in `kv` settles an open conveyance by `giver`,
    /// a proof of its giver's state, whose shard stands as `standing` says.
    ///
    /// # Errors
    ///
    /// When no conveyance of the giver is open, or the proof does not
    /// check.
    pub fn settles(
        kv: &FieldedState,
        giver: &Certified,
        standing: &Standing,
    ) -> Result<bool, Refusal> {
        let (_, done) = Self::given(kv, giver, standing.vouchers())?;
        Ok(!matches!(done, Given::Open))
    }

    /// The open conveyance of the shard whose state `giver` proves to
    /// `vouchers`, and what it did of it.
    fn given(
        kv: &FieldedState,
        giver: &Certified,
        vouchers: &Vouchers,
    ) -> Result<(Conveyance, Given), Refusal> {
        let shard = giver.claimed();
        let conveyance = Self::conveyance(kv, shard)?
            .filter(|conveyance| conveyance.giver() == shard)
            .ok_or(Refusal::Settled(shard))?;
        let vouched =
            giver
                .open(vouchers, Weight::Quorum)
                .map_err(|rejection| Refusal::Unendorsed {
                    side: Side::Committee,
                    rejection,
                })?;
        let done = given(&conveyance, &vouched).map_err(Refusal::Unproved)?;
        Ok((conveyance, done))
    }

    /// What settling the open conveyance of the giver whose state `giver`
    /// proves writes: both shards' spans and turns if it gave the keys
    /// away, and nothing of it if it never will.
    fn settle(&self, kv: &FieldedState, giver: &Certified) -> Result<WriteBatch, Refusal> {
        let shard = giver.claimed();
        let today = self.standing(kv, shard)?.ok_or(Refusal::Unknown(shard))?;
        let (conveyance, done) = Self::given(kv, giver, today.vouchers())?;
        let settled = parties(&conveyance)
            .into_iter()
            .fold(WriteBatch::new(), |batch, party| {
                batch.delete(conveyance_key(party))
            });
        match done {
            Given::Never => Ok(settled),
            Given::Open => Err(Refusal::Undecided(shard)),
            Given::Away => {
                let span = |party| Self::span(kv, party)?.ok_or(Refusal::Unspanned(party));
                let before = (span(shard)?, span(conveyance.taker())?);
                let after = conveyance
                    .handover(&before.0, &before.1)
                    .ok_or(Refusal::Astray(shard))?;
                let turns = [(&before.0, after.from()), (&before.1, after.to())];
                Ok(turns.into_iter().fold(settled, |batch, (was, is)| {
                    let turn = Turn::Handed(is.clone());
                    batch
                        .put(span_key(is.id()), encoded(|out| is.encode(out)))
                        .put(
                            split_key(was.id(), was.epoch()),
                            encoded(|out| turn.encode(out)),
                        )
                }))
            }
        }
    }

    /// One past the greatest id of a shard `kv` records: an id no shard
    /// had, which no later one has either.
    fn fresh(kv: &FieldedState) -> Result<ShardId, Refusal> {
        let recorded = Self::recorded_shards(kv)?;
        let last = recorded.keys().next_back().map_or(0, |shard| shard.get());
        last.checked_add(1)
            .map(ShardId::new)
            .ok_or(Refusal::Exhausted)
    }

    /// The node to seat in `leaving`'s place in `committee`, a shard's
    /// committee of today, and where it listens, if any fits: a standby
    /// node, one recorded that sits neither in `committee` nor in any
    /// committee the registry in `kv` records and whose operator said
    /// where it listens, with which the committee fits what the registry
    /// requires, as a change would have to.
    ///
    /// Of those that fit it is the one the committee and `leaving` draw,
    /// the one with the least hash over them and its id: every member that reads the same standby nodes names
    /// the same one, and no node is first in line for every seat, as the
    /// one of the least id would be.
    ///
    /// # Errors
    ///
    /// When what `kv` holds does not read.
    pub fn replacement(
        kv: &FieldedState,
        committee: &Committee,
        leaving: NodeId,
    ) -> Result<Option<Successor>, Refusal> {
        let seated: BTreeSet<NodeId> = Self::recorded_shards(kv)?
            .values()
            .flat_map(|standing| standing.vouchers().committee().members())
            .chain(committee.members())
            .collect();
        let seed = seed(committee, leaving);
        let mut best: Option<([u8; 32], Successor)> = None;
        for record in records(kv, NODES) {
            let (_, bytes) = record?;
            let node = whole(&bytes, Node::decode).map_err(Refusal::Unreadable)?;
            if seated.contains(&node.id()) {
                continue;
            }
            let lot = drawn(&seed, node.id());
            if best.as_ref().is_some_and(|(least, _)| lot.ge(least)) {
                continue;
            }
            let Some(pledge) = Self::pledged(kv, node.id())? else {
                continue;
            };
            let Some(next) = node.replacing(committee, leaving, pledge.key().clone()) else {
                continue;
            };
            let Some(listening) = Self::listening(kv, node.id())? else {
                continue;
            };
            match fit(kv, &next) {
                Ok(_) => best = Some((lot, Successor::new(next, listening))),
                Err(Refusal::Fault(fault)) => return Err(fault.into()),
                Err(_) => {}
            }
        }
        Ok(best.map(|(_, successor)| successor))
    }

    /// Where node `node` listens, if its operator said.
    ///
    /// # Errors
    ///
    /// When what `kv` holds of it does not read.
    pub fn listening(kv: &FieldedState, node: NodeId) -> Result<Option<Listening>, Refusal> {
        kv.get(&listening_key(node))?
            .map(|bytes| whole(&bytes, Listening::decode))
            .transpose()
            .map_err(Refusal::Unreadable)
    }

    /// What recording where the node `certificate` names listens writes,
    /// if the registry in `kv` allows it.
    fn listen(
        &self,
        kv: &FieldedState,
        certificate: &ListeningCertificate,
    ) -> Result<WriteBatch, Refusal> {
        let (node, serial) = certificate.subject();
        let operator = Self::node(kv, node)?
            .ok_or(Refusal::Unrecorded(node))?
            .operator();
        let key = Self::operator(kv, operator)?.ok_or(Refusal::Stranger(operator))?;
        if let Some(held) = Self::listening(kv, node)?
            && held.serial() >= serial
        {
            return Err(Refusal::Outdated {
                held: held.serial(),
            });
        }
        let bytes = certificate
            .vouched(&key, self.meta(kv)?.domain())
            .ok_or(Refusal::Unvouched(operator))?;
        Ok(WriteBatch::new().put(listening_key(node), bytes))
    }

    /// What the registry in `kv` requires of members: what the meta
    /// shard's committee set last, or [`Requirements::none`].
    ///
    /// # Errors
    ///
    /// When what `kv` holds of it does not read.
    pub fn requirements(kv: &FieldedState) -> Result<Requirements, Refusal> {
        kv.get(REQUIREMENTS)?
            .map(|bytes| whole(&bytes, Requirements::decode))
            .transpose()
            .map(|set| set.unwrap_or_else(Requirements::none))
            .map_err(Refusal::Unreadable)
    }

    /// What setting the requirements `certificate` names writes, if the
    /// registry in `kv` allows it.
    fn require(
        &self,
        kv: &FieldedState,
        certificate: &RequirementsCertificate,
    ) -> Result<WriteBatch, Refusal> {
        let held = Self::requirements(kv)?;
        if !certificate.supersedes(&held) {
            return Err(Refusal::Outdated {
                held: held.serial(),
            });
        }
        let bytes = certificate
            .consented(&self.meta(kv)?)
            .map_err(|rejection| Refusal::Unendorsed {
                side: Side::Meta,
                rejection,
            })?;
        Ok(WriteBatch::new().put(REQUIREMENTS, bytes))
    }

    /// Where `operator`'s region meta listens, if `kv` records it.
    ///
    /// # Errors
    ///
    /// When what `kv` holds of it does not read.
    pub fn region(kv: &FieldedState, operator: Principal) -> Result<Option<Region>, Refusal> {
        kv.get(&region_key(operator))?
            .map(|bytes| whole(&bytes, Region::decode))
            .transpose()
            .map_err(Refusal::Unreadable)
    }

    /// What recording the region `certificate` names writes, if the
    /// registry in `kv` allows it.
    fn locate(
        &self,
        kv: &FieldedState,
        certificate: &RegionCertificate,
    ) -> Result<WriteBatch, Refusal> {
        let (operator, serial) = certificate.subject();
        let key = Self::operator(kv, operator)?.ok_or(Refusal::Stranger(operator))?;
        if let Some(held) = Self::region(kv, operator)?
            && held.serial() >= serial
        {
            return Err(Refusal::Outdated {
                held: held.serial(),
            });
        }
        let bytes = certificate
            .vouched(&key, self.meta(kv)?.domain())
            .ok_or(Refusal::Unvouched(operator))?;
        Ok(WriteBatch::new().put(region_key(operator), bytes))
    }

    /// What recording the namespace `certificate` claims writes, if the
    /// registry in `kv` allows it.
    fn claim(
        &self,
        kv: &FieldedState,
        certificate: &ClaimCertificate,
    ) -> Result<WriteBatch, Refusal> {
        let (namespace, operator) = certificate.subject();
        let key = Self::operator(kv, operator)?.ok_or(Refusal::Stranger(operator))?;
        if !certificate.signed_by(&key, self.meta(kv)?.domain()) {
            return Err(Refusal::Unvouched(operator));
        }
        Self::hold(kv, namespace, Holder::Operator(operator))
    }

    /// What recording the leave `certificate` names writes, if the
    /// registry in `kv` allows it.
    fn leave(
        &self,
        kv: &FieldedState,
        certificate: &LeaveCertificate,
    ) -> Result<WriteBatch, Refusal> {
        let (shard, namespace) = certificate.subject();
        if shard == self.meta {
            return Err(Refusal::Registry);
        }
        let today = self.standing(kv, shard)?.ok_or(Refusal::Unknown(shard))?;
        let Some(Holder::Operator(operator)) = Self::namespace(kv, namespace)? else {
            return Err(Refusal::Unclaimed(namespace));
        };
        if Self::leaves(kv, shard)?.contains(&namespace) {
            return Err(Refusal::Left { shard, namespace });
        }
        let key = Self::operator(kv, operator)?.ok_or(Refusal::Stranger(operator))?;
        certificate
            .consented(today.vouchers(), &key, self.meta(kv)?.domain())
            .map_err(|dissent| match dissent {
                Dissent::Committee(rejection) => Refusal::Unendorsed {
                    side: Side::Committee,
                    rejection,
                },
                Dissent::Operator => Refusal::Unvouched(operator),
            })?;
        Ok(WriteBatch::new().put(leave_key(shard, namespace), Vec::new()))
    }

    /// What recording the feed `certificate` names writes, if the
    /// registry in `kv` allows it: in place of the feed its caller had
    /// from the namespace into the shard, if any. A feed that grants a
    /// span needs the signature of the namespace's operator; one
    /// withdrawn does not, as the namespace may have changed hands since
    /// it was granted.
    fn feed(
        &self,
        kv: &FieldedState,
        certificate: &FeedingCertificate,
    ) -> Result<WriteBatch, Refusal> {
        let (shard, feed) = (certificate.shard(), certificate.feed());
        if shard == self.meta {
            return Err(Refusal::Registry);
        }
        let today = self.standing(kv, shard)?.ok_or(Refusal::Unknown(shard))?;
        let holder = match feed.grant() {
            Grant::Into(_) => match Self::namespace(kv, feed.source())? {
                Some(Holder::Operator(operator)) => Some(operator),
                Some(_) | None => return Err(Refusal::Unclaimed(feed.source())),
            },
            Grant::Withdrawn | _ => None,
        };
        certificate
            .consented(today.vouchers())
            .map_err(|rejection| Refusal::Unendorsed {
                side: Side::Committee,
                rejection,
            })?;
        if let Some(operator) = holder {
            let key = Self::operator(kv, operator)?.ok_or(Refusal::Stranger(operator))?;
            if !certificate.signed_by(&key, today.vouchers().domain()) {
                return Err(Refusal::Unvouched(operator));
            }
        }
        Ok(recorded(WriteBatch::new(), FEEDS, shard, feed))
    }

    /// The vouchers of the meta shard of today.
    fn meta(&self, kv: &FieldedState) -> Result<Vouchers, Refusal> {
        let meta = self
            .standing(kv, self.meta)?
            .ok_or(Refusal::Unknown(self.meta))?;
        Ok(meta.vouchers().clone())
    }

    /// What admitting the operator `certificate` names writes, if the
    /// registry in `kv` allows it.
    fn admit(
        &self,
        kv: &FieldedState,
        certificate: &OperatorCertificate,
    ) -> Result<WriteBatch, Refusal> {
        let operator = certificate.operator();
        if Self::operator(kv, operator)?.is_some() {
            return Err(Refusal::Admitted(operator));
        }
        let key = certificate
            .consented(&self.meta(kv)?)
            .map_err(|dissent| match dissent {
                Dissent::Committee(rejection) => Refusal::Unendorsed {
                    side: Side::Meta,
                    rejection,
                },
                Dissent::Operator => Refusal::Unvouched(operator),
            })?;
        Ok(WriteBatch::new().put(operator_key(operator), key))
    }

    /// What recording the node `certificate` names writes, if the
    /// registry in `kv` allows it.
    fn vouch(
        &self,
        kv: &FieldedState,
        certificate: &NodeCertificate,
    ) -> Result<WriteBatch, Refusal> {
        let (node, operator) = certificate.claim();
        if Self::node(kv, node)?.is_some() {
            return Err(Refusal::Recorded(node));
        }
        let key = Self::operator(kv, operator)?.ok_or(Refusal::Stranger(operator))?;
        let bytes = certificate
            .vouched(&key, self.meta(kv)?.domain())
            .ok_or(Refusal::Unvouched(operator))?;
        Ok(WriteBatch::new().put(node_key(node), bytes))
    }

    /// Where the shard that `certificate` charters stands, if the
    /// registry in `kv` allows it.
    fn charter(
        &self,
        kv: &FieldedState,
        certificate: &CharterCertificate,
    ) -> Result<(ShardId, Standing), Refusal> {
        let charter = certificate.charter();
        let shard = charter.shard();
        if shard == self.meta {
            return Err(Refusal::Meta);
        }
        if self.standing(kv, shard)?.is_some() {
            return Err(Refusal::Taken(shard));
        }
        let meta = self
            .standing(kv, self.meta)?
            .ok_or(Refusal::Unknown(self.meta))?;
        let statement = charter.statement(meta.vouchers().domain());
        certificate
            .by_meta()
            .verify(meta.vouchers().committee(), &statement)
            .map_err(|rejection| Refusal::Unendorsed {
                side: Side::Meta,
                rejection,
            })?;
        let first = charter.first();
        let vouchers = Vouchers::first(shard, first);
        let declared = charter.statement(vouchers.domain());
        for node in fit(kv, vouchers.committee())? {
            let signature = certificate.by_members().of(node.id());
            if !signature.is_some_and(|signature| node.signed(&declared, signature)) {
                return Err(Refusal::Unseated(node.id()));
            }
        }
        Ok((
            shard,
            Standing::new(first.epoch(), vouchers, first.peers().clone()),
        ))
    }

    /// `batch`, with where the meta shard stands as its charter names
    /// it, if `kv` records nothing of it yet and `batch` does not either:
    /// the registry's first record writes the meta shard's first
    /// committee down beside every other shard's, so that proofs of the
    /// registry's keys show it.
    fn founded(&self, kv: &FieldedState, batch: WriteBatch) -> Result<WriteBatch, Refusal> {
        let key = shard_key(self.meta);
        let recorded = kv.get(&key)?.is_some() || batch.ops().iter().any(|op| op.key() == key);
        Ok(if recorded {
            batch
        } else {
            batch.put(key, self.first.to_bytes())
        })
    }

    /// The changes that record `command` in `kv`.
    fn record(&self, kv: &FieldedState, command: &[u8]) -> Result<Command, Refusal> {
        let mutation = Mutation::decode(command).map_err(Refusal::Garbled)?;
        let batch = self.founded(kv, self.check(kv, &mutation)?)?;
        let version = Self::version(kv)?
            .checked_add(1)
            .ok_or(Refusal::Exhausted)?;
        let batch = batch
            .put(VERSION, version.to_le_bytes().to_vec())
            .put(record_key(version), command);
        Ok(Command::Kv(batch))
    }
}

impl From<PagedError> for Refusal {
    fn from(error: PagedError) -> Self {
        Self::Fault(error.into())
    }
}

/// The records of `kv` whose keys start with `prefix`, in order.
fn records<'k>(
    kv: &'k FieldedState,
    prefix: &'k [u8],
) -> impl Iterator<Item = Result<Entry<'k>, PagedError>> {
    kv.range(Bound::Included(prefix), Bound::Unbounded)
        .take_while(move |record| {
            record
                .as_ref()
                .map_or(true, |(key, _)| key.starts_with(prefix))
        })
}

/// What the giver of a conveyance did, as a proof of its state shows.
enum Given {
    /// It gave the keys away.
    Away,
    /// It may still give them.
    Open,
    /// It never will.
    Never,
}

/// What the giver of `conveyance` did, as `vouched`, a proof of its state,
/// shows.
///
/// While the registry holds the conveyance open, only it changes the
/// giver's span. The giver prepares its part until the moment the
/// conveyance names, so past it, with no part prepared, none ever is.
fn given(conveyance: &Conveyance, vouched: &Vouched<'_>) -> Result<Given, Unproved> {
    let state = vouched.state()?;
    if state.gave(conveyance) {
        return Ok(Given::Away);
    }
    let standing = vouched.txn(conveyance.id())?;
    let prepared = standing.is_some_and(|here| matches!(here.stage(), Stage::Prepared { .. }));
    Ok(
        if conveyance.until().has_passed(state.moment()) && !prepared {
            Given::Never
        } else {
            Given::Open
        },
    )
}

/// What `encode` writes to a vector: a shard or a turn, as the registry
/// keeps it.
fn encoded(encode: impl FnOnce(&mut Vec<u8>) -> std::io::Result<()>) -> Vec<u8> {
    let mut bytes = Vec::new();
    // Writing to a vector does not fail, and a key the registry splits at
    // is shorter than a `u32` counts.
    let _written = encode(&mut bytes);
    bytes
}

/// The version a registry's version key holds.
fn version_of(bytes: &[u8]) -> Result<u64, Refusal> {
    whole(bytes, |reader: &mut Reader<'_>| reader.read::<u64>()).map_err(Refusal::Unreadable)
}

/// The shard whose standing is kept at `key`, and the standing `bytes`
/// hold.
fn shard_of(key: &[u8], bytes: &[u8]) -> Result<(ShardId, Standing), Refusal> {
    let id = key
        .strip_prefix(SHARDS)
        .and_then(|id| <[u8; 8]>::try_from(id).ok())
        .ok_or(Refusal::Unreadable(DecodeError::Invalid))?;
    let standing = Standing::from_bytes(bytes).map_err(Refusal::Unreadable)?;
    Ok((ShardId::new(u64::from_be_bytes(id)), standing))
}

/// The namespace whose word the leave kept at `key`, under `prefix`,
/// takes.
fn left_of(prefix: &[u8], key: &[u8]) -> Result<NamespaceId, Refusal> {
    key.strip_prefix(prefix)
        .and_then(|id| <[u8; 4]>::try_from(id).ok())
        .map(|id| NamespaceId::new(u32::from_be_bytes(id)))
        .ok_or(Refusal::Unreadable(DecodeError::Invalid))
}

/// The shard whose leave is kept at `key`, and the namespace whose word
/// it takes.
fn leave_of(key: &[u8]) -> Result<(ShardId, NamespaceId), Refusal> {
    let (id, _) = key
        .strip_prefix(LEAVES)
        .and_then(|rest| rest.split_first_chunk::<8>())
        .ok_or(Refusal::Unreadable(DecodeError::Invalid))?;
    let shard = ShardId::new(u64::from_be_bytes(*id));
    Ok((shard, left_of(&leaves_key(shard), key)?))
}

/// The spans of the registry's keys that say whom to seat in a member's
/// place, as [`Registry::replacement`] reads them: every shard's
/// standing, every node, where each listens, the key each votes with next,
/// and the requirements.
pub(super) fn standby_spans() -> Vec<Span> {
    let requirements = alone(REQUIREMENTS.to_vec());
    let nodes = [NODES, LISTENINGS, PLEDGES].map(under);
    [under(SHARDS), requirements]
        .into_iter()
        .chain(nodes)
        .flatten()
        .collect()
}

/// The spans of the registry's keys that say whether it takes `pledge`, as
/// [`Registry::awaits`] reads them: its node, and whether the node pledged
/// the key before.
pub(super) fn pledging_spans(pledge: &Pledge) -> Vec<Span> {
    let node = pledge.node();
    [node_key(node), pledged_key(node, pledge.key())]
        .into_iter()
        .filter_map(alone)
        .collect()
}

/// The span of `key` alone.
fn alone(key: Vec<u8>) -> Option<Span> {
    let end = End::Before([key.as_slice(), &[0]].concat());
    Span::new(key, end)
}

/// The span of every key that starts with `prefix`.
fn under(prefix: &[u8]) -> Option<Span> {
    let mut end = prefix.to_vec();
    // The first key after every one under the prefix: its last byte that
    // can grow, grown, and what follows it dropped.
    while end.pop_if(|last| *last == u8::MAX).is_some() {}
    let end = match end.last_mut() {
        Some(last) => {
            *last = last.checked_add(1)?;
            End::Before(end)
        }
        None => End::Unbounded,
    };
    Span::new(prefix, end)
}

/// Reads a namespace's id, as a name's key holds it.
pub(super) fn read_id(reader: &mut Reader<'_>) -> Result<NamespaceId, DecodeError> {
    Ok(NamespaceId::new(reader.read()?))
}

/// The members of `committee`, each with the key it votes with.
fn seats(committee: &Committee) -> impl Iterator<Item = Pledge> + '_ {
    committee
        .members()
        .filter_map(|member| Some(Pledge::new(member, committee.key(member)?.clone())))
}

/// The nodes `committee` seats, if it seats only recorded ones, one of each
/// operator, that meet what the registry requires.
fn fit(kv: &FieldedState, committee: &Committee) -> Result<Vec<Node>, Refusal> {
    let members = committee
        .members()
        .map(|member| Registry::node(kv, member)?.ok_or(Refusal::Unrecorded(member)))
        .collect::<Result<Vec<_>, _>>()?;
    seat(committee, &members, &Registry::requirements(kv)?).map_err(|unseat| match unseat {
        Unseat::Crowded(operator) => Refusal::Crowded(operator),
        Unseat::Unfit(shortfall) => Refusal::Unfit(shortfall),
    })?;
    Ok(members)
}

/// How a shard follows the registry: by the proofs of its version, every
/// shard's standing and leaves, and the shard's own splits, which it
/// makes as it follows.
///
/// A new shard a split hands on starts with the leaves the registry
/// lists for it at the version that hands it on, which it may have
/// gained since the split, so every shard's leaves are proved, not the
/// shard's alone.
///
/// The meta shard's own committee is listed once anything is recorded;
/// until then, a follower goes on believing the first, which it believed
/// to follow.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Listings;

impl Listings {
    /// The registry's listings.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl Directory for Listings {
    fn spans(&self, here: ShardId) -> Vec<Span> {
        // The version is one key, which no other key starts with but a
        // longer one, which the registry never writes.
        let version = Span::new(VERSION, End::Before([VERSION, &[0]].concat()));
        [
            version,
            under(SHARDS),
            under(SPANS),
            under(LEAVES),
            under(FEEDS),
            under(&splits_key(here)),
            under(&conveyance_key(here)),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    fn list(&self, here: ShardId, entries: &[(Vec<u8>, Vec<u8>)]) -> Result<Listing, Disallowed> {
        let mut version = 0;
        let mut shards = BTreeMap::new();
        let mut kept = Vec::new();
        let mut leaves: BTreeMap<ShardId, BTreeSet<NamespaceId>> = BTreeMap::new();
        let mut feeds: BTreeMap<ShardId, Feeds> = BTreeMap::new();
        let mut splits = Vec::new();
        let mut conveyance = None;
        for (key, bytes) in entries {
            if key.as_slice() == VERSION {
                version = version_of(bytes).map_err(Disallowed::new)?;
            } else if key.starts_with(SHARDS) {
                let (shard, standing) = shard_of(key, bytes).map_err(Disallowed::new)?;
                drop(shards.insert(shard, standing.vouchers().clone()));
            } else if key.starts_with(SPANS) {
                let shard = whole(bytes, Shard::decode).map_err(Disallowed::new)?;
                kept.push((shard.id(), shard.namespace()));
            } else if key.starts_with(SPLITS) {
                let turn = whole(bytes, Turn::decode).map_err(Disallowed::new)?;
                splits.extend(turn.into_split());
            } else if key.starts_with(CONVEYANCES) {
                conveyance = Some(whole(bytes, Conveyance::decode).map_err(Disallowed::new)?);
            } else if key.starts_with(FEEDS) {
                let (shard, feed) = feed_of(FEEDS, key, bytes)
                    .ok_or_else(|| Disallowed::new(DecodeError::Invalid))?;
                let held = feeds.entry(shard).or_default();
                *held = std::mem::take(held).with(feed);
            } else {
                let (shard, namespace) = leave_of(key).map_err(Disallowed::new)?;
                let _new = leaves.entry(shard).or_default().insert(namespace);
            }
        }
        let peers = shards
            .into_iter()
            .fold(Peers::none(), |peers, (shard, vouchers)| {
                peers.with(shard, vouchers)
            });
        let peers = kept.into_iter().fold(peers, |peers, (shard, namespace)| {
            peers.keeping(shard, namespace)
        });
        let granted = |shard| {
            Granted::new(
                leaves.get(&shard).cloned().unwrap_or_default(),
                feeds.get(&shard).cloned().unwrap_or_default(),
            )
        };
        let own = conveyance
            .into_iter()
            .fold(granted(here), Granted::conveying);
        // The splits' keys run in the order of their epochs.
        Ok(splits
            .into_iter()
            .fold(Listing::new(version, peers, own), |listing, split| {
                let theirs = granted(split.right());
                listing.splitting(split, theirs)
            }))
    }
}

impl Rules for Registry {
    /// Records `command`, a [`Mutation`], one version further, with
    /// where the shard it names stands after: whoever signed it, since
    /// the mutation carries the consent it needs.
    fn read(
        &self,
        kv: &FieldedState,
        _signed: (Principal, Deadline),
        command: &[u8],
    ) -> Result<Command, Undone<Disallowed>> {
        self.record(kv, command).map_err(|refusal| {
            if let Refusal::Fault(fault) = refusal {
                Undone::Fault(fault)
            } else {
                Disallowed::new(refusal).into()
            }
        })
    }
}
