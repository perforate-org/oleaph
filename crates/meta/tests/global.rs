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

use oleaph_bft::dag::{Applied as Said, Track};
use oleaph_bft::{
    Change, Committee, Disallowed, Division, Domain, Epoch, Feed, Feeds, Height, Ledger, Listed,
    Rejection, Setting, Settled, Signatures, Succession, Terms, Time, Vouchers,
};
use oleaph_codec::DecodeError;
use oleaph_consensus::{NodeId, Peer};
use oleaph_crypto::merkle::Digest;
use oleaph_crypto::{SigningKey, VerifyingKey};
use oleaph_meta::global::{
    AnchorCertificate, Capacity, Charter, CharterCertificate, Claim, ClaimCertificate, Declaration,
    DivisionCertificate, Feeding, FeedingCertificate, Lapses, Leave, LeaveCertificate, Listening,
    ListeningCertificate, Listings, MAX_ENTRIES, Mutation, Named, Node, NodeCertificate,
    OperatorCertificate, Place, Pledge, Refusal, Region, RegionCertificate, Registry, Requirements,
    RequirementsCertificate, Share, Shortfall, Side, Standby, Standing,
};
use oleaph_shard::{Applied, NamespaceId, Shard, ShardId, ShardState};
use oleaph_storage::{Command, KvState, Outcome, Version, WriteBatch};
use oleaph_storage::{End, Span};
use proptest::prelude::*;

use self::fixture::{
    Operator, certificate, change, committee, heirs, key, pledging, settle, signed, voting,
};

#[path = "global/conveying.rs"]
mod conveying;
#[path = "global/fixture.rs"]
mod fixture;
#[path = "global/namespaces.rs"]
mod namespaces;

/// The meta shard, which holds every key.
fn meta_shard() -> Shard {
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

/// The end of the epoch that decided in `domain` with `next`, on the word
/// of `signers`.
fn closed(next: Change, domain: Domain, signers: &[u64]) -> Succession {
    let signers = voting(&committee(signers), signers);
    let signers = signers.iter().map(|(member, key)| (*member, key));
    Succession::sign(next, domain, signers)
}

/// The change of `shard` to `members` in `epoch`, with which `signers`
/// closed the epoch before, in `domain`.
fn handover(shard: u64, domain: Domain, epoch: u64, members: &[u64], signers: &[u64]) -> Mutation {
    let next = change(epoch, members);
    Mutation::Change {
        shard: ShardId::new(shard),
        succession: closed(next, domain, signers),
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
    /// The meta shard, with [`SEATED`] recorded, each of which said it votes
    /// with its key.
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
            let pledge = pledging(node, &key(node), &key(node), self::meta().domain());
            assert_eq!(meta.make(&pledge), meta.applied(1), "node {node}'s key");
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
        settle(&mut self.ledger, self.view, command, &meta())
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
fn operator(node: u64) -> Operator {
    Operator::new(node.checked_add(100).unwrap())
}

/// `operator`'s admission, signed by `by_meta` and the operator.
fn admission(operator: &Operator, by_meta: &[u64]) -> Mutation {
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
fn recording(node: u64, operator: &Operator) -> Mutation {
    recording_as(node, operator, declared(8))
}

/// Node `node`, which `operator` runs and vouches for, declared as
/// `declared`.
fn recording_as(node: u64, operator: &Operator, declared: Declaration) -> Mutation {
    let recorded = Node::new(
        NodeId::new(node),
        key(node).verifying_key(),
        operator.principal(),
        declared,
    );
    let signature = operator.sign(&recorded.statement(meta().domain()));
    Mutation::Node(NodeCertificate::new(recorded, signature))
}

/// Where node `node` listens, as its operator's `serial`th word, signed
/// by `signer`.
fn listening_at(node: u64, serial: u64, signer: &Operator) -> Mutation {
    listening_in(meta().domain(), node, serial, signer)
}

/// [`listening_at`], signed in `domain`, the meta shard's of the day.
fn listening_in(domain: Domain, node: u64, serial: u64, signer: &Operator) -> Mutation {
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
fn claiming(namespace: u32, operator: &Operator, signer: &Operator) -> Mutation {
    claiming_as(
        named(namespace, &format!("ns{namespace}")),
        operator,
        signer,
    )
}

/// `operator`'s claim of `namespace`, signed by `signer`.
fn claiming_as(namespace: Named, operator: &Operator, signer: &Operator) -> Mutation {
    let claim = Claim::new(namespace, operator.principal());
    let signature = signer.sign(&claim.statement(meta().domain()));
    Mutation::Claim(ClaimCertificate::new(claim, signature))
}

/// `operator`'s region meta of `members`, as its `serial`th word, signed
/// by `signer`.
fn locating(operator: &Operator, serial: u64, members: &[u64], signer: &Operator) -> Mutation {
    let region = Region::new(
        operator.principal(),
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
    operator: &Operator,
) -> Mutation {
    let leave = Leave::new(ShardId::new(shard), NamespaceId::new(namespace));
    Mutation::Leave(LeaveCertificate::new(
        leave,
        signed(by_committee, &leave.statement(domain)),
        operator.sign(&leave.statement(meta().domain())),
    ))
}

/// Leave for `operator` to import `namespace`'s keys into the keys of
/// `shard` from `start` on, signed by `by_committee` in `domain`.
fn feeding(
    shard: u64,
    domain: Domain,
    (operator, namespace): (&Operator, u32),
    start: &str,
    by_committee: &[u64],
) -> Mutation {
    let feeding = Feeding::new(ShardId::new(shard), fed(operator, namespace, start));
    let statement = feeding.statement(domain);
    let signatures = signed(by_committee, &statement);
    Mutation::Feed(FeedingCertificate::new(
        feeding,
        signatures,
        Some(operator.sign(&statement)),
    ))
}

/// The feed of `operator` from `namespace` into the keys from `start` on.
fn fed(operator: &Operator, namespace: u32, start: &str) -> Feed {
    Feed::new(
        operator.principal(),
        NamespaceId::new(namespace),
        Span::new(start, End::Unbounded).unwrap(),
    )
}

/// The members of `shard`, as the tests of splits charter it.
const fn signers_of(shard: u64) -> &'static [u64] {
    match shard {
        0 => &[1, 2, 3, 4],
        9 => &[21, 22, 23, 24],
        _ => &[11, 12, 13, 14],
    }
}

/// The split of `shard`, whose span is in `epoch`, at `at`, signed by
/// `signers` in `domain`.
fn splitting(shard: u64, epoch: u64, at: &str, domain: Domain, signers: &[u64]) -> Mutation {
    let heirs = heirs(&committee(signers_of(shard)));
    let epoch = oleaph_shard::Epoch::new(epoch);
    let division = Division::new(ShardId::new(shard), epoch, at, heirs);
    let signatures = signed(signers, &division.statement(domain));
    Mutation::Split(DivisionCertificate::new(division, signatures))
}

/// The ledger of a shard at `height`, as its members apply it.
fn ledger_at(height: u64) -> Said {
    let tag = u8::try_from(height.checked_rem(251).unwrap()).unwrap();
    Said::new(Height::new(height), Digest::new([tag; 32]))
}

/// The ledger of `shard` at `height`, to anchor, which `signers` say in
/// `domain` that they applied.
fn anchoring(shard: u64, height: u64, domain: Domain, signers: &[u64]) -> Mutation {
    let certificate = certificate(ledger_at(height), signers, domain);
    Mutation::Anchor(AnchorCertificate::new(ShardId::new(shard), certificate))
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
        meta.make(&charter(7, &members, &[1, 2, 3], &members)),
        meta.applied(1)
    );
    assert_eq!(meta.version(), 1, "one version");
    assert_eq!(
        Registry::recorded(meta.ledger.kv(), meta.base + 1).unwrap(),
        Some(charter(7, &members, &[1, 2, 3], &members)),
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
        meta.make(&charter(
            8,
            &[21, 22, 23, 24],
            &[2, 3, 4],
            &[21, 22, 23, 24]
        )),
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
            charter(7, &members, &[1, 2], &members),
            Refusal::Unendorsed {
                side: Side::Meta,
                rejection: short,
            },
        ),
        (
            charter(7, &members, &[1, 2, 3], &[11, 12, 13]),
            Refusal::Unseated(NodeId::new(14)),
        ),
        (
            charter(7, &members, &[1, 2, 11], &members),
            Refusal::Unendorsed {
                side: Side::Meta,
                rejection: Rejection::Stranger(NodeId::new(11)),
            },
        ),
        (
            charter(7, &members, &[1, 2, 3], &[1, 12, 13, 14]),
            Refusal::Unseated(NodeId::new(11)),
        ),
        (charter(0, &members, &[1, 2, 3], &members), Refusal::Meta),
    ] {
        assert_eq!(meta.make(&mutation), refused(&refusal), "{refusal}");
    }
    assert_eq!(meta.version(), 0, "nothing recorded");
    assert_eq!(meta.standing(7), None, "not chartered");
    assert_eq!(
        Refusal::Unendorsed {
            side: Side::Committee,
            rejection: Rejection::Short { have: 2, need: 3 },
        }
        .to_string(),
        "the committee of today does not consent: 2 signatures where 3 are needed"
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
        refused(&Refusal::Unseated(NodeId::new(11))),
    );
}

#[test]
fn a_shard_is_chartered_once() {
    let mut meta = Meta::new();
    let members = [11, 12, 13, 14];
    assert_eq!(
        meta.make(&charter(7, &members, &[1, 2, 3], &members)),
        meta.applied(1)
    );
    assert_eq!(
        meta.make(&charter(
            7,
            &[21, 22, 23, 24],
            &[1, 2, 3],
            &[21, 22, 23, 24]
        )),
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
        meta.make(&charter(7, &first, &[1, 2, 3], &first)),
        meta.applied(1)
    );
    let domain = domain_of(7, &first);
    let next = handover(7, domain, 1, &[21, 22, 23, 24], &[11, 12, 13]);
    assert_eq!(meta.make(&next), meta.applied(2));
    let today = Vouchers::new(
        committee(&[21, 22, 23, 24]),
        domain.next(&change(1, &[21, 22, 23, 24])),
    );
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
        meta.make(&charter(
            7,
            &[11, 12, 13, 14],
            &[1, 2, 3],
            &[11, 12, 13, 14]
        )),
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
        meta.submit(vec![15]),
        refused(&Refusal::Garbled(DecodeError::Tag(15)))
    );
    assert_eq!(
        meta.submit(Vec::new()),
        refused(&Refusal::Garbled(DecodeError::Truncated))
    );
    let mut trailing = charter(7, &[11, 12, 13, 14], &[1, 2, 3], &[11, 12, 13, 14])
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
        charter(7, &[11, 12, 13, 14], &[1, 2, 3], &[11, 12, 13, 14]),
        handover(7, meta().domain(), 1, &[21, 22], &[11, 12, 13]),
        admission(&Operator::new(201), &[1, 2, 3]),
        recording(41, &Operator::new(201)),
        claiming(3, &Operator::new(201), &Operator::new(201)),
        leaving(7, meta().domain(), 3, &[11, 12, 13], &Operator::new(201)),
        locating(&Operator::new(201), 1, &[41, 42, 43], &Operator::new(201)),
        requiring(1, 8, [Share::Faults, Share::Any], &[1, 2, 3]),
        listening_at(41, 3, &Operator::new(201)),
        requiring(2, 8, [Share::Any, Share::Most(NonZeroU16::MIN)], &[1, 2, 3]),
        anchoring(7, 2000, meta().domain(), &[11, 12, 13]),
        pledging(41, &key(42), &key(41), meta().domain()),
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
    let alice = Operator::new(201);
    let principal = alice.principal();
    assert_eq!(
        meta.make(&admission(&Operator::new(201), &[1, 2])),
        refused(&Refusal::Unendorsed {
            side: Side::Meta,
            rejection: Rejection::Short { have: 2, need: 3 },
        }),
        "short of a quorum"
    );
    let keys = alice.verifying_key();
    let statement = OperatorCertificate::statement(&keys, self::meta().domain());
    let impostor = Mutation::Operator(OperatorCertificate::new(
        keys.clone(),
        signed(&[1, 2, 3], &statement),
        Operator::new(202).sign(&statement),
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
        meta.make(&admission(&Operator::new(201), &[1, 2, 3])),
        meta.applied(1)
    );
    assert_eq!(
        Registry::operator(meta.ledger.kv(), principal).unwrap(),
        Some(keys),
        "admitted"
    );
    assert_eq!(
        meta.make(&admission(&Operator::new(201), &[2, 3, 4])),
        refused(&Refusal::Admitted(principal)),
        "once"
    );
}

#[test]
fn an_admitted_operator_vouches_for_its_nodes() {
    let mut meta = Meta::bare();
    let (alice, bob) = (Operator::new(201), Operator::new(202));
    let alice_is = alice.principal();
    assert_eq!(
        meta.make(&recording(41, &Operator::new(201))),
        refused(&Refusal::Stranger(alice_is)),
        "not admitted"
    );
    assert_eq!(
        meta.make(&admission(&Operator::new(201), &[1, 2, 3])),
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
        meta.make(&recording(41, &Operator::new(201))),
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
        meta.make(&charter(
            7,
            &[11, 12, 13, 41],
            &[1, 2, 3],
            &[11, 12, 13, 41]
        )),
        refused(&Refusal::Unrecorded(NodeId::new(41))),
        "a node no operator vouches for"
    );
    // Node 41 under node 11's operator, which runs two members then.
    let shared = operator(11);
    let shared_is = shared.principal();
    assert_eq!(meta.make(&recording(41, &shared)), meta.applied(1));
    assert_eq!(
        meta.make(&charter(
            7,
            &[11, 12, 13, 41],
            &[1, 2, 3],
            &[11, 12, 13, 41]
        )),
        refused(&Refusal::Crowded(shared_is)),
        "two of one operator"
    );
    assert_eq!(
        meta.make(&charter(
            7,
            &[11, 12, 13, 14],
            &[1, 2, 3],
            &[11, 12, 13, 14]
        )),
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
        meta.make(&charter(
            7,
            &[11, 12, 13, 14],
            &[1, 2, 3],
            &[11, 12, 13, 14]
        )),
        refused(&Refusal::Unfit(Shortfall::Underpowered(NodeId::new(11)))),
        "less than the least"
    );
    assert_eq!(
        meta.make(&requiring(2, 8, [any, faults], &[1, 2, 3])),
        meta.applied(2)
    );
    assert_eq!(
        meta.make(&charter(
            7,
            &[11, 12, 13, 14],
            &[1, 2, 3],
            &[11, 12, 13, 14]
        )),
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
        meta.make(&charter(
            7,
            &[11, 41, 42, 43],
            &[1, 2, 3],
            &[11, 41, 42, 43]
        )),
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
        meta.make(&charter(
            7,
            &[11, 12, 13, 14],
            &[1, 2, 3],
            &[11, 12, 13, 14]
        )),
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
        (5, 6, "the one the seat draws, not the least"),
        (11, 6, "a member is no standby"),
    ] {
        version += 1;
        assert_eq!(
            meta.make(&listening_at(node, 1, &operator(node))),
            meta.applied(version)
        );
        assert_eq!(replacement(&meta, 12), Ok(Some(replaced)), "{why}");
    }
    assert_eq!(replacement(&meta, 5), Ok(None), "not a member");
    // Another member's seat draws another node.
    let drawn: Vec<_> = (11..=14)
        .map(|leaving| replacement(&meta, leaving))
        .collect();
    assert_eq!(drawn, [5, 6, 6, 5].map(|node| Ok(Some(node))));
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
    assert_eq!(replacement(&meta, 12), Ok(None), "it pledged no key");
    let pledge = pledging(41, &key(94), &key(41), self::meta().domain());
    let _settled = meta.make(&pledge);
    assert_eq!(replacement(&meta, 12), Ok(Some(41)), "one apart");
    let successor = Registry::replacement(
        meta.ledger.kv(),
        &committee(&[11, 12, 13, 14]),
        NodeId::new(12),
    );
    assert_eq!(
        successor.unwrap().unwrap().committee().key(NodeId::new(41)),
        Some(&key(94).verifying_key()),
        "under the key it pledged"
    );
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
        meta.make(&charter(
            7,
            &[11, 12, 13, 14],
            &[1, 2, 3],
            &[11, 12, 13, 14]
        )),
        meta.applied(1)
    );
    assert_eq!(
        meta.make(&listening_at(6, 1, &operator(6))),
        meta.applied(2)
    );
    let kv = meta.ledger.kv();
    let standby = proved(&meta, &Standby::spans());
    let kept_here = Standby::kept(kv).unwrap();
    assert!(kept_here.records(ShardId::new(7)).unwrap(), "chartered");
    assert!(
        !kept_here.records(ShardId::new(8)).unwrap(),
        "never chartered"
    );
    let (kept, stopped) = (Track::new(8, 0).unwrap(), Track::new(8, 0b111).unwrap());
    let tracks = |of_12| {
        [(11, kept), (12, of_12), (13, kept), (14, kept)]
            .into_iter()
            .map(|(node, track)| (NodeId::new(node), track))
            .collect::<BTreeMap<_, _>>()
    };
    let all: BTreeSet<NodeId> = (1..=14).map(NodeId::new).collect();
    let shard = ShardId::new(7);
    let handed = standby
        .change(shard, Epoch::FIRST, &tracks(stopped), &all)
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
        standby.change(shard, Epoch::FIRST, &tracks(kept), &all),
        Ok(None),
        "none stopped"
    );
    assert_eq!(
        kept_here.change(shard, Epoch::FIRST, &tracks(stopped), &all),
        Ok(Some(handed)),
        "alike, read from the registry's own replica"
    );
    let first = [1, 2, 3, 4]
        .map(|node| (NodeId::new(node), Track::new(8, 0).unwrap()))
        .into_iter()
        .collect();
    assert_eq!(
        standby.change(ShardId::META, Epoch::FIRST, &first, &all),
        Ok(None),
        "the meta shard's first committee is recorded with the first record"
    );
    assert_eq!(
        standby.change(ShardId::new(8), Epoch::FIRST, &tracks(stopped), &all),
        Err(Refusal::Unknown(ShardId::new(8))),
        "no such shard"
    );
    assert_eq!(
        standby.change(shard, Epoch::new(1), &tracks(stopped), &all),
        Err(Refusal::Behind(shard, Epoch::FIRST)),
        "the registry has not recorded the shard's last change"
    );
}

#[test]
fn a_committee_no_node_stands_by_for_goes_on_itself_to_lead_without_who_stopped() {
    let meta = Meta::new();
    let standby = Standby::kept(meta.ledger.kv()).unwrap();
    let (kept, stopped) = (Track::new(8, 0).unwrap(), Track::new(8, 0b111).unwrap());
    let all: BTreeSet<NodeId> = (1..=4).map(NodeId::new).collect();
    let halted: BTreeMap<NodeId, Track> = [(1, kept), (2, stopped), (3, kept), (4, kept)]
        .into_iter()
        .map(|(node, track)| (NodeId::new(node), track))
        .collect();
    let founders = change(0, &[1, 2, 3, 4]);
    let again = standby
        .change(ShardId::META, Epoch::FIRST, &halted, &all)
        .unwrap()
        .unwrap();
    assert_eq!(again.epoch(), Epoch::new(1), "the epoch after");
    assert_eq!(
        (again.committee(), again.peers()),
        (founders.committee(), founders.peers()),
        "no node stands by: the same committee, to lead without it"
    );
    let others: BTreeSet<NodeId> = [1, 3, 4].map(NodeId::new).into_iter().collect();
    assert_eq!(
        standby.change(ShardId::META, Epoch::FIRST, &halted, &others),
        Ok(None),
        "it leads no round already"
    );
}

#[test]
fn an_operator_says_where_its_node_listens() {
    let mut meta = Meta::new();
    let (alice, stranger) = (operator(5), Operator::new(201));
    assert_eq!(
        meta.make(&listening_at(41, 1, &alice)),
        refused(&Refusal::Unrecorded(NodeId::new(41))),
        "no such node"
    );
    assert_eq!(
        meta.make(&listening_at(5, 1, &stranger)),
        refused(&Refusal::Unvouched(alice.principal())),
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
fn a_member_of_a_charter_says_itself_which_key_it_votes_with() {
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
    let signed_with = |key: SigningKey| {
        let own = key.sign(&charter.statement(charter.vouchers().domain()));
        Mutation::Charter(CharterCertificate::new(
            charter.clone(),
            signed(&[1, 2, 3], &charter.statement(self::meta().domain())),
            Signatures::new([(NodeId::new(11), own)]),
        ))
    };
    assert_eq!(
        meta.make(&signed_with(key(41))),
        refused(&Refusal::Unseated(NodeId::new(11))),
        "on the word of that key alone"
    );
    assert_eq!(
        meta.make(&signed_with(key(11))),
        meta.applied(1),
        "on node 11's"
    );
}

/// What a node reads of the registry's keys in `spans`, each proved.
fn proved(meta: &Meta, spans: &[Span]) -> Standby {
    let held = meta.ledger.kv().iter().map(Result::unwrap);
    let read = held.filter(|(key, _)| spans.iter().any(|span| span.contains(key)));
    Standby::new(
        read.map(|(key, value)| (key.to_vec(), value.to_vec()))
            .collect(),
    )
}

/// Whom the registry seats next under which key, if node `node` pledged
/// one.
fn pledged(meta: &Meta, node: u64) -> Option<VerifyingKey> {
    let pledge = Registry::pledged(meta.ledger.kv(), NodeId::new(node)).unwrap();
    pledge.map(|pledge| {
        assert_eq!(pledge.node(), NodeId::new(node));
        pledge.key().clone()
    })
}

#[test]
fn a_node_pledges_each_key_once_and_a_seat_redeems_it() {
    let mut meta = Meta::new();
    let domain = self::meta().domain();
    let public = |node: u64| Some(key(node).verifying_key());
    assert_eq!(pledged(&meta, 21), public(21));
    for (mutation, refusal) in [
        (
            pledging(21, &key(21), &key(21), domain),
            Refusal::Pledged(NodeId::new(21)),
        ),
        (
            pledging(21, &key(91), &key(91), domain),
            Refusal::Unsigned(NodeId::new(21)),
        ),
        (
            pledging(21, &key(91), &key(21), domain_of(7, &[21])),
            Refusal::Unsigned(NodeId::new(21)),
        ),
        (
            pledging(41, &key(41), &key(41), domain),
            Refusal::Unrecorded(NodeId::new(41)),
        ),
    ] {
        assert_eq!(meta.make(&mutation), refused(&refusal), "{refusal}");
    }
    let awaits = |meta: &Meta, node: u64, by: u64, enrolment: u64| {
        let pledge = Pledge::new(NodeId::new(node), key(by).verifying_key());
        let standby = proved(meta, &Standby::pledging(&pledge));
        let enrolment = key(enrolment).verifying_key();
        standby.awaits(&pledge, &enrolment).unwrap()
    };
    assert!(!awaits(&meta, 21, 21, 21), "pledged already");
    assert!(awaits(&meta, 21, 91, 21), "another key");
    assert!(!awaits(&meta, 21, 91, 91), "enrolled under another");
    assert!(!awaits(&meta, 41, 41, 41), "not recorded");
    // Node 22 pledges another before the registry learns that a committee
    // took the first.
    assert_eq!(
        meta.make(&pledging(22, &key(92), &key(22), domain)),
        meta.applied(1)
    );
    assert_eq!(pledged(&meta, 22), public(92));
    let first = [11, 12, 13, 14];
    assert_eq!(
        meta.make(&charter(7, &first, &[1, 2, 3], &first)),
        meta.applied(2)
    );
    assert_eq!(pledged(&meta, 11), public(11), "a charter redeems none");
    let next = handover(7, domain_of(7, &first), 1, &[12, 21, 22, 23], &[11, 12, 13]);
    assert_eq!(meta.make(&next), meta.applied(3));
    assert_eq!(pledged(&meta, 21), None, "redeemed");
    assert_eq!(pledged(&meta, 22), public(92), "the one after");
    assert_eq!(pledged(&meta, 12), public(12), "seated before");
    assert_eq!(
        meta.make(&pledging(21, &key(21), &key(21), domain)),
        refused(&Refusal::Pledged(NodeId::new(21))),
        "gone for good"
    );
    assert_eq!(
        meta.make(&pledging(21, &key(93), &key(21), domain)),
        meta.applied(4)
    );
    assert_eq!(pledged(&meta, 21), public(93));
}

#[test]
fn a_change_seats_a_newcomer_under_a_key_it_pledged() {
    let mut meta = Meta::new();
    let first = [11, 12, 13, 14];
    let _chartered = meta.make(&charter(7, &first, &[1, 2, 3], &first));
    let handing = |fourth: u64, by: &SigningKey| {
        let members = [(11, key(91)), (12, key(92)), (13, key(93))];
        let members = members.into_iter().chain([(fourth, by.clone())]);
        let keys: BTreeMap<_, _> = members
            .map(|(node, key)| (NodeId::new(node), key.verifying_key()))
            .collect();
        let peers = change(0, &[11, 12, 13, fourth]).peers().clone();
        let next = Change::new(Epoch::new(1), Committee::new(keys).unwrap(), peers).unwrap();
        Mutation::Change {
            shard: ShardId::new(7),
            succession: closed(next, domain_of(7, &first), &[11, 12, 13]),
        }
    };
    assert_eq!(
        meta.make(&handing(21, &key(94))),
        refused(&Refusal::Unseated(NodeId::new(21))),
        "a key it never pledged"
    );
    assert_eq!(
        meta.make(&handing(21, &key(21))),
        meta.applied(2),
        "the others under keys their shard knows"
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
    let (alice, bob) = (
        Operator::new(201).verifying_key(),
        Operator::new(202).verifying_key(),
    );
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
            alice.principal(),
            declared(8),
        )
    };
    let recording = node(41).statement(domain);
    assert_ne!(recording, node(42).statement(domain), "another node");
    let elsewhere_declared = Node::new(
        NodeId::new(41),
        key(41).verifying_key(),
        alice.principal(),
        declared(16),
    );
    assert_ne!(
        recording,
        elsewhere_declared.statement(domain),
        "another declaration"
    );
    assert_ne!(recording, node(41).statement(elsewhere), "another domain");
    assert_ne!(recording, admission, "an admission");
    let pledge = |id: u64, with: u64| Pledge::new(NodeId::new(id), key(with).verifying_key());
    let pledged = pledge(41, 91).statement(domain);
    assert_ne!(pledged, pledge(42, 91).statement(domain), "another node");
    assert_ne!(pledged, pledge(41, 92).statement(domain), "another key");
    assert_ne!(
        pledged,
        pledge(41, 91).statement(elsewhere),
        "another domain"
    );
    let claim = |id: u32, name: &str| Claim::new(named(id, name), alice.principal());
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
    let region = |operator: &oleaph_crypto::DualKey, serial: u64, members: &[u64]| {
        Region::new(
            operator.principal(),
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
fn an_admitted_operator_says_where_its_region_meta_listens() {
    let mut meta = Meta::new();
    let (alice, stranger) = (operator(5), Operator::new(201));
    let alice_is = alice.principal();
    assert_eq!(
        meta.make(&locating(&stranger, 1, &[41], &stranger)),
        refused(&Refusal::Stranger(stranger.principal())),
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
    let alice = operator(5).principal();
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

/// The meta shard, with s7 chartered by nodes 11 to 14 to keep the
/// namespace `ledger`, take namespace 5's word, and let its operator
/// import from it into the keys from `q` on, and s9 chartered to keep
/// none; and s7's domain.
fn ledger_to_split() -> (Meta, Domain) {
    let mut meta = Meta::new();
    let members = [11, 12, 13, 14];
    let ledger = Charter::new(ShardId::new(7), change(0, &members))
        .unwrap()
        .keeping(named(3, "ledger"));
    let by_meta = signed(&[1, 2, 3], &ledger.statement(self::meta().domain()));
    let own = signed(&members, &ledger.statement(ledger.vouchers().domain()));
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
        (
            charter(9, &[21, 22, 23, 24], &[1, 2, 3], &[21, 22, 23, 24]),
            4,
        ),
        (feeding(7, domain, (&alice, 5), "q", &[11, 12, 13]), 5),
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
                let heirs = heirs(&committee(signers_of(7)));
                let zero = oleaph_shard::Epoch::ZERO;
                let consented = Division::new(shard, zero, "n", heirs.clone());
                Mutation::Split(DivisionCertificate::new(
                    Division::new(shard, zero, "m", heirs),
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
            {
                let zero = oleaph_shard::Epoch::ZERO;
                let division = Division::new(shard, zero, "m", committee(signers_of(7)));
                let by = signed(&[11, 12, 13], &division.statement(domain));
                Mutation::Split(DivisionCertificate::new(division, by))
            },
            Refusal::Unendorsed {
                side: Side::Committee,
                rejection: Rejection::Carried { have: 4, most: 1 },
            },
            "under the keys they vote with in this one",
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
        &{
            let heirs = heirs(&committee(&members));
            Vouchers::new(heirs.clone(), Domain::of(right, &heirs))
        },
        "the same members under keys of their own there, in its domain"
    );
    assert_eq!(
        Registry::leaves(kv, right).unwrap(),
        BTreeSet::from([NamespaceId::new(5)]),
        "taking the word the shard takes"
    );
    assert_eq!(
        Registry::feeds(kv, right).unwrap(),
        Feeds::none().with(fed(&operator(5), 5, "q")),
        "and the imports"
    );
    assert_eq!(
        meta.make(&split),
        refused(&Refusal::Astray(shard)),
        "once: the span moved on"
    );
}

/// Proofs of what the registry in `meta` lists for shard `here`, which
/// nodes 1 and 2 attest in the meta shard's domain.
fn listed(meta: &Meta, here: u64) -> Listed {
    fixture::listed(
        &meta.ledger,
        ShardId::new(here),
        &[1, 2],
        self::meta().domain(),
    )
}

#[test]
fn a_shard_s_committee_alone_withdraws_a_feed() {
    let (mut meta, domain) = ledger_to_split();
    let (shard, alice) = (ShardId::new(7), operator(5));
    let withdrawal = |by_committee: &[u64]| {
        let feed = Feed::withdrawn(alice.principal(), NamespaceId::new(5));
        let feeding = Feeding::new(shard, feed);
        let signatures = signed(by_committee, &feeding.statement(domain));
        Mutation::Feed(FeedingCertificate::new(feeding, signatures, None))
    };
    assert_eq!(
        meta.make(&withdrawal(&[11, 12])),
        refused(&Refusal::Unendorsed {
            side: Side::Committee,
            rejection: Rejection::Short { have: 2, need: 3 },
        }),
        "short of a quorum"
    );
    assert_eq!(
        Registry::feeds(meta.ledger.kv(), shard).unwrap(),
        Feeds::none().with(fed(&alice, 5, "q")),
        "still fed"
    );
    let version = meta.version();
    assert_eq!(
        meta.make(&withdrawal(&[11, 12, 13])),
        meta.applied(version + 1),
        "withdrawn, without the operator"
    );
    assert_eq!(
        Registry::feeds(meta.ledger.kv(), shard).unwrap(),
        Feeds::none(),
        "fed no more"
    );
}

#[test]
fn a_shard_that_follows_the_registry_believes_and_takes_the_word_of_whom_it_lists() {
    let mut meta = Meta::new();
    let members = [11, 12, 13, 14];
    assert_eq!(
        meta.make(&charter(7, &members, &[1, 2, 3], &members)),
        meta.applied(1)
    );
    let (domain, alice) = (domain_of(7, &members), operator(5));
    assert_eq!(meta.make(&claiming(3, &alice, &alice)), meta.applied(2));
    assert_eq!(
        meta.make(&leaving(7, domain, 3, &[11, 12, 13], &alice)),
        meta.applied(3)
    );
    assert_eq!(
        meta.make(&feeding(7, domain, (&alice, 3), "a", &[11, 12, 13])),
        meta.applied(4)
    );
    let shard = Shard::whole(NamespaceId::new(1), ShardId::new(7));
    let terms = Terms::first()
        .with(Setting::Peer(ShardId::META, self::meta()))
        .with(Setting::Follow(ShardId::META));
    let mut follower = Ledger::new(ShardState::new(shard, KvState::default()))
        .on(terms)
        .listed(Arc::new(Listings::new()));
    let version = Registry::version(meta.ledger.kv()).unwrap();
    let listing = listed(&meta, 7).order().unwrap().encode();
    assert_eq!(
        follower
            .advance(Time::ZERO, [listing.as_slice()], &self::meta())
            .unwrap(),
        vec![Settled::Listed(version, Vec::new())]
    );
    let feed = fed(&alice, 3, "a");
    assert_eq!(
        follower.terms().to_string(),
        format!("0: on word, peer s0, peer s7, mix ns3, follow s0 at {version}, feed {feed}"),
        "the meta shard, the shard itself, the namespace it takes the word of, and who feeds it"
    );
    let other = listed(&meta, 8).order().unwrap().encode();
    assert!(
        matches!(
            follower
                .advance(Time::ZERO, [other.as_slice()], &self::meta())
                .unwrap()
                .as_slice(),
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
    let _put = kv
        .apply(
            Version::new(1),
            Command::Kv(WriteBatch::new().put("z", "2")),
        )
        .unwrap();
    let terms = Terms::first()
        .with(Setting::Peer(ShardId::META, self::meta()))
        .with(Setting::Follow(ShardId::META));
    let mut follower = Ledger::new(ShardState::new(Shard::whole(namespace, shard), kv))
        .on(terms)
        .listed(Arc::new(Listings::new()));
    let listing = listed(&meta, 7).order().unwrap().encode();
    let recorded = Registry::version(meta.ledger.kv()).unwrap();
    let settled = follower
        .advance(Time::ZERO, [listing.as_slice()], &self::meta())
        .unwrap();
    let [Settled::Listed(taken, parted)] = settled.as_slice() else {
        panic!("not listed: {settled:?}");
    };
    let [right] = parted.as_slice() else {
        panic!("one new shard: {parted:?}");
    };
    assert_eq!(*taken, recorded);
    let span = |id| Registry::span(meta.ledger.kv(), id).unwrap();
    assert_eq!(Some(follower.shard()), span(shard).as_ref(), "as recorded");
    assert_eq!(follower.kv().get(b"z").unwrap(), None, "handed on");
    let vouchers = meta.standing(10).unwrap().vouchers().clone();
    assert_eq!(
        right.vouchers(),
        Some(&vouchers),
        "as the registry lists it"
    );
    let right = Ledger::born(right.clone()).unwrap();
    assert_eq!(Some(right.shard()), span(ShardId::new(10)).as_ref());
    assert_eq!(
        right.kv().get(b"z").unwrap().as_deref(),
        Some(b"2".as_slice()),
        "with its keys"
    );
}

#[test]
fn a_committee_anchors_the_ledgers_its_members_applied_each_past_the_last() {
    let (mut meta, domain) = ledger_to_split();
    let shard = ShardId::new(7);
    let anchored = |of: &Meta| Registry::anchor(of.ledger.kv(), shard).unwrap();
    assert_eq!(anchored(&meta), None, "none yet");
    for (mutation, refusal, why) in [
        (
            anchoring(8, 2000, domain, &[11, 12, 13]),
            Refusal::Unknown(ShardId::new(8)),
            "no such shard",
        ),
        (
            anchoring(7, 2000, domain, &[11]),
            Refusal::Unendorsed {
                side: Side::Committee,
                rejection: Rejection::Short { have: 1, need: 2 },
            },
            "the word of one, who may be the faulty one",
        ),
        (
            anchoring(7, 2000, self::meta().domain(), &[11, 12, 13]),
            Refusal::Unendorsed {
                side: Side::Committee,
                rejection: Rejection::Forged(NodeId::new(11)),
            },
            "certified for another shard",
        ),
    ] {
        assert_eq!(meta.make(&mutation), refused(&refusal), "{why}");
    }
    assert_eq!(anchored(&meta), None, "nothing anchored");

    let first = anchoring(7, 2000, domain, &[11, 12, 13]);
    assert_eq!(meta.make(&first), meta.applied(6), "anchored");
    let held = anchored(&meta).unwrap();
    assert_eq!(held.epoch(), Epoch::FIRST);
    assert_eq!(held.applied(), ledger_at(2000));
    assert_eq!(
        Registry::anchor(meta.ledger.kv(), ShardId::new(9)),
        Ok(None)
    );
    // An anchor never goes back, nor stays.
    for height in [2000, 1000] {
        let stale = Refusal::Anchored {
            shard,
            height: Height::new(2000),
        };
        let again = anchoring(7, height, domain, &[12, 13, 14]);
        assert_eq!(meta.make(&again), refused(&stale), "at {height}");
    }
    assert_eq!(anchored(&meta), Some(held), "as it was");
    // More than `f` of the committee are enough: one of them is correct.
    let second = anchoring(7, 4000, domain, &[13, 14]);
    assert_eq!(meta.make(&second), meta.applied(7), "the next");
    assert_eq!(anchored(&meta).unwrap().applied(), ledger_at(4000));

    // The committee of today certifies: once the shard is handed on, the
    // one before does no more.
    let next = handover(7, domain, 1, &[21, 22, 23, 24], &[11, 12, 13]);
    assert_eq!(meta.make(&next), meta.applied(8), "handed on");
    let today = meta.standing(7).unwrap().vouchers().domain();
    let late = anchoring(7, 6000, domain, &[11, 12, 13]);
    let stranger = Refusal::Unendorsed {
        side: Side::Committee,
        rejection: Rejection::Stranger(NodeId::new(11)),
    };
    assert_eq!(meta.make(&late), refused(&stranger), "the committee before");
    let third = anchoring(7, 6000, today, &[21, 22, 23]);
    assert_eq!(meta.make(&third), meta.applied(9), "the committee of today");
    let last = anchored(&meta).unwrap();
    assert_eq!(last.epoch(), Epoch::new(1));
    assert_eq!(last.applied(), ledger_at(6000));
}
