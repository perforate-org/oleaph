//! What a thief finds who takes the members' disks once their committee
//! went on: too few keys of the epoch that ended to end it otherwise.

use super::*;

/// The keys of the first committee that are left on `dirs`.
fn left(dirs: &[TempDir]) -> Vec<(NodeId, SigningKey)> {
    let first = committee();
    let found = (1..).zip(dirs).filter_map(|(node, dir)| {
        let member = NodeId::new(node);
        let mut ring = keyring(dir.path(), node);
        let key = ring.enter(Epoch::FIRST, first.key(member)).unwrap();
        key.map(|key| (member, key))
    });
    found.collect()
}

#[test]
fn the_disks_of_a_committee_that_went_on_do_not_hold_enough_keys_to_rewrite_how() {
    let cluster = Cluster::new();
    let next = cluster.renewed(&[1, 2, 3, 4]);
    // The fourth is away as the others go on, and keeps its key.
    cluster.cut(&[4]);
    renew::made(&cluster, &[1, 2, 3], &next);
    let began = cluster.replica(1).successions(Epoch::FIRST, 9).unwrap();
    let Cluster { dirs, replicas, .. } = cluster;
    drop(replicas);
    let mut stolen = left(&dirs);
    let whose: Vec<_> = stolen.iter().map(|(member, _)| member.get()).collect();
    assert_eq!(whose, [4], "of the one that was away");

    // A faulty member may have kept its own beside.
    stolen.push((NodeId::new(1), key(1)));
    let forged = |signers: &[(NodeId, SigningKey)]| {
        let signers = signers.iter().map(|(member, key)| (*member, key));
        let thieves = change_to(1, &[5, 6, 7, 8]).change().clone();
        let domain = vouchers().domain();
        Succession::sign(thieves, began[0].state(), domain, signers)
    };
    let follow = |succession: &Succession| {
        let led = Succession::chain(&vouchers(), Epoch::FIRST, [succession]);
        led.map(|(epoch, _)| epoch)
    };
    assert_eq!(follow(&began[0]), Ok(Epoch::new(1)), "as it was");
    assert!(follow(&forged(&stolen)).is_err(), "two keys");
    // It takes a third, which the members that went on have no more.
    stolen.push((NodeId::new(2), key(2)));
    assert_eq!(follow(&forged(&stolen)), Ok(Epoch::new(1)), "a quorum's");
}
