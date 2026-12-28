//! What a replica takes in while its committee does not keep up.

use super::*;

/// How many bytes the tests' long commands put.
const LONG: usize = 4_000_000;

/// Hands `cluster`'s first replica long commands, until it takes no more: those
/// it took, and what whoever handed in the last was told.
fn crowd(cluster: &Cluster) -> (Vec<Waited<'_>>, Error) {
    let mut taken = Vec::new();
    for nonce in 0..=u8::MAX {
        let mut waited = cluster.offer(1, put(nonce, "a", &vec![nonce; LONG]));
        match poll(&mut waited) {
            None => taken.push(waited),
            Some(told) => return (taken, told.unwrap_err()),
        }
    }
    panic!("it takes any number in");
}

//= docs/protection.md#writes-that-wait-for-a-committee
//# **A write that finds no room is refused at once.**
//= docs/protection.md#writes-that-wait-for-a-committee
//# What the committee decides about itself has a part of its own.
//= docs/protection.md#writes-that-wait-for-a-committee
//# **Who holds much leaves as much again.** Those who write to one space
//# hold at most as much as they leave to others
#[test]
fn a_replica_takes_no_more_in_than_it_has_room_for() {
    let cluster = Cluster::new();
    let (mut taken, refused) = crowd(&cluster);
    assert!(matches!(refused, Error::Busy), "{refused}");
    assert!(refused.may_run_again());
    // Each is held twice, and all in half of 256 MiB.
    assert_eq!(taken.len(), 16);

    let mut issued: Waited<'_> = Box::pin(cluster.replica(1).issue(write("b", &vec![1; LONG])));
    assert!(matches!(poll(&mut issued), Some(Err(Error::Busy))));
    let change = Order::Change(change_to(1, &[1, 2, 3, 4])).encode();
    let mut changed = cluster.give(1, change);

    // Whoever leaves takes their command's place with them only once it ran.
    drop(taken.pop());
    let mut next = cluster.offer(1, put(17, "c", &vec![1; LONG]));
    assert!(matches!(poll(&mut next), Some(Err(Error::Busy))));

    cluster.carry();
    assert!(poll(&mut changed).is_some(), "the committee is heard");
    cluster.run(1, put(18, "c", &vec![1; LONG]));
}

//= docs/protection.md#writes-that-wait-for-a-committee
//# **A write that expired as it waited is dropped**, and takes no room in a
//# block.
#[test]
fn a_command_that_expired_as_it_waited_goes_with_no_block() {
    let cluster = Cluster::new();
    cluster.cut(&[2, 3, 4]);
    let mut waited = cluster.put(1, put(1, "a", b"1"));
    cluster.carry();
    let _before = cluster.net.clock.fetch_add(2 * EXPIRY, Ordering::Relaxed);
    cluster.cut(&[]);
    let last = SignedIngress::sign(&caller(), &whom(), ingress(3 * EXPIRY, 2, write("b", b"1")));
    let mut last = cluster.put(1, last);
    for _ in 0..4 {
        cluster.beat();
    }
    let became = cluster.settle(&mut last, &[1, 2, 3, 4]);
    assert!(matches!(became, Settled::Applied(_)), "{became:?}");
    assert!(failed(&mut waited).contains("expired"));
    assert!(cluster.replica(1).listeners.commands().is_empty());
}
