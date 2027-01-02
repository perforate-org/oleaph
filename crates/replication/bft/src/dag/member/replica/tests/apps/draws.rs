//! What a client's calls draw at random.

use oleaph_beacon::HANDS;
use oleaph_crypto::Principal;
use oleaph_shard::Applied;
use oleaph_storage::{Abort, Install, Interpreted, Outcome};

use super::super::lost::{files, rot};
use super::super::{Cluster, EXPIRY, Shape, Write};
use crate::fixture::{caller, ingress, whom};
use crate::order::SignedIngress;
use crate::replica::fixture::{DRAWS, called, shop};
use crate::replica::{Setting, Settled, Terms};

fn signed(nonce: u8, command: Write) -> SignedIngress {
    let command = command.encode().unwrap().payload().to_vec();
    SignedIngress::sign(&caller(), &whom(), ingress(EXPIRY, nonce, command))
}

/// Of a ledger whose terms have the client install apps.
const OURS: Shape = (
    |ledger| {
        let me = Principal::of(&caller().verifying_key());
        ledger.on(Terms::first().with(Setting::Control(me)))
    },
    |config| config,
);

/// The replicas of a shard whose app draws random values.
fn drawing() -> Cluster {
    crate::replica::fixture::interpreting();
    let cluster = Cluster::shaped(OURS);
    let (app, body) = (shop(), DRAWS.to_vec());
    cluster.run(1, signed(1, Write::Install(Install::App { app, body })));
    cluster
}

/// What the call of the client's `nonce`, given to `node`, comes to.
fn call(cluster: &Cluster, node: u64, nonce: u8) -> Outcome {
    let mut waited = cluster.put(node, signed(nonce, called("any", "")));
    let settled = cluster.settle(&mut waited, &[1, 2, 3, 4]);
    let Settled::Applied(Applied::Data(outcome)) = settled else {
        panic!("{settled:?}");
    };
    outcome
}

#[test]
fn a_call_that_draws_is_made_again_once_and_then_draws_what_nobody_knew() {
    let cluster = drawing();
    let first = call(&cluster, 1, 2);
    assert_eq!(first, Outcome::Aborted(Abort::Undrawn));
    // The members deal once they know that they need to.
    cluster.beat();
    cluster.carry();
    let mut drawn = Vec::new();
    for (node, nonce) in [(2, 3), (1, 4), (4, 5)] {
        let called = call(&cluster, node, nonce);
        let Outcome::Called {
            reply: Interpreted::Replied(reply),
            ..
        } = called
        else {
            panic!("{called:?}");
        };
        assert_eq!(reply.len(), 32);
        assert!(!drawn.contains(&reply));
        drawn.push(reply);
    }
    cluster.carry();
    let kept: Vec<_> = (1..=4)
        .map(|node| cluster.read(node, "app/shop/drawn"))
        .collect();
    assert_eq!(kept, vec![drawn.last().cloned(); 4]);
}

/// What the others show is enough, and it follows them, with no vote for now.
#[test]
fn a_member_whose_disk_lost_its_shares_keeps_nobody_from_a_value() {
    let before = drawing();
    assert_eq!(call(&before, 1, 2), Outcome::Aborted(Abort::Undrawn));
    before.beat();
    before.carry();
    let fourth = before.dirs[3].path().to_path_buf();
    let hands = files(&fourth.join(HANDS), "");
    rot(hands.first().unwrap(), 200);
    let cluster = before.again(OURS);
    assert!(cluster.replica(4).lost().is_some());
    assert!(!fourth.join(HANDS).exists());
    assert_eq!(files(&fourth.join("damaged").join(HANDS), ""), {
        let moved = hands.iter().map(|hand| hand.file_name().unwrap());
        let moved = moved.map(|name| fourth.join("damaged").join(HANDS).join(name));
        moved.collect::<Vec<_>>()
    });
    let called = call(&cluster, 1, 3);
    assert!(matches!(called, Outcome::Called { .. }), "{called:?}");
    cluster.carry();
    let kept = cluster.read(4, "app/shop/drawn");
    assert!(kept.is_some());
    assert_eq!(kept, cluster.read(1, "app/shop/drawn"));
}
