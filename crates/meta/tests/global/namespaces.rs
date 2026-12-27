//! Namespaces in the registry: the crash fault tolerant ones operators
//! claim, the BFT ones charters keep, finding either by its name, and the
//! shards that take a namespace's word or its operator's imports.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_bft::{Feeds, Rejection};
use oleaph_codec::DecodeError;
use oleaph_consensus::NodeId;
use oleaph_meta::global::{
    Charter, CharterCertificate, Feeding, FeedingCertificate, Finding, Found, Holder, Mutation,
    Named, Refusal, Registry, Side, Step,
};
use oleaph_shard::{NamespaceId, Shard, ShardId, ShardMap};
use oleaph_storage::FieldedState;

use super::fixture::{Operator, change, signed};
use super::{
    Meta, charter, claiming, claiming_as, domain_of, fed, feeding, leaving, locating, named,
    operator, refused,
};

#[test]
fn an_admitted_operator_claims_its_namespaces() {
    let mut meta = Meta::new();
    let (alice, stranger) = (operator(5), Operator::new(201));
    let alice_is = alice.principal();
    assert_eq!(
        meta.make(&claiming(3, &stranger, &stranger)),
        refused(&Refusal::Stranger(stranger.principal())),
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
        Some(Holder::Operator(bob.principal())),
        "each its own"
    );
    assert_eq!(
        meta.make(&claiming_as(named(5, "ns3"), &bob, &bob)),
        refused(&Refusal::Named("ns3".parse().unwrap())),
        "a name once"
    );
}

/// Where the namespace named `name` lives, as a client finds it in `kv`.
fn found(kv: &FieldedState, name: &str) -> Result<Found, DecodeError> {
    let name = name.parse().map_err(|_| DecodeError::Invalid)?;
    let mut finding = Finding::new(name);
    loop {
        let held = kv.get(&finding.key()).map_err(|_| DecodeError::Truncated)?;
        match finding.clone().read(held.as_deref())? {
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
    let by_meta = signed(&[1, 2, 3], &charter.statement(super::meta().domain()));
    let own = signed(
        &[11, 12, 13, 14],
        &charter.statement(charter.vouchers().domain()),
    );
    let chartered = Mutation::Charter(CharterCertificate::new(charter, by_meta, own));
    assert_eq!(meta.make(&chartered), meta.applied(1));
    let alice = operator(5);
    assert_eq!(meta.make(&claiming(4, &alice, &alice)), meta.applied(2));
    let alice_is = alice.principal();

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
    oleaph_codec::put_bytes(&mut runs, operator(5).principal().as_bytes()).unwrap();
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
        let by_meta = signed(&[1, 2, 3], &charter.statement(super::meta().domain()));
        let own = signed(
            &[11, 12, 13, 14],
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

#[test]
fn a_shard_takes_a_namespace_s_word_with_its_committee_and_operator() {
    let mut meta = Meta::new();
    let members = [11, 12, 13, 14];
    assert_eq!(
        meta.make(&charter(7, &members, &[1, 2, 3], &members)),
        meta.applied(1)
    );
    let (domain, alice) = (domain_of(7, &members), operator(5));
    let alice_is = alice.principal();
    let (shard, namespace) = (ShardId::new(7), NamespaceId::new(3));
    assert_eq!(
        meta.make(&leaving(0, super::meta().domain(), 3, &[1, 2, 3], &alice)),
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
        meta.make(&leaving(
            7,
            super::meta().domain(),
            3,
            &[11, 12, 13],
            &alice
        )),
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

#[test]
fn a_shard_takes_imports_on_its_committee_and_the_operator_s_word() {
    let mut meta = Meta::new();
    let members = [11, 12, 13, 14];
    assert_eq!(
        meta.make(&charter(7, &members, &[1, 2, 3], &members)),
        meta.applied(1)
    );
    let ledger = Charter::new(ShardId::new(9), change(0, &[21, 22, 23, 24]))
        .unwrap()
        .keeping(named(4, "ledger"));
    let by_meta = signed(&[1, 2, 3], &ledger.statement(super::meta().domain()));
    let own = signed(
        &[21, 22, 23, 24],
        &ledger.statement(ledger.vouchers().domain()),
    );
    let kept = Mutation::Charter(CharterCertificate::new(ledger, by_meta, own));
    assert_eq!(meta.make(&kept), meta.applied(2), "a BFT namespace");
    let (domain, alice, bob) = (domain_of(7, &members), operator(5), operator(6));
    let quorum = [11, 12, 13];
    let feeding =
        |shard, signed_in, from, signers: &[u64]| feeding(shard, signed_in, from, "a", signers);
    for (mutation, refusal, why) in [
        (
            feeding(0, super::meta().domain(), (&alice, 3), &[1, 2, 3]),
            Refusal::Registry,
            "the meta shard",
        ),
        (
            feeding(8, domain, (&alice, 3), &quorum),
            Refusal::Unknown(ShardId::new(8)),
            "no such shard",
        ),
        (
            feeding(7, domain, (&alice, 3), &quorum),
            Refusal::Unclaimed(NamespaceId::new(3)),
            "no such namespace",
        ),
        (
            feeding(7, domain, (&alice, 4), &quorum),
            Refusal::Unclaimed(NamespaceId::new(4)),
            "a BFT namespace",
        ),
    ] {
        assert_eq!(meta.make(&mutation), refused(&refusal), "{why}");
    }
    assert_eq!(meta.make(&claiming(3, &alice, &alice)), meta.applied(3));
    refuses_unsound_feeds(&mut meta, domain, &alice, &bob);
    let shard = ShardId::new(7);
    assert_eq!(
        Registry::feeds(meta.ledger.kv(), shard).unwrap(),
        Feeds::none()
    );
    let first = feeding(7, domain, (&alice, 3), &quorum);
    assert_eq!(
        Mutation::decode(&first.encode().unwrap()),
        Ok(first.clone()),
        "round trip"
    );
    assert_eq!(meta.make(&first), meta.applied(4));
    assert_eq!(
        Registry::feeds(meta.ledger.kv(), shard).unwrap(),
        Feeds::none().with(fed(&alice, 3, "a")),
        "fed"
    );
    let later = self::feeding(7, domain, (&alice, 3), "m", &[12, 13, 14]);
    assert_eq!(meta.make(&later), meta.applied(5));
    assert_eq!(
        Registry::feeds(meta.ledger.kv(), shard).unwrap(),
        Feeds::none().with(fed(&alice, 3, "m")),
        "in place of the one before"
    );
    assert_eq!(
        Registry::feeds(meta.ledger.kv(), ShardId::new(9)).unwrap(),
        Feeds::none(),
        "another shard's are its own"
    );
}

/// A feed into shard 7 from `operator`'s namespace 3, which a quorum of
/// `by_committee` signs in `domain` without the operator.
fn unvouched(domain: oleaph_bft::Domain, operator: &Operator, by_committee: &[u64]) -> Mutation {
    let feeding = Feeding::new(ShardId::new(7), fed(operator, 3, "a"));
    let signatures = signed(by_committee, &feeding.statement(domain));
    Mutation::Feed(FeedingCertificate::new(feeding, signatures, None))
}

/// Has `meta` refuse feeds into shard 7, whose committee signs in
/// `domain`, from namespace 3, which `alice` runs, that lack a consent:
/// hers, which `bob` cannot give, or a quorum's in that domain.
fn refuses_unsound_feeds(
    meta: &mut Meta,
    domain: oleaph_bft::Domain,
    alice: &Operator,
    bob: &Operator,
) {
    let quorum = [11, 12, 13];
    for (mutation, refusal, why) in [
        (
            feeding(7, domain, (bob, 3), "a", &quorum),
            Refusal::Unvouched(alice.principal()),
            "signed by another operator",
        ),
        (
            unvouched(domain, alice, &quorum),
            Refusal::Unvouched(alice.principal()),
            "without the operator's word",
        ),
        (
            feeding(7, domain, (alice, 3), "a", &[11, 12]),
            Refusal::Unendorsed {
                side: Side::Committee,
                rejection: Rejection::Short { have: 2, need: 3 },
            },
            "short of a quorum",
        ),
        (
            feeding(7, super::meta().domain(), (alice, 3), "a", &quorum),
            Refusal::Unendorsed {
                side: Side::Committee,
                rejection: Rejection::Forged(NodeId::new(11)),
            },
            "signed in another domain",
        ),
    ] {
        assert_eq!(meta.make(&mutation), refused(&refusal), "{why}");
    }
}
