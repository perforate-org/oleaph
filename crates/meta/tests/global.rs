//! The global meta shard's registry, as its ledger reads it: the mutations its
//! rules allow are recorded, one version each, and the rest refused.
#![expect(
    clippy::unwrap_used,
    reason = "test code: a failure should panic with context"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::num::NonZeroU16;
use std::sync::Arc;

use oleaph_bft::{
    Attestation, Block, Certified, Change, ChangeCertificate, Committee, Directory as _,
    Disallowed, Division, Domain, Endorsement, Epoch, Ingress, Justify, Ledger, Listed, Nonce,
    Order, Rejection, Setting, Settled, Signatures, SignedIngress, StateCertificate, Terms, Time,
    Track, View, Vouchers,
};
use oleaph_codec::DecodeError;
use oleaph_consensus::{NodeId, Peer};
use oleaph_crypto::{Algorithm, Principal, SigningKey};
use oleaph_meta::global::{
    Capacity, Charter, CharterCertificate, Claim, ClaimCertificate, Declaration,
    DivisionCertificate, Finding, Found, Holder, Lapses, Leave, LeaveCertificate, Listening,
    ListeningCertificate, Listings, MAX_ENTRIES, Mutation, Named, Node, NodeCertificate,
    OperatorCertificate, Place, Refusal, Region, RegionCertificate, Registry, Requirements,
    RequirementsCertificate, Share, Shortfall, Side, Standby, Standing, Step,
};
use oleaph_shard::{Applied, NamespaceId, Shard, ShardId, ShardMap, ShardState};
use oleaph_storage::{Command, KvState, Outcome, Version, WriteBatch};
use oleaph_storage::{End, Span};
use proptest::prelude::*;

/// The key of `node`, seeded by its id.
fn key(node: u64) -> SigningKey {
    SigningKey::from_seed(Algorithm::Ed25519, [u8::try_from(node).unwrap(); 32])
}

/// A committee of `members`.
fn committee(members: &[u64]) -> Committee {
    let keys = members
        .iter()
        .map(|node| (NodeId::new(*node), key(*node).verifying_key()))
        .collect();
    Committee::new(keys).unwrap()
}

/// `members` in `epoch`, each on its own port of the loopback address.
fn change(epoch: u64, members: &[u64]) -> Change {
    let peers: BTreeMap<_, _> = members
        .iter()
        .map(|node| {
            let port = u16::try_from(*node).unwrap().checked_add(7000).unwrap();
            let addr = SocketAddr::from(([127, 0, 0, 1], port));
            (
                NodeId::new(*node),
                Peer::new(addr, key(*node).verifying_key()),
            )
        })
        .collect();
    Change::new(Epoch::new(epoch), committee(members), peers).unwrap()
}

/// The signatures of `signers` on `statement`.
fn signed(signers: &[u64], statement: &[u8]) -> Signatures {
    Signatures::new(
        signers
            .iter()
            .map(|node| (NodeId::new(*node), key(*node).sign(statement))),
    )
}

/// The meta shard, which holds every key.
const fn meta_shard() -> Shard {
    Shard::whole(NamespaceId::DEFAULT, ShardId::META)
}

/// The meta shard's first committee, nodes 1 to 4, in its domain.
fn meta() -> Vouchers {
    let first = committee(&[1, 2, 3, 4]);
    let domain = Domain::of(ShardId::META, &first);
    Vouchers::new(first, domain)
}

/// The charter of `shard` with a first committee of `members`, signed
/// by `by_meta` in the meta shard's domain and `by_members` in the new
/// shard's.
fn charter(shard: u64, members: &[u64], by_meta: &[u64], by_members: &[u64]) -> Mutation {
    let charter = Charter::new(ShardId::new(shard), change(0, members)).unwrap();
    let meta = signed(by_meta, &charter.statement(meta().domain()));
    let own = signed(by_members, &charter.statement(charter.vouchers().domain()));
    Mutation::Charter(CharterCertificate::new(charter, meta, own))
}

/// The change of `shard` to `members` in `epoch`, endorsed by `signers`
/// in `domain`.
fn handover(shard: u64, domain: Domain, epoch: u64, members: &[u64], signers: &[u64]) -> Mutation {
    let next = change(epoch, members);
    let endorsements: Vec<_> = signers
        .iter()
        .map(|node| Endorsement::sign(&key(*node), domain, NodeId::new(*node), &next))
        .collect();
    Mutation::Change {
        shard: ShardId::new(shard),
        certificate: ChangeCertificate::new(next, endorsements),
    }
}

/// The meta shard's ledger, under the registry's rules, and the views it
/// decided.
struct Meta {
    ledger: Ledger,
    registry: Registry,
    view: u64,
    /// The version the tests start from, once the nodes they seat are
    /// recorded.
    base: u64,
}

/// The nodes the tests seat in committees, each run by an operator of
/// its own.
const SEATED: [u64; 16] = [5, 6, 7, 8, 11, 12, 13, 14, 21, 22, 23, 24, 31, 32, 33, 34];

impl Meta {
    /// The meta shard, with [`SEATED`] recorded.
    fn new() -> Self {
        let mut meta = Self::bare();
        for node in SEATED {
            assert_eq!(
                meta.make(&admission(&operator(node), &[1, 2, 3])),
                meta.applied(1),
                "admitting node {node}'s operator"
            );
            meta.base = Registry::version(meta.ledger.kv()).unwrap();
            assert_eq!(
                meta.make(&recording(node, &operator(node))),
                meta.applied(1),
                "recording node {node}"
            );
            meta.base = Registry::version(meta.ledger.kv()).unwrap();
        }
        meta
    }

    /// The meta shard, with nothing recorded.
    fn bare() -> Self {
        let registry = Registry::new(ShardId::META, &change(0, &[1, 2, 3, 4]));
        Self {
            ledger: Ledger::new(ShardState::new(meta_shard(), KvState::default()))
                .ruled(Arc::new(registry.clone())),
            registry,
            view: 0,
            base: 0,
        }
    }

    /// What the ledger settles a mutation the registry allows as: the
    /// `version`th version of its state after [`Meta::base`].
    const fn applied(&self, version: u64) -> Settled {
        let version = self.base.checked_add(version).unwrap();
        Settled::Applied(Applied::Data(Outcome::Committed(Version::new(version))))
    }

    /// How `command`, signed by a client, settles in a block of its own.
    fn submit(&mut self, command: Vec<u8>) -> Settled {
        self.view = self.view.checked_add(1).unwrap();
        let client = key(99);
        let nonce = Nonce::new(self.view.to_le_bytes().repeat(2).try_into().unwrap());
        let sender = Principal::of(&client.verifying_key());
        let ingress = Ingress::new(Time::new(5), nonce, sender, command);
        let shard = meta_shard();
        let order = Order::Command(SignedIngress::sign(&client, &shard, ingress)).encode();
        let block = Block::new(
            View::new(self.view),
            Justify::Genesis,
            Time::ZERO,
            vec![order],
        );
        let mut settled = self.ledger.apply(&block, &meta());
        assert_eq!(settled.len(), 1, "one command");
        settled.pop().unwrap()
    }

    /// How `mutation` settles.
    fn make(&mut self, mutation: &Mutation) -> Settled {
        self.submit(mutation.encode().unwrap())
    }

    /// The registry's version, after [`Meta::base`].
    fn version(&self) -> u64 {
        Registry::version(self.ledger.kv())
            .unwrap()
            .checked_sub(self.base)
            .unwrap()
    }

    fn standing(&self, shard: u64) -> Option<Standing> {
        self.registry
            .standing(self.ledger.kv(), ShardId::new(shard))
            .unwrap()
    }
}

/// The key of the operator of node `node`: one of its own.
fn operator(node: u64) -> SigningKey {
    key(node.checked_add(100).unwrap())
}

/// `operator`'s admission, signed by `by_meta` and the operator.
fn admission(operator: &SigningKey, by_meta: &[u64]) -> Mutation {
    let key = operator.verifying_key();
    let statement = OperatorCertificate::statement(&key, meta().domain());
    let own = operator.sign(&statement);
    Mutation::Operator(OperatorCertificate::new(
        key,
        signed(by_meta, &statement),
        own,
    ))
}

/// Data center `datacenter` of region `region`.
fn place(region: &str, datacenter: &str) -> Place {
    Place::new(region.parse().unwrap(), datacenter.parse().unwrap())
}

/// A node in `tokyo/tokyo-1` with `cores` cores, 32 GiB and 1000 Mbit/s.
fn declared(cores: u16) -> Declaration {
    Declaration::new(place("tokyo", "tokyo-1"), Capacity::new(cores, 32, 1000))
}

/// Node `node`, which `operator` runs and vouches for, in
/// `tokyo/tokyo-1` with 8 cores.
fn recording(node: u64, operator: &SigningKey) -> Mutation {
    recording_as(node, operator, declared(8))
}

/// Node `node`, which `operator` runs and vouches for, declared as
/// `declared`.
fn recording_as(node: u64, operator: &SigningKey, declared: Declaration) -> Mutation {
    let recorded = Node::new(
        NodeId::new(node),
        key(node).verifying_key(),
        Principal::of(&operator.verifying_key()),
        declared,
    );
    let signature = operator.sign(&recorded.statement(meta().domain()));
    Mutation::Node(NodeCertificate::new(recorded, signature))
}

/// Where node `node` listens, as its operator's `serial`th word, signed
/// by `signer`.
fn listening_at(node: u64, serial: u64, signer: &SigningKey) -> Mutation {
    listening_in(meta().domain(), node, serial, signer)
}

/// [`listening_at`], signed in `domain`, the meta shard's of the day.
fn listening_in(domain: Domain, node: u64, serial: u64, signer: &SigningKey) -> Mutation {
    let peer = change(0, &[node]).peers().values().next().unwrap().clone();
    let listening = Listening::new(NodeId::new(node), serial, peer);
    let signature = signer.sign(&listening.statement(domain));
    Mutation::Listen(ListeningCertificate::new(listening, signature))
}

/// Namespace `id`, named `name`.
fn named(id: u32, name: &str) -> Named {
    Named::new(NamespaceId::new(id), name.parse().unwrap())
}

/// `operator`'s claim of `namespace`, named `ns<namespace>`, signed by
/// `signer`.
fn claiming(namespace: u32, operator: &SigningKey, signer: &SigningKey) -> Mutation {
    claiming_as(
        named(namespace, &format!("ns{namespace}")),
        operator,
        signer,
    )
}

/// `operator`'s claim of `namespace`, signed by `signer`.
fn claiming_as(namespace: Named, operator: &SigningKey, signer: &SigningKey) -> Mutation {
    let claim = Claim::new(namespace, Principal::of(&operator.verifying_key()));
    let signature = signer.sign(&claim.statement(meta().domain()));
    Mutation::Claim(ClaimCertificate::new(claim, signature))
}

/// `operator`'s region meta of `members`, as its `serial`th word, signed
/// by `signer`.
fn locating(operator: &SigningKey, serial: u64, members: &[u64], signer: &SigningKey) -> Mutation {
    let region = Region::new(
        Principal::of(&operator.verifying_key()),
        serial,
        change(0, members).peers().clone(),
    )
    .unwrap();
    let signature = signer.sign(&region.statement(meta().domain()));
    Mutation::Locate(RegionCertificate::new(region, signature))
}

/// Leave for `shard`, whose committee signs in `domain`, to take
/// `namespace`'s word, signed by `by_committee` and by `operator` in the
/// meta shard's domain.
fn leaving(
    shard: u64,
    domain: Domain,
    namespace: u32,
    by_committee: &[u64],
    operator: &SigningKey,
) -> Mutation {
    let leave = Leave::new(ShardId::new(shard), NamespaceId::new(namespace));
    Mutation::Leave(LeaveCertificate::new(
        leave,
        signed(by_committee, &leave.statement(domain)),
        operator.sign(&leave.statement(meta().domain())),
    ))
}

/// The split of `shard`, whose span is in `epoch`, at `at`, signed by
/// `signers` in `domain`.
fn splitting(shard: u64, epoch: u64, at: &str, domain: Domain, signers: &[u64]) -> Mutation {
    let division = Division::new(ShardId::new(shard), oleaph_shard::Epoch::new(epoch), at);
    let signatures = signed(signers, &division.statement(domain));
    Mutation::Split(DivisionCertificate::new(division, signatures))
}

/// The `serial`th requirements: members of at least `cores` cores,
/// 32 GiB and 1000 Mbit/s, sharing places as `region` and `datacenter`
/// let them, signed by `by_meta`.
fn requiring(
    serial: u64,
    cores: u16,
    [region, datacenter]: [Share; 2],
    by_meta: &[u64],
) -> Mutation {
    let requirements = Requirements::new(
        serial,
        Capacity::new(cores, 32, 1000),
        region,
        datacenter,
        Lapses::default(),
    );
    let statement = requirements.statement(meta().domain());
    Mutation::Require(RequirementsCertificate::new(
        requirements,
        signed(by_meta, &statement),
    ))
}

fn refused(refusal: &Refusal) -> Settled {
    Settled::Disallowed(Disallowed::new(refusal))
}

/// The domain shard `shard` with a first committee of `members` signs in.
fn domain_of(shard: u64, members: &[u64]) -> Domain {
    Domain::of(ShardId::new(shard), &committee(members))
}

#[test]
fn a_charter_with_both_sides_consent_is_recorded() {
    let mut meta = Meta::new();
    assert_eq!(meta.version(), 0, "nothing recorded");
    assert_eq!(meta.standing(7), None, "not chartered");
    assert_eq!(
        meta.standing(0),
        Some(Standing::new(
            Epoch::FIRST,
            self::meta(),
            change(0, &[1, 2, 3, 4]).peers().clone()
        )),
        "the meta shard stands with its first committee"
    );
    let members = [11, 12, 13, 14];
    assert_eq!(
        meta.make(&charter(7, &members, &[1, 2, 3], &[11, 12, 13])),
        meta.applied(1)
    );
    assert_eq!(meta.version(), 1, "one version");
    assert_eq!(
        Registry::recorded(meta.ledger.kv(), meta.base + 1).unwrap(),
        Some(charter(7, &members, &[1, 2, 3], &[11, 12, 13])),
        "its record"
    );
    assert_eq!(
        Registry::recorded(meta.ledger.kv(), meta.base + 99).unwrap(),
        None,
        "no record of none"
    );
    let first = Vouchers::new(committee(&members), domain_of(7, &members));
    assert_eq!(
        meta.standing(7),
        Some(Standing::new(
            Epoch::FIRST,
            first,
            change(0, &members).peers().clone()
        )),
        "chartered"
    );
    assert_eq!(
        meta.make(&charter(8, &[21, 22, 23, 24], &[2, 3, 4], &[22, 23, 24])),
        meta.applied(2),
        "another"
    );
    assert_eq!(meta.version(), 2, "one version each");
    let shards = meta.registry.shards(meta.ledger.kv()).unwrap();
    assert_eq!(
        shards.keys().copied().collect::<Vec<_>>(),
        [0, 7, 8].map(ShardId::new),
        "the meta shard and both chartered"
    );
    assert_eq!(
        shards.get(&ShardId::new(7)),
        meta.standing(7).as_ref(),
        "as each stands"
    );
    assert_eq!(
        shards.get(&ShardId::new(0)),
        meta.standing(0).as_ref(),
        "as each stands"
    );
    assert_eq!(
        Registry::recorded_shards(meta.ledger.kv())
            .unwrap()
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        [0, 7, 8].map(ShardId::new),
        "the meta shard's first committee, written with the first record"
    );
}

#[test]
fn a_charter_needs_both_sides() {
    let mut meta = Meta::new();
    let members = [11, 12, 13, 14];
    let short = Rejection::Short { have: 2, need: 3 };
    for (mutation, refusal) in [
        (
            charter(7, &members, &[1, 2], &[11, 12, 13]),
            Refusal::Unendorsed {
                side: Side::Meta,
                rejection: short,
            },
        ),
        (
            charter(7, &members, &[1, 2, 3], &[11, 12]),
            Refusal::Unendorsed {
                side: Side::Members,
                rejection: short,
            },
        ),
        (
            charter(7, &members, &[1, 2, 11], &[11, 12, 13]),
            Refusal::Unendorsed {
                side: Side::Meta,
                rejection: Rejection::Stranger(NodeId::new(11)),
            },
        ),
        (
            charter(7, &members, &[1, 2, 3], &[1, 12, 13]),
            Refusal::Unendorsed {
                side: Side::Members,
                rejection: Rejection::Stranger(NodeId::new(1)),
            },
        ),
        (
            charter(0, &members, &[1, 2, 3], &[11, 12, 13]),
            Refusal::Meta,
        ),
    ] {
        assert_eq!(meta.make(&mutation), refused(&refusal), "{refusal}");
    }
    assert_eq!(meta.version(), 0, "nothing recorded");
    assert_eq!(meta.standing(7), None, "not chartered");
    assert_eq!(
        Refusal::Unendorsed {
            side: Side::Members,
            rejection: Rejection::Short { have: 2, need: 3 },
        }
        .to_string(),
        "the first committee does not consent: 2 signatures where 3 are needed"
    );
    for (side, says) in [
        (Side::Meta, "the meta shard's committee"),
        (Side::Committee, "the committee of today"),
    ] {
        assert_eq!(side.to_string(), says);
    }
}

#[test]
fn a_charter_signed_for_another_domain_is_forged() {
    let mut meta = Meta::new();
    let members = [11, 12, 13, 14];
    let charter = Charter::new(ShardId::new(7), change(0, &members)).unwrap();
    // The meta shard's members sign in the new shard's domain, and the
    // first committee in the meta shard's.
    let swapped = |by_meta: &[u64], by_members: &[u64]| {
        Mutation::Charter(CharterCertificate::new(
            charter.clone(),
            signed(by_meta, &charter.statement(charter.vouchers().domain())),
            signed(by_members, &charter.statement(self::meta().domain())),
        ))
    };
    assert_eq!(
        meta.make(&swapped(&[1, 2, 3], &[11, 12, 13])),
        refused(&Refusal::Unendorsed {
            side: Side::Meta,
            rejection: Rejection::Forged(NodeId::new(1)),
        }),
    );
    let genuine = signed(&[1, 2, 3], &charter.statement(self::meta().domain()));
    let forged = Mutation::Charter(CharterCertificate::new(
        charter.clone(),
        genuine,
        signed(&[11, 12, 13], &charter.statement(self::meta().domain())),
    ));
    assert_eq!(
        meta.make(&forged),
        refused(&Refusal::Unendorsed {
            side: Side::Members,
            rejection: Rejection::Forged(NodeId::new(11)),
        }),
    );
}

#[test]
fn a_shard_is_chartered_once() {
    let mut meta = Meta::new();
    let members = [11, 12, 13, 14];
    assert_eq!(
        meta.make(&charter(7, &members, &[1, 2, 3], &[11, 12, 13])),
        meta.applied(1)
    );
    assert_eq!(
        meta.make(&charter(7, &[21, 22, 23, 24], &[1, 2, 3], &[21, 22, 23])),
        refused(&Refusal::Taken(ShardId::new(7))),
        "the id is handed out"
    );
    assert_eq!(
        meta.standing(7).unwrap().vouchers().committee(),
        &committee(&members),
        "the first charter stands"
    );
}

#[test]
fn a_committee_changes_with_a_quorum_of_today_s() {
    let mut meta = Meta::new();
    let first = [11, 12, 13, 14];
    assert_eq!(
        meta.make(&charter(7, &first, &[1, 2, 3], &[11, 12, 13])),
        meta.applied(1)
    );
    let domain = domain_of(7, &first);
    let next = handover(7, domain, 1, &[21, 22, 23, 24], &[11, 12, 13]);
    assert_eq!(meta.make(&next), meta.applied(2));
    let Mutation::Change { certificate, .. } = &next else {
        panic!("a change")
    };
    let today = Vouchers::new(committee(&[21, 22, 23, 24]), domain.next(certificate));
    assert_eq!(
        meta.standing(7),
        Some(Standing::new(
            Epoch::new(1),
            today.clone(),
            change(1, &[21, 22, 23, 24]).peers().clone()
        )),
        "handed on"
    );
    for (mutation, refusal) in [
        (
            handover(7, domain, 2, &[31, 32, 33, 34], &[11, 12, 13]),
            Refusal::Unendorsed {
                side: Side::Committee,
                rejection: Rejection::Stranger(NodeId::new(11)),
            },
        ),
        (
            handover(7, today.domain(), 3, &[31, 32, 33, 34], &[21, 22, 23]),
            Refusal::Unendorsed {
                side: Side::Committee,
                rejection: Rejection::OtherEpoch(Epoch::new(3), Epoch::new(1)),
            },
        ),
        (
            handover(7, today.domain(), 2, &[31, 32, 33, 34], &[21, 22]),
            Refusal::Unendorsed {
                side: Side::Committee,
                rejection: Rejection::Short { have: 2, need: 3 },
            },
        ),
        (
            handover(9, domain, 1, &[31, 32, 33, 34], &[11, 12, 13]),
            Refusal::Unknown(ShardId::new(9)),
        ),
    ] {
        assert_eq!(meta.make(&mutation), refused(&refusal), "{refusal}");
    }
    assert_eq!(meta.version(), 2, "nothing more recorded");
    assert_eq!(
        meta.make(&handover(
            7,
            today.domain(),
            2,
            &[31, 32, 33, 34],
            &[21, 22, 23]
        )),
        meta.applied(3),
        "the committee of today hands on"
    );
}

#[test]
fn the_meta_shard_s_own_committee_changes_from_its_first() {
    let mut meta = Meta::new();
    let next = handover(0, self::meta().domain(), 1, &[5, 6, 7, 8], &[1, 2, 3]);
    assert_eq!(meta.make(&next), meta.applied(1));
    assert_eq!(
        meta.standing(0).unwrap().epoch(),
        Epoch::new(1),
        "handed on"
    );
    assert_eq!(
        meta.make(&charter(7, &[11, 12, 13, 14], &[1, 2, 3], &[11, 12, 13])),
        refused(&Refusal::Unendorsed {
            side: Side::Meta,
            rejection: Rejection::Stranger(NodeId::new(1)),
        }),
        "the first committee no longer charters"
    );
}

#[test]
fn what_is_not_a_mutation_is_refused() {
    let mut meta = Meta::new();
    assert_eq!(
        meta.submit(vec![10]),
        refused(&Refusal::Garbled(DecodeError::Tag(10)))
    );
    assert_eq!(
        meta.submit(Vec::new()),
        refused(&Refusal::Garbled(DecodeError::Truncated))
    );
    let mut trailing = charter(7, &[11, 12, 13, 14], &[1, 2, 3], &[11, 12, 13])
        .encode()
        .unwrap();
    trailing.push(0);
    assert_eq!(
        meta.submit(trailing),
        refused(&Refusal::Garbled(DecodeError::Trailing))
    );
    assert_eq!(meta.version(), 0, "nothing recorded");
}

#[test]
fn a_charter_starts_the_first_epoch() {
    assert!(Charter::new(ShardId::new(7), change(1, &[11])).is_none());
    let charter = Charter::new(ShardId::new(7), change(0, &[11])).unwrap();
    assert_eq!(charter.shard(), ShardId::new(7), "its shard");
    assert_eq!(charter.first(), &change(0, &[11]), "its committee");
    assert_ne!(
        charter.statement(charter.vouchers().domain()),
        charter.statement(meta().domain()),
        "a statement in each domain"
    );
}

#[test]
fn mutations_round_trip() {
    for mutation in [
        charter(7, &[11, 12, 13, 14], &[1, 2, 3], &[11, 12, 13]),
        handover(7, meta().domain(), 1, &[21, 22], &[11, 12, 13]),
        admission(&key(201), &[1, 2, 3]),
        recording(41, &key(201)),
        claiming(3, &key(201), &key(201)),
        leaving(7, meta().domain(), 3, &[11, 12, 13], &key(201)),
        locating(&key(201), 1, &[41, 42, 43], &key(201)),
        requiring(1, 8, [Share::Faults, Share::Any], &[1, 2, 3]),
        listening_at(41, 3, &key(201)),
        requiring(2, 8, [Share::Any, Share::Most(NonZeroU16::MIN)], &[1, 2, 3]),
    ] {
        let bytes = mutation.encode().unwrap();
        assert_eq!(Mutation::decode(&bytes), Ok(mutation));
    }
    let Mutation::Charter(certificate) = charter(7, &[11], &[1], &[11]) else {
        panic!("a charter")
    };
    assert_eq!(
        certificate.by_meta().clone(),
        signed(&[1], &certificate.charter().statement(meta().domain()))
    );
    assert_eq!(
        certificate.by_members(),
        &signed(
            &[11],
            &certificate
                .charter()
                .statement(certificate.charter().vouchers().domain())
        )
    );
    // A charter that does not start the first epoch does not read.
    let mut bytes = vec![0];
    bytes.extend_from_slice(&7_u64.to_le_bytes());
    let mut first = Vec::new();
    change(1, &[11]).encode(&mut first).unwrap();
    bytes.extend_from_slice(&first);
    Signatures::default().encode(&mut bytes).unwrap();
    Signatures::default().encode(&mut bytes).unwrap();
    assert_eq!(Mutation::decode(&bytes), Err(DecodeError::Invalid));
}

#[test]
fn the_meta_shard_s_committee_admits_operators_that_consent() {
    let mut meta = Meta::bare();
    let alice = key(201);
    let principal = Principal::of(&alice.verifying_key());
    assert_eq!(
        meta.make(&admission(&key(201), &[1, 2])),
        refused(&Refusal::Unendorsed {
            side: Side::Meta,
            rejection: Rejection::Short { have: 2, need: 3 },
        }),
        "short of a quorum"
    );
    let key_ = alice.verifying_key();
    let statement = OperatorCertificate::statement(&key_, self::meta().domain());
    let impostor = Mutation::Operator(OperatorCertificate::new(
        key_.clone(),
        signed(&[1, 2, 3], &statement),
        key(202).sign(&statement),
    ));
    assert_eq!(
        meta.make(&impostor),
        refused(&Refusal::Unvouched(principal)),
        "without the operator"
    );
    assert_eq!(
        Registry::operator(meta.ledger.kv(), principal).unwrap(),
        None
    );
    assert_eq!(
        meta.make(&admission(&key(201), &[1, 2, 3])),
        meta.applied(1)
    );
    assert_eq!(
        Registry::operator(meta.ledger.kv(), principal).unwrap(),
        Some(key_),
        "admitted"
    );
    assert_eq!(
        meta.make(&admission(&key(201), &[2, 3, 4])),
        refused(&Refusal::Admitted(principal)),
        "once"
    );
}

#[test]
fn an_admitted_operator_vouches_for_its_nodes() {
    let mut meta = Meta::bare();
    let (alice, bob) = (key(201), key(202));
    let alice_is = Principal::of(&alice.verifying_key());
    assert_eq!(
        meta.make(&recording(41, &key(201))),
        refused(&Refusal::Stranger(alice_is)),
        "not admitted"
    );
    assert_eq!(
        meta.make(&admission(&key(201), &[1, 2, 3])),
        meta.applied(1)
    );
    let forged = {
        let node = Node::new(
            NodeId::new(41),
            key(41).verifying_key(),
            alice_is,
            declared(8),
        );
        let signature = bob.sign(&node.statement(self::meta().domain()));
        Mutation::Node(NodeCertificate::new(node, signature))
    };
    assert_eq!(
        meta.make(&forged),
        refused(&Refusal::Unvouched(alice_is)),
        "another's signature"
    );
    assert_eq!(meta.make(&recording(41, &alice)), meta.applied(2));
    let recorded = Registry::node(meta.ledger.kv(), NodeId::new(41))
        .unwrap()
        .unwrap();
    assert_eq!(
        recorded,
        Node::new(
            NodeId::new(41),
            key(41).verifying_key(),
            alice_is,
            declared(8)
        ),
        "recorded"
    );
    assert_eq!(
        meta.make(&recording(41, &key(201))),
        refused(&Refusal::Recorded(NodeId::new(41))),
        "a node is its operator's for good"
    );
    assert_eq!(
        Registry::node(meta.ledger.kv(), NodeId::new(42)).unwrap(),
        None
    );
}

#[test]
fn a_committee_seats_recorded_nodes_of_operators_apart() {
    let mut meta = Meta::new();
    assert_eq!(
        meta.make(&charter(7, &[11, 12, 13, 41], &[1, 2, 3], &[11, 12, 13])),
        refused(&Refusal::Unseated(NodeId::new(41))),
        "a node no operator vouches for"
    );
    // Node 41 under node 11's operator, which runs two members then.
    let shared = operator(11);
    let shared_is = Principal::of(&shared.verifying_key());
    assert_eq!(meta.make(&recording(41, &shared)), meta.applied(1));
    assert_eq!(
        meta.make(&charter(7, &[11, 12, 13, 41], &[1, 2, 3], &[11, 12, 13])),
        refused(&Refusal::Crowded(shared_is)),
        "two of one operator"
    );
    assert_eq!(
        meta.make(&charter(7, &[11, 12, 13, 14], &[1, 2, 3], &[11, 12, 13])),
        meta.applied(2),
        "one of each"
    );
    let domain = domain_of(7, &[11, 12, 13, 14]);
    assert_eq!(
        meta.make(&handover(7, domain, 1, &[11, 12, 41], &[11, 12, 13])),
        refused(&Refusal::Crowded(shared_is)),
        "a change seats them apart too"
    );
}

#[test]
fn the_meta_shard_s_committee_sets_what_members_require() {
    let mut meta = Meta::new();
    assert_eq!(
        Registry::requirements(meta.ledger.kv()),
        Ok(Requirements::none()),
        "nothing until it sets any"
    );
    let faults = [Share::Faults, Share::Faults];
    assert_eq!(
        meta.make(&requiring(1, 8, faults, &[1, 2])),
        refused(&Refusal::Unendorsed {
            side: Side::Meta,
            rejection: Rejection::Short { have: 2, need: 3 },
        }),
        "short of a quorum"
    );
    assert_eq!(
        meta.make(&requiring(2, 8, faults, &[1, 2, 3])),
        meta.applied(1)
    );
    let set = Registry::requirements(meta.ledger.kv()).unwrap();
    assert_eq!(
        (set.serial(), set.least(), set.region(), set.datacenter()),
        (2, Capacity::new(8, 32, 1000), Share::Faults, Share::Faults),
        "recorded"
    );
    assert_eq!(set.lapses(), Lapses::default(), "its lapses");
    let (domain, elsewhere) = (self::meta().domain(), domain_of(40, &[11, 12, 13, 14]));
    let required = set.statement(domain);
    let later = Requirements::new(3, set.least(), set.region(), set.datacenter(), set.lapses());
    assert_ne!(required, later.statement(domain), "another set");
    assert_ne!(required, set.statement(elsewhere), "another domain");
    for serial in [1, 2] {
        assert_eq!(
            meta.make(&requiring(serial, 16, faults, &[1, 2, 3])),
            refused(&Refusal::Outdated { held: 2 }),
            "serial {serial} is not past 2"
        );
    }
    assert_eq!(
        meta.make(&requiring(3, 16, faults, &[1, 2, 3])),
        meta.applied(2)
    );
    assert_eq!(
        Registry::requirements(meta.ledger.kv()).map(|newer| newer.least().cores()),
        Ok(16),
        "the newer set stands"
    );
}

#[test]
fn a_committee_meets_what_the_registry_requires() {
    let mut meta = Meta::new();
    // Every seated node stands in tokyo/tokyo-1 with 8 cores.
    let (any, faults) = (Share::Any, Share::Faults);
    assert_eq!(
        meta.make(&requiring(1, 16, [any, any], &[1, 2, 3])),
        meta.applied(1)
    );
    assert_eq!(
        meta.make(&charter(7, &[11, 12, 13, 14], &[1, 2, 3], &[11, 12, 13])),
        refused(&Refusal::Unfit(Shortfall::Underpowered(NodeId::new(11)))),
        "less than the least"
    );
    assert_eq!(
        meta.make(&requiring(2, 8, [any, faults], &[1, 2, 3])),
        meta.applied(2)
    );
    assert_eq!(
        meta.make(&charter(7, &[11, 12, 13, 14], &[1, 2, 3], &[11, 12, 13])),
        refused(&Refusal::Unfit(Shortfall::Datacenter(place(
            "tokyo", "tokyo-1"
        )))),
        "more of a data center than the faults a committee of 4 tolerates"
    );
    let mut version = 2;
    for (node, (region, datacenter)) in [
        (41, ("tokyo", "tokyo-2")),
        (42, ("osaka", "osaka-1")),
        (43, ("osaka", "osaka-2")),
    ] {
        let declaration = Declaration::new(place(region, datacenter), Capacity::new(8, 32, 1000));
        for mutation in [
            admission(&operator(node), &[1, 2, 3]),
            recording_as(node, &operator(node), declaration.clone()),
        ] {
            version += 1;
            assert_eq!(meta.make(&mutation), meta.applied(version));
        }
    }
    assert_eq!(
        meta.make(&charter(7, &[11, 41, 42, 43], &[1, 2, 3], &[11, 41, 42])),
        meta.applied(version + 1),
        "one in each data center"
    );
    assert_eq!(
        meta.make(&requiring(3, 8, [faults, faults], &[1, 2, 3])),
        meta.applied(version + 2)
    );
    let domain = domain_of(7, &[11, 41, 42, 43]);
    let handing = |members: &[u64]| handover(7, domain, 1, members, &[11, 41, 42]);
    assert_eq!(
        meta.make(&handing(&[11, 41, 42, 43])),
        refused(&Refusal::Unfit(Shortfall::Region("tokyo".parse().unwrap()))),
        "two in a region, where a committee of 4 tolerates one fault"
    );
    let two = Share::Most(NonZeroU16::new(2).unwrap());
    assert_eq!(
        meta.make(&requiring(4, 8, [two, faults], &[1, 2, 3])),
        meta.applied(version + 3)
    );
    assert_eq!(
        meta.make(&handing(&[11, 41, 42, 43])),
        meta.applied(version + 4),
        "two a region"
    );
}

#[test]
fn a_standby_node_that_fits_replaces_a_member() {
    let mut meta = Meta::new();
    assert_eq!(
        meta.make(&charter(7, &[11, 12, 13, 14], &[1, 2, 3], &[11, 12, 13])),
        meta.applied(1)
    );
    let replacement = |on: &Meta, leaving: u64| {
        Registry::replacement(
            on.ledger.kv(),
            &committee(&[11, 12, 13, 14]),
            NodeId::new(leaving),
        )
        .map(|found| found.map(|successor| successor.listening().node().get()))
    };
    assert_eq!(
        replacement(&meta, 12),
        Ok(None),
        "no standby node said where it listens"
    );
    let mut version = 1;
    for (node, replaced, why) in [
        (6, 6, "the only one that said"),
        (5, 5, "the least that sits nowhere"),
        (11, 5, "a member is no standby"),
    ] {
        version += 1;
        assert_eq!(
            meta.make(&listening_at(node, 1, &operator(node))),
            meta.applied(version)
        );
        assert_eq!(replacement(&meta, 12), Ok(Some(replaced)), "{why}");
    }
    assert_eq!(replacement(&meta, 5), Ok(None), "not a member");
    // Three of a data center at most: every standby node stands in
    // tokyo/tokyo-1 with three of the members.
    let three = Share::Most(NonZeroU16::new(3).unwrap());
    assert_eq!(
        meta.make(&requiring(1, 8, [Share::Any, three], &[1, 2, 3])),
        meta.applied(version + 1)
    );
    assert_eq!(replacement(&meta, 12), Ok(None), "none fits");
    let osaka = Declaration::new(place("osaka", "osaka-1"), Capacity::new(8, 32, 1000));
    for mutation in [
        admission(&operator(41), &[1, 2, 3]),
        recording_as(41, &operator(41), osaka),
        listening_at(41, 1, &operator(41)),
    ] {
        let _settled = meta.make(&mutation);
    }
    assert_eq!(replacement(&meta, 12), Ok(Some(41)), "one apart");
    assert_eq!(
        Registry::replacement(meta.ledger.kv(), &committee(&[1, 2, 3, 4]), NodeId::new(1)),
        Ok(None),
        "the meta shard's first committee, whose nodes no operator records"
    );
}

#[test]
fn the_meta_shard_stands_as_its_last_change_left_it() {
    let mut meta = Meta::new();
    let first = meta.standing(0);
    let version = meta.version();
    assert_eq!(
        meta.make(&listening_at(6, 1, &operator(6))),
        meta.applied(version + 1)
    );
    assert_eq!(meta.standing(0), first, "the first committee, written down");
    let handing = handover(0, domain_of(0, &[1, 2, 3, 4]), 1, &[5, 6, 7, 8], &[1, 2, 3]);
    assert_eq!(meta.make(&handing), meta.applied(version + 2));
    let changed = meta.standing(0).unwrap();
    let domain = changed.vouchers().domain();
    assert_eq!(
        meta.make(&listening_in(domain, 6, 2, &operator(6))),
        meta.applied(version + 3)
    );
    assert_eq!(
        meta.standing(0),
        Some(changed),
        "a later record leaves the change"
    );
}

#[test]
fn a_member_reads_whom_to_seat_from_the_registry_s_keys() {
    let mut meta = Meta::new();
    assert_eq!(
        meta.make(&charter(7, &[11, 12, 13, 14], &[1, 2, 3], &[11, 12, 13])),
        meta.applied(1)
    );
    assert_eq!(
        meta.make(&listening_at(6, 1, &operator(6))),
        meta.applied(2)
    );
    let kv = meta.ledger.kv();
    let entries = Standby::spans()
        .iter()
        .flat_map(|span| {
            kv.iter()
                .filter(|(key, _)| span.contains(key))
                .map(|(key, value)| (key.to_vec(), value.to_vec()))
                .collect::<Vec<_>>()
        })
        .collect();
    let standby = Standby::new(entries);
    let kept_here = Standby::kept(kv);
    assert!(kept_here.records(ShardId::new(7)), "chartered");
    assert!(!kept_here.records(ShardId::new(8)), "never chartered");
    let (kept, stopped) = (Track::new(8, 0).unwrap(), Track::new(8, 0b111).unwrap());
    let tracks = |of_12| {
        [(11, kept), (12, of_12), (13, kept), (14, kept)]
            .into_iter()
            .map(|(node, track)| (NodeId::new(node), track))
            .collect::<BTreeMap<_, _>>()
    };
    let shard = ShardId::new(7);
    let handed = standby
        .change(shard, Epoch::FIRST, &tracks(stopped))
        .unwrap()
        .unwrap();
    assert_eq!(
        handed.epoch(),
        Epoch::new(1),
        "the epoch after the charter's"
    );
    assert_eq!(
        handed
            .committee()
            .members()
            .map(NodeId::get)
            .collect::<Vec<_>>(),
        [6, 11, 13, 14],
        "node 6 in 12's place"
    );
    let listening = Registry::listening(kv, NodeId::new(6)).unwrap().unwrap();
    assert_eq!(
        handed.peers().get(&NodeId::new(6)),
        Some(listening.peer()),
        "where node 6 said it listens"
    );
    assert_eq!(
        handed.peers().get(&NodeId::new(11)),
        change(0, &[11, 12, 13, 14]).peers().get(&NodeId::new(11)),
        "the others where the registry has them"
    );
    assert_eq!(
        standby.change(shard, Epoch::FIRST, &tracks(kept)),
        Ok(None),
        "none stopped"
    );
    assert_eq!(
        kept_here.change(shard, Epoch::FIRST, &tracks(stopped)),
        Ok(Some(handed)),
        "alike, read from the registry's own replica"
    );
    let first = [1, 2, 3, 4]
        .map(|node| (NodeId::new(node), Track::new(8, 0).unwrap()))
        .into_iter()
        .collect();
    assert_eq!(
        standby.change(ShardId::META, Epoch::FIRST, &first),
        Ok(None),
        "the meta shard's first committee is recorded with the first record"
    );
    assert_eq!(
        standby.change(ShardId::new(8), Epoch::FIRST, &tracks(stopped)),
        Err(Refusal::Unknown(ShardId::new(8))),
        "no such shard"
    );
    assert_eq!(
        standby.change(shard, Epoch::new(1), &tracks(stopped)),
        Err(Refusal::Behind(shard, Epoch::FIRST)),
        "the registry has not recorded the shard's last change"
    );
}

#[test]
fn an_operator_says_where_its_node_listens() {
    let mut meta = Meta::new();
    let (alice, stranger) = (operator(5), key(201));
    assert_eq!(
        meta.make(&listening_at(41, 1, &alice)),
        refused(&Refusal::Unrecorded(NodeId::new(41))),
        "no such node"
    );
    assert_eq!(
        meta.make(&listening_at(5, 1, &stranger)),
        refused(&Refusal::Unvouched(Principal::of(&alice.verifying_key()))),
        "another's signature"
    );
    assert_eq!(
        Registry::listening(meta.ledger.kv(), NodeId::new(5)),
        Ok(None)
    );
    assert_eq!(meta.make(&listening_at(5, 2, &alice)), meta.applied(1));
    let held = Registry::listening(meta.ledger.kv(), NodeId::new(5))
        .unwrap()
        .unwrap();
    assert_eq!(
        (held.node(), held.serial(), held.peer()),
        (
            NodeId::new(5),
            2,
            change(0, &[5]).peers().values().next().unwrap()
        ),
        "recorded"
    );
    for serial in [1, 2] {
        assert_eq!(
            meta.make(&listening_at(5, serial, &alice)),
            refused(&Refusal::Outdated { held: 2 }),
            "serial {serial} is not past 2"
        );
    }
    assert_eq!(meta.make(&listening_at(5, 3, &alice)), meta.applied(2));
    assert_eq!(
        meta.make(&listening_at(6, 1, &operator(6))),
        meta.applied(3),
        "each node its own"
    );
    let (domain, elsewhere) = (self::meta().domain(), domain_of(40, &[11, 12, 13, 14]));
    let said = held.statement(domain);
    let moved = change(0, &[6]).peers().values().next().unwrap().clone();
    for other in [
        Listening::new(NodeId::new(6), 2, held.peer().clone()),
        Listening::new(NodeId::new(5), 3, held.peer().clone()),
        Listening::new(NodeId::new(5), 2, moved),
    ] {
        assert_ne!(said, other.statement(domain), "another word");
    }
    assert_ne!(said, held.statement(elsewhere), "another domain");
}

#[test]
fn a_member_votes_with_the_key_it_is_recorded_under() {
    let mut meta = Meta::new();
    // Node 11's id, with node 41's key.
    let impostor =
        Committee::new(std::iter::once((NodeId::new(11), key(41).verifying_key())).collect())
            .unwrap();
    let peers = std::iter::once((
        NodeId::new(11),
        Peer::new(
            SocketAddr::from(([127, 0, 0, 1], 7011)),
            key(41).verifying_key(),
        ),
    ))
    .collect();
    let first = Change::new(Epoch::FIRST, impostor, peers).unwrap();
    let charter = Charter::new(ShardId::new(7), first).unwrap();
    let mutation = Mutation::Charter(CharterCertificate::new(
        charter.clone(),
        signed(&[1, 2, 3], &charter.statement(self::meta().domain())),
        Signatures::new([(
            NodeId::new(11),
            key(41).sign(&charter.statement(charter.vouchers().domain())),
        )]),
    ));
    assert_eq!(
        meta.make(&mutation),
        refused(&Refusal::Unseated(NodeId::new(11))),
        "another key"
    );
}

proptest! {
    #[test]
    fn any_bytes_read_or_are_refused(bytes in proptest::collection::vec(any::<u8>(), 0..256)) {
        let mut meta = Meta::bare();
        let settled = meta.submit(bytes);
        prop_assert!(matches!(settled, Settled::Disallowed(_)), "{settled:?}");
        prop_assert_eq!(meta.version(), 0);
    }
}

#[test]
fn what_is_signed_names_whom_it_admits_and_where() {
    let (domain, elsewhere) = (
        meta().domain(),
        Domain::of(ShardId::new(40), &committee(&[1, 2, 3, 4])),
    );
    let (alice, bob) = (key(201).verifying_key(), key(202).verifying_key());
    let admission = OperatorCertificate::statement(&alice, domain);
    assert_ne!(
        admission,
        OperatorCertificate::statement(&bob, domain),
        "another operator"
    );
    assert_ne!(
        admission,
        OperatorCertificate::statement(&alice, elsewhere),
        "another domain"
    );
    let node = |id: u64| {
        Node::new(
            NodeId::new(id),
            key(id).verifying_key(),
            Principal::of(&alice),
            declared(8),
        )
    };
    let recording = node(41).statement(domain);
    assert_ne!(recording, node(42).statement(domain), "another node");
    let elsewhere_declared = Node::new(
        NodeId::new(41),
        key(41).verifying_key(),
        Principal::of(&alice),
        declared(16),
    );
    assert_ne!(
        recording,
        elsewhere_declared.statement(domain),
        "another declaration"
    );
    assert_ne!(recording, node(41).statement(elsewhere), "another domain");
    assert_ne!(recording, admission, "an admission");
    let claim = |id: u32, name: &str| Claim::new(named(id, name), Principal::of(&alice));
    let claimed = claim(3, "logs").statement(domain);
    assert_ne!(
        claimed,
        claim(4, "logs").statement(domain),
        "another namespace"
    );
    assert_ne!(claimed, claim(3, "sink").statement(domain), "another name");
    assert_ne!(
        claimed,
        claim(3, "logs").statement(elsewhere),
        "another domain"
    );
    let leave = |shard: u64, id: u32| Leave::new(ShardId::new(shard), NamespaceId::new(id));
    let left = leave(7, 3).statement(domain);
    assert_ne!(left, leave(8, 3).statement(domain), "another shard");
    assert_ne!(left, leave(7, 4).statement(domain), "another namespace");
    assert_ne!(left, leave(7, 3).statement(elsewhere), "another domain");
    assert_ne!(left, claimed, "a claim");
    let region = |operator: &oleaph_crypto::VerifyingKey, serial: u64, members: &[u64]| {
        Region::new(
            Principal::of(operator),
            serial,
            change(0, members).peers().clone(),
        )
        .unwrap()
    };
    let said = region(&alice, 1, &[41]).statement(domain);
    assert_ne!(
        said,
        region(&bob, 1, &[41]).statement(domain),
        "another operator"
    );
    assert_ne!(
        said,
        region(&alice, 2, &[41]).statement(domain),
        "another serial"
    );
    assert_ne!(
        said,
        region(&alice, 1, &[42]).statement(domain),
        "another member"
    );
    assert_ne!(
        said,
        region(&alice, 1, &[41]).statement(elsewhere),
        "another domain"
    );
    assert!(
        said.starts_with(domain.as_bytes().as_slice()),
        "in its domain"
    );
}

#[test]
fn an_admitted_operator_claims_its_namespaces() {
    let mut meta = Meta::new();
    let (alice, stranger) = (operator(5), key(201));
    let alice_is = Principal::of(&alice.verifying_key());
    assert_eq!(
        meta.make(&claiming(3, &stranger, &stranger)),
        refused(&Refusal::Stranger(Principal::of(&stranger.verifying_key()))),
        "not admitted"
    );
    assert_eq!(
        meta.make(&claiming(3, &alice, &stranger)),
        refused(&Refusal::Unvouched(alice_is)),
        "another's signature"
    );
    let namespace = NamespaceId::new(3);
    assert_eq!(
        Registry::namespace(meta.ledger.kv(), namespace).unwrap(),
        None
    );
    assert_eq!(meta.make(&claiming(3, &alice, &alice)), meta.applied(1));
    assert_eq!(
        Registry::namespace(meta.ledger.kv(), namespace).unwrap(),
        Some(Holder::Operator(alice_is)),
        "claimed"
    );
    assert_eq!(
        Registry::named(meta.ledger.kv(), &"ns3".parse().unwrap()).unwrap(),
        Some(namespace),
        "by its name"
    );
    let bob = operator(6);
    assert_eq!(
        meta.make(&claiming(3, &bob, &bob)),
        refused(&Refusal::Claimed(namespace)),
        "once"
    );
    assert_eq!(meta.make(&claiming(4, &bob, &bob)), meta.applied(2));
    assert_eq!(
        Registry::namespace(meta.ledger.kv(), NamespaceId::new(4)).unwrap(),
        Some(Holder::Operator(Principal::of(&bob.verifying_key()))),
        "each its own"
    );
    assert_eq!(
        meta.make(&claiming_as(named(5, "ns3"), &bob, &bob)),
        refused(&Refusal::Named("ns3".parse().unwrap())),
        "a name once"
    );
}

#[test]
fn an_admitted_operator_says_where_its_region_meta_listens() {
    let mut meta = Meta::new();
    let (alice, stranger) = (operator(5), key(201));
    let alice_is = Principal::of(&alice.verifying_key());
    assert_eq!(
        meta.make(&locating(&stranger, 1, &[41], &stranger)),
        refused(&Refusal::Stranger(Principal::of(&stranger.verifying_key()))),
        "not admitted"
    );
    assert_eq!(
        meta.make(&locating(&alice, 1, &[41], &stranger)),
        refused(&Refusal::Unvouched(alice_is)),
        "another's signature"
    );
    assert_eq!(Registry::region(meta.ledger.kv(), alice_is).unwrap(), None);
    assert_eq!(
        meta.make(&locating(&alice, 2, &[41, 42, 43], &alice)),
        meta.applied(1)
    );
    let region = Registry::region(meta.ledger.kv(), alice_is)
        .unwrap()
        .unwrap();
    assert_eq!(
        (region.operator(), region.serial(), region.entries()),
        (alice_is, 2, change(0, &[41, 42, 43]).peers()),
        "recorded"
    );
    for serial in [1, 2] {
        assert_eq!(
            meta.make(&locating(&alice, serial, &[44], &alice)),
            refused(&Refusal::Outdated { held: 2 }),
            "serial {serial} is not past 2"
        );
    }
    assert_eq!(
        meta.make(&locating(&alice, 3, &[44], &alice)),
        meta.applied(2)
    );
    assert_eq!(
        Registry::region(meta.ledger.kv(), alice_is)
            .unwrap()
            .unwrap()
            .entries(),
        change(0, &[44]).peers(),
        "the newer word stands"
    );
    let bob = operator(6);
    assert_eq!(
        meta.make(&locating(&bob, 1, &[45], &bob)),
        meta.applied(3),
        "each operator its own"
    );
    assert_eq!(
        Registry::region(meta.ledger.kv(), alice_is)
            .unwrap()
            .unwrap()
            .serial(),
        3,
        "alice's stands"
    );
}

#[test]
fn a_region_lists_one_to_sixteen_members_in_order() {
    let alice = Principal::of(&operator(5).verifying_key());
    let members = |count: u64| change(0, &(1..=count).collect::<Vec<_>>()).peers().clone();
    let most = u64::try_from(MAX_ENTRIES).unwrap();
    assert_eq!(Region::new(alice, 1, BTreeMap::new()), None, "none");
    assert!(Region::new(alice, 1, members(most)).is_some(), "sixteen");
    assert_eq!(
        Region::new(alice, 1, members(most.checked_add(1).unwrap())),
        None,
        "seventeen"
    );
    // The entries of a region read only in ascending order.
    let Mutation::Locate(certificate) = locating(&operator(5), 1, &[41, 42], &operator(5)) else {
        panic!("a region")
    };
    let bytes = Mutation::Locate(certificate).encode().unwrap();
    let peers = change(0, &[41, 42]).peers().clone();
    let mut first = 41_u64.to_le_bytes().to_vec();
    peers[&NodeId::new(41)].encode(&mut first);
    let mut second = 42_u64.to_le_bytes().to_vec();
    peers[&NodeId::new(42)].encode(&mut second);
    let at = bytes
        .windows(first.len())
        .position(|window| window == first.as_slice())
        .unwrap();
    let swapped = [
        &bytes[..at],
        second.as_slice(),
        first.as_slice(),
        &bytes[at
            .checked_add(first.len())
            .unwrap()
            .checked_add(second.len())
            .unwrap()..],
    ]
    .concat();
    assert_eq!(Mutation::decode(&swapped), Err(DecodeError::Invalid));
}

/// Where the namespace named `name` lives, as a client finds it in `kv`.
fn found(kv: &KvState, name: &str) -> Result<Found, DecodeError> {
    let name = name.parse().map_err(|_| DecodeError::Invalid)?;
    let mut finding = Finding::new(name);
    loop {
        match finding.clone().read(kv.get(&finding.key()))? {
            Step::Read(next) => finding = next,
            Step::Found(found) => return Ok(found),
            _ => return Err(DecodeError::Invalid),
        }
    }
}

#[test]
fn a_client_finds_a_namespace_by_its_name() {
    let mut meta = Meta::new();
    let members = [11, 12, 13, 14];
    let charter = Charter::new(ShardId::new(7), change(0, &members))
        .unwrap()
        .keeping(named(3, "ledger"));
    let by_meta = signed(&[1, 2, 3], &charter.statement(self::meta().domain()));
    let own = signed(
        &[11, 12, 13],
        &charter.statement(charter.vouchers().domain()),
    );
    let chartered = Mutation::Charter(CharterCertificate::new(charter, by_meta, own));
    assert_eq!(meta.make(&chartered), meta.applied(1));
    let alice = operator(5);
    assert_eq!(meta.make(&claiming(4, &alice, &alice)), meta.applied(2));
    let alice_is = Principal::of(&alice.verifying_key());

    let whole = Shard::whole(NamespaceId::new(3), ShardId::new(7));
    assert_eq!(
        found(meta.ledger.kv(), "ledger"),
        Ok(Found::Shards {
            namespace: NamespaceId::new(3),
            map: ShardMap::from_shards(NamespaceId::new(3), [whole]).unwrap(),
            standings: BTreeMap::from([(ShardId::new(7), meta.standing(7).unwrap())]),
        }),
        "a BFT namespace, in its shard"
    );
    assert_eq!(
        meta.standing(7).unwrap().peers(),
        change(0, &members).peers(),
        "where its members listen"
    );
    assert_eq!(
        found(meta.ledger.kv(), "ns4"),
        Ok(Found::Region {
            namespace: NamespaceId::new(4),
            operator: alice_is,
            region: None,
        }),
        "a crash fault tolerant namespace whose operator has not said where"
    );
    assert_eq!(
        meta.make(&locating(&alice, 1, &[41], &alice)),
        meta.applied(3)
    );
    assert_eq!(
        found(meta.ledger.kv(), "ns4"),
        Ok(Found::Region {
            namespace: NamespaceId::new(4),
            operator: alice_is,
            region: Registry::region(meta.ledger.kv(), alice_is).unwrap(),
        }),
        "and once it has"
    );
    assert_eq!(
        found(meta.ledger.kv(), "nowhere"),
        Ok(Found::Unnamed),
        "no such name"
    );
}

#[test]
fn a_finding_reads_only_what_the_registry_holds() {
    let finding = Finding::new("ledger".parse().unwrap());
    let Ok(Step::Read(holder)) = finding.clone().read(Some(&3_u32.to_le_bytes())) else {
        panic!("the holder next")
    };
    assert_ne!(holder.key(), finding.key(), "another key");
    assert_eq!(
        holder.clone().read(None),
        Err(DecodeError::Invalid),
        "a named namespace no one holds"
    );
    assert!(finding.read(Some(&[3])).is_err(), "an id cut short");
    // The shard a holder names, which stands nowhere.
    let mut shard = vec![1];
    shard.extend_from_slice(&7_u64.to_le_bytes());
    let Ok(Step::Read(standing)) = holder.clone().read(Some(&shard)) else {
        panic!("the standing next")
    };
    assert_eq!(
        standing.read(None),
        Err(DecodeError::Invalid),
        "no standing"
    );
    // An operator's region that does not read.
    let mut runs = vec![0];
    oleaph_codec::put_bytes(
        &mut runs,
        Principal::of(&operator(5).verifying_key()).as_bytes(),
    )
    .unwrap();
    let Ok(Step::Read(region)) = holder.read(Some(&runs)) else {
        panic!("the region next")
    };
    assert!(region.read(Some(&[1])).is_err(), "not a region");
}

#[test]
fn a_charter_keeps_its_namespace_by_its_name() {
    let mut meta = Meta::new();
    let members = [11, 12, 13, 14];
    let keeping = |shard: u64, namespace: Named| {
        let charter = Charter::new(ShardId::new(shard), change(0, &members))
            .unwrap()
            .keeping(namespace);
        let by_meta = signed(&[1, 2, 3], &charter.statement(self::meta().domain()));
        let own = signed(
            &[11, 12, 13],
            &charter.statement(charter.vouchers().domain()),
        );
        Mutation::Charter(CharterCertificate::new(charter, by_meta, own))
    };
    let mutation = keeping(7, named(3, "ledger"));
    let Mutation::Charter(certificate) = &mutation else {
        panic!("a charter")
    };
    assert_eq!(
        certificate.charter().namespace(),
        Some(&named(3, "ledger")),
        "the namespace it keeps"
    );
    assert_eq!(
        Mutation::decode(&mutation.encode().unwrap()),
        Ok(mutation.clone()),
        "round trip"
    );
    assert_eq!(meta.make(&mutation), meta.applied(1));
    let kv = meta.ledger.kv();
    assert_eq!(
        Registry::named(kv, &"ledger".parse().unwrap()).unwrap(),
        Some(NamespaceId::new(3)),
        "by its name"
    );
    assert_eq!(
        Registry::namespace(kv, NamespaceId::new(3)).unwrap(),
        Some(Holder::Shard(ShardId::new(7))),
        "in its shard"
    );
    assert_eq!(
        meta.make(&keeping(8, named(4, "ledger"))),
        refused(&Refusal::Named("ledger".parse().unwrap())),
        "a name once"
    );
    let alice = operator(5);
    assert_eq!(
        meta.make(&claiming_as(named(3, "logs"), &alice, &alice)),
        refused(&Refusal::Claimed(NamespaceId::new(3))),
        "an id once, for either kind"
    );
    assert_eq!(
        meta.make(&leaving(
            7,
            domain_of(7, &members),
            3,
            &[11, 12, 13],
            &alice
        )),
        refused(&Refusal::Unclaimed(NamespaceId::new(3))),
        "no leave for a BFT namespace"
    );
}

/// The meta shard, with s7 chartered by nodes 11 to 14 to keep the
/// namespace `ledger` and take namespace 5's word, and s9 chartered to
/// keep none; and s7's domain.
fn ledger_to_split() -> (Meta, Domain) {
    let mut meta = Meta::new();
    let members = [11, 12, 13, 14];
    let ledger = Charter::new(ShardId::new(7), change(0, &members))
        .unwrap()
        .keeping(named(3, "ledger"));
    let by_meta = signed(&[1, 2, 3], &ledger.statement(self::meta().domain()));
    let own = signed(&[11, 12, 13], &ledger.statement(ledger.vouchers().domain()));
    let chartered = Mutation::Charter(CharterCertificate::new(ledger, by_meta, own));
    assert_eq!(meta.make(&chartered), meta.applied(1), "chartered");
    let (shard, namespace) = (ShardId::new(7), NamespaceId::new(3));
    assert_eq!(
        Registry::span(meta.ledger.kv(), shard).unwrap(),
        Some(Shard::whole(namespace, shard)),
        "the whole namespace, as chartered"
    );
    let alice = operator(5);
    let domain = domain_of(7, &members);
    for (mutation, version) in [
        (claiming(5, &alice, &alice), 2),
        (leaving(7, domain, 5, &[11, 12, 13], &alice), 3),
        (charter(9, &[21, 22, 23, 24], &[1, 2, 3], &[21, 22, 23]), 4),
    ] {
        assert_eq!(meta.make(&mutation), meta.applied(version), "recorded");
    }
    (meta, domain)
}

#[test]
fn a_split_needs_its_committee_and_a_key_inside_its_span() {
    let (mut meta, domain) = ledger_to_split();
    let shard = ShardId::new(7);
    for (mutation, refusal, why) in [
        (
            splitting(8, 0, "m", domain, &[11, 12, 13]),
            Refusal::Unknown(ShardId::new(8)),
            "no such shard",
        ),
        (
            splitting(9, 0, "m", domain_of(9, &[21, 22, 23, 24]), &[21, 22, 23]),
            Refusal::Unspanned(ShardId::new(9)),
            "a shard that keeps no namespace",
        ),
        (
            splitting(0, 0, "m", self::meta().domain(), &[1, 2, 3]),
            Refusal::Unspanned(ShardId::META),
            "the meta shard",
        ),
        (
            splitting(7, 0, "m", domain, &[11, 12]),
            Refusal::Unendorsed {
                side: Side::Committee,
                rejection: Rejection::Short { have: 2, need: 3 },
            },
            "short of a quorum",
        ),
        (
            splitting(7, 1, "m", domain, &[11, 12, 13]),
            Refusal::Astray(shard),
            "a span in another epoch",
        ),
        (
            {
                let consented = Division::new(shard, oleaph_shard::Epoch::ZERO, "n");
                Mutation::Split(DivisionCertificate::new(
                    Division::new(shard, oleaph_shard::Epoch::ZERO, "m"),
                    signed(&[11, 12, 13], &consented.statement(domain)),
                ))
            },
            Refusal::Unendorsed {
                side: Side::Committee,
                rejection: Rejection::Forged(NodeId::new(11)),
            },
            "signed for another key",
        ),
        (
            splitting(7, 0, "", domain, &[11, 12, 13]),
            Refusal::Astray(shard),
            "at the span's start",
        ),
    ] {
        assert_eq!(meta.make(&mutation), refused(&refusal), "{why}");
    }
}

#[test]
fn a_committee_splits_its_shard_s_span_into_a_new_shard() {
    let (mut meta, domain) = ledger_to_split();
    let (shard, namespace, members) = (ShardId::new(7), NamespaceId::new(3), [11, 12, 13, 14]);
    let split = splitting(7, 0, "m", domain, &[11, 12, 13]);
    assert_eq!(
        Mutation::decode(&split.encode().unwrap()),
        Ok(split.clone()),
        "round trip"
    );
    let version = meta.version();
    assert_eq!(meta.make(&split), meta.applied(version + 1));
    let kv = meta.ledger.kv();
    let next = oleaph_shard::Epoch::new(1);
    let right = ShardId::new(10);
    assert_eq!(
        Registry::span(kv, shard).unwrap(),
        Some(Shard::new(
            namespace,
            shard,
            Span::new("", End::Before(b"m".to_vec())).unwrap(),
            next
        )),
        "the keys before the split"
    );
    assert_eq!(
        Registry::span(kv, right).unwrap(),
        Some(Shard::new(
            namespace,
            right,
            Span::new("m", End::Unbounded).unwrap(),
            next
        )),
        "the rest, under one id past every id recorded"
    );
    let first = meta.standing(10).unwrap();
    assert_eq!(
        (first.epoch(), first.peers()),
        (Epoch::FIRST, &change(0, &members).peers().clone()),
        "from its first epoch, where the members are"
    );
    assert_eq!(
        first.vouchers(),
        &Vouchers::new(committee(&members), domain_of(10, &members)),
        "the same committee, in the new shard's domain"
    );
    assert_eq!(
        Registry::leaves(kv, right).unwrap(),
        BTreeSet::from([NamespaceId::new(5)]),
        "taking the word the shard takes"
    );
    assert_eq!(
        meta.make(&split),
        refused(&Refusal::Astray(shard)),
        "once: the span moved on"
    );
}

#[test]
fn a_shard_takes_a_namespace_s_word_with_its_committee_and_operator() {
    let mut meta = Meta::new();
    let members = [11, 12, 13, 14];
    assert_eq!(
        meta.make(&charter(7, &members, &[1, 2, 3], &[11, 12, 13])),
        meta.applied(1)
    );
    let (domain, alice) = (domain_of(7, &members), operator(5));
    let alice_is = Principal::of(&alice.verifying_key());
    let (shard, namespace) = (ShardId::new(7), NamespaceId::new(3));
    assert_eq!(
        meta.make(&leaving(0, self::meta().domain(), 3, &[1, 2, 3], &alice)),
        refused(&Refusal::Registry),
        "the meta shard"
    );
    assert_eq!(
        meta.make(&leaving(8, domain, 3, &[11, 12, 13], &alice)),
        refused(&Refusal::Unknown(ShardId::new(8))),
        "no such shard"
    );
    assert_eq!(
        meta.make(&leaving(7, domain, 3, &[11, 12, 13], &alice)),
        refused(&Refusal::Unclaimed(namespace)),
        "no such namespace"
    );
    assert_eq!(meta.make(&claiming(3, &alice, &alice)), meta.applied(2));
    assert_eq!(
        meta.make(&leaving(7, domain, 3, &[11, 12], &alice)),
        refused(&Refusal::Unendorsed {
            side: Side::Committee,
            rejection: Rejection::Short { have: 2, need: 3 },
        }),
        "short of a quorum"
    );
    assert_eq!(
        meta.make(&leaving(7, self::meta().domain(), 3, &[11, 12, 13], &alice)),
        refused(&Refusal::Unendorsed {
            side: Side::Committee,
            rejection: Rejection::Forged(NodeId::new(11)),
        }),
        "signed in another domain"
    );
    assert_eq!(
        meta.make(&leaving(7, domain, 3, &[11, 12, 13], &operator(6))),
        refused(&Refusal::Unvouched(alice_is)),
        "without the namespace's operator"
    );
    assert_eq!(
        Registry::leaves(meta.ledger.kv(), shard).unwrap(),
        BTreeSet::new()
    );
    assert_eq!(
        meta.make(&leaving(7, domain, 3, &[11, 12, 13], &alice)),
        meta.applied(3)
    );
    assert_eq!(
        Registry::leaves(meta.ledger.kv(), shard).unwrap(),
        BTreeSet::from([namespace]),
        "taken"
    );
    assert_eq!(
        meta.make(&leaving(7, domain, 3, &[12, 13, 14], &alice)),
        refused(&Refusal::Left { shard, namespace }),
        "once"
    );
    assert_eq!(
        Registry::leaves(meta.ledger.kv(), ShardId::new(0)).unwrap(),
        BTreeSet::new(),
        "another shard's are its own"
    );
}

/// Proofs of what the registry in `meta` lists for shard `here`, which
/// nodes 1 and 2 attest in the meta shard's domain.
fn listed(meta: &Meta, here: u64) -> Listed {
    let ledger = &meta.ledger;
    let attested = (ledger.height(), ledger.attested());
    let attestations = [1, 2].map(|node| {
        Attestation::sign(
            &key(node),
            self::meta().domain(),
            NodeId::new(node),
            attested,
            Time::new(1),
        )
    });
    let certificate = StateCertificate::of(attestations).unwrap();
    let proofs = Listings::new()
        .spans(ShardId::new(here))
        .iter()
        .map(|span| Certified::new(ledger.prove_keys(span), certificate.clone()))
        .collect();
    Listed::new(proofs).unwrap()
}

#[test]
fn a_shard_that_follows_the_registry_believes_and_takes_the_word_of_whom_it_lists() {
    let mut meta = Meta::new();
    let members = [11, 12, 13, 14];
    assert_eq!(
        meta.make(&charter(7, &members, &[1, 2, 3], &[11, 12, 13])),
        meta.applied(1)
    );
    let (domain, alice) = (domain_of(7, &members), operator(5));
    assert_eq!(meta.make(&claiming(3, &alice, &alice)), meta.applied(2));
    assert_eq!(
        meta.make(&leaving(7, domain, 3, &[11, 12, 13], &alice)),
        meta.applied(3)
    );
    let shard = Shard::whole(NamespaceId::new(1), ShardId::new(7));
    let terms = Terms::first()
        .with(Setting::Peer(ShardId::META, self::meta()))
        .with(Setting::Follow(ShardId::META));
    let mut follower = Ledger::new(ShardState::new(shard, KvState::default()))
        .on(terms)
        .listed(Arc::new(Listings::new()));
    let version = Registry::version(meta.ledger.kv()).unwrap();
    let block = Block::new(
        View::new(1),
        Justify::Genesis,
        Time::ZERO,
        vec![listed(&meta, 7).order().unwrap().encode()],
    );
    assert_eq!(
        follower.apply(&block, &self::meta()),
        vec![Settled::Listed(version, Vec::new())]
    );
    assert_eq!(
        follower.terms().to_string(),
        format!("0: on word, peer s0, peer s7, mix ns3, follow s0 at {version}"),
        "the meta shard, the shard itself, and the namespace it takes the word of"
    );
    let other = Block::new(
        View::new(2),
        Justify::Genesis,
        Time::ZERO,
        vec![listed(&meta, 8).order().unwrap().encode()],
    );
    assert!(
        matches!(
            follower.apply(&other, &self::meta()).as_slice(),
            [Settled::Unlisted(_)]
        ),
        "another shard's listing, of the same version"
    );
}

#[test]
fn a_shard_that_follows_the_registry_splits_as_it_records() {
    let (mut meta, domain) = ledger_to_split();
    let (shard, namespace) = (ShardId::new(7), NamespaceId::new(3));
    let version = meta.version();
    assert_eq!(
        meta.make(&splitting(7, 0, "m", domain, &[11, 12, 13])),
        meta.applied(version + 1)
    );
    let mut kv = KvState::default();
    let _put = kv.apply(
        Version::new(1),
        Command::Kv(WriteBatch::new().put("z", "2")),
    );
    let terms = Terms::first()
        .with(Setting::Peer(ShardId::META, self::meta()))
        .with(Setting::Follow(ShardId::META));
    let mut follower = Ledger::new(ShardState::new(Shard::whole(namespace, shard), kv))
        .on(terms)
        .listed(Arc::new(Listings::new()));
    let block = Block::new(
        View::new(1),
        Justify::Genesis,
        Time::ZERO,
        vec![listed(&meta, 7).order().unwrap().encode()],
    );
    let recorded = Registry::version(meta.ledger.kv()).unwrap();
    let settled = follower.apply(&block, &self::meta());
    let [Settled::Listed(taken, parted)] = settled.as_slice() else {
        panic!("not listed: {settled:?}");
    };
    let [right] = parted.as_slice() else {
        panic!("one new shard: {parted:?}");
    };
    assert_eq!(*taken, recorded);
    let span = |id| Registry::span(meta.ledger.kv(), id).unwrap();
    assert_eq!(Some(follower.shard()), span(shard).as_ref(), "as recorded");
    assert_eq!(follower.kv().get(b"z"), None, "handed on");
    let vouchers = meta.standing(10).unwrap().vouchers().clone();
    assert_eq!(
        right.vouchers(),
        Some(&vouchers),
        "as the registry lists it"
    );
    let right = Ledger::born(right.clone());
    assert_eq!(Some(right.shard()), span(ShardId::new(10)).as_ref());
    assert_eq!(right.kv().get(b"z"), Some(b"2".as_slice()), "with its keys");
}
