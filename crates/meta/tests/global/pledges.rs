//! The keys nodes pledge to vote with where they are seated next.

use std::collections::BTreeMap;

use oleaph_bft::{Change, Committee, Domain, Epoch};
use oleaph_consensus::NodeId;
use oleaph_crypto::{ResistantKey, SigningKey, VerifyingKey};
use oleaph_meta::global::{Mutation, Node, Pledge, Refusal, Registry, Standby};
use oleaph_shard::ShardId;

use super::fixture::{change, committee, key, pledging};
use super::{Meta, charter, closed, declared, domain_of, handover, operator, proved, refused};

/// Whom the registry seats next under which key, if node `node` pledged
/// one.
fn pledged(meta: &Meta, node: u64) -> Option<VerifyingKey> {
    let pledge = Registry::pledged(meta.ledger.kv(), NodeId::new(node)).unwrap();
    pledge.map(|pledge| {
        assert_eq!(pledge.node(), NodeId::new(node), "its own");
        pledge.key().clone()
    })
}

#[test]
fn a_node_pledges_each_key_once_and_a_seat_redeems_it() {
    let mut meta = Meta::new();
    let domain = super::meta().domain();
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
    let awaits = |registry: &Meta, node: u64, by: u64, enrolment: u64| {
        let pledge = Pledge::new(
            NodeId::new(node),
            ResistantKey::new(key(by).verifying_key()).unwrap(),
        );
        let standby = proved(registry, &Standby::pledging(&pledge));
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
    assert_eq!(pledged(&meta, 12), None, "seated under it, as before");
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

#[test]
fn a_pledge_names_its_node_and_key() {
    let domain = super::meta().domain();
    let elsewhere = Domain::of(ShardId::new(40), &committee(&[1, 2, 3, 4]));
    let pledge = |id: u64, with: u64| {
        Pledge::new(
            NodeId::new(id),
            ResistantKey::new(key(with).verifying_key()).unwrap(),
        )
    };
    let signed = pledge(41, 91).statement(domain);
    assert_ne!(signed, pledge(42, 91).statement(domain), "another node");
    assert_ne!(signed, pledge(41, 92).statement(domain), "another key");
    assert_ne!(
        signed,
        pledge(41, 91).statement(elsewhere),
        "another domain"
    );
    let node = Node::new(
        NodeId::new(41),
        ResistantKey::new(key(91).verifying_key()).unwrap(),
        operator(5).principal(),
        declared(8),
    );
    assert_ne!(signed, node.statement(domain), "a node's record");
}
