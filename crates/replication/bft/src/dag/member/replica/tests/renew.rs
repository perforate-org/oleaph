//! What a committee that goes on itself under other keys asks of its
//! members, one of which lost its own.

use super::*;

/// `next` with the members `named` under other keys.
fn naming(next: &Change, named: &[(u64, SigningKey)]) -> Change {
    let mut keys: BTreeMap<_, _> = next
        .committee()
        .members()
        .map(|node| (node, next.committee().key(node).unwrap().clone()))
        .collect();
    for (node, key) in named {
        let _before = keys.insert(NodeId::new(*node), key.verifying_key());
    }
    let committee = Committee::new(keys).unwrap();
    Change::new(next.epoch(), committee, next.peers().clone()).unwrap()
}

/// Has the members at `seats` second `next`, and then make it.
pub(super) fn made(cluster: &Cluster, seats: &[u64], next: &Change) {
    for node in seats {
        let mut seconded: Waited<'_> = Box::pin(async {
            let seconded = cluster.replica(*node).second(next.clone()).await;
            seconded.map(|()| Settled::Endorsed)
        });
        let became = cluster.settle(&mut seconded, &[1, 2, 3]);
        assert_eq!(became, Settled::Endorsed, "{node}");
    }
    for _ in 0..8 {
        cluster.carry();
        cluster.expire(&[1, 2, 3, 4]);
    }
}

#[test]
fn a_member_that_lost_its_key_votes_again_once_the_committee_seats_it_under_another() {
    let before = Cluster::new();
    without_the_fourth(&before, 1, 2);
    let Cluster { dirs, replicas, .. } = before;
    drop(replicas);
    // The fourth's disk loses its keys. It draws one, and says which it
    // is elsewhere: its blocks count for nothing.
    std::fs::remove_file(dirs[3].path().join("votes")).unwrap();
    let said = keyring(dirs[3].path(), 4).upcoming().unwrap();
    let stopped = Cluster {
        dirs,
        replicas: Vec::new(),
        net: Arc::default(),
    };
    let cluster = stopped.again(PLAIN);
    let refused = cluster.replica(4).endorse(&change(&[1, 2, 3, 4]));
    assert_eq!(refused, Err(Rejection::Stranger(NodeId::new(4))));
    let why = "the committee knows this node by a key it does not hold";
    assert_eq!(cluster.replica(4).mute().as_deref(), Some(why));
    assert_eq!(cluster.replica(3).mute(), None);

    let next = naming(&change(&[1, 2, 3, 4]), &[(4, said.clone())]);
    cluster.posted(Tenure::Next);
    assert_eq!(cluster.replica(1).renewed(&next), Some(next.clone()));
    // No more members than may be faulty go on so.
    let two = naming(&next, &[(3, caller())]);
    let unposted = Rejection::Unposted(NodeId::new(4));
    assert_eq!(cluster.replica(1).endorse(&two), Err(unposted));
    made(&cluster, &[1, 2, 3], &next);
    for node in 1..=4 {
        let replica = cluster.replica(node);
        assert_eq!(replica.epoch(), Epoch::new(1), "{node}");
        let seat = replica.vouchers().committee().key(NodeId::new(4)).cloned();
        assert_eq!(seat, Some(said.verifying_key()), "{node}");
        assert_eq!(replica.mute(), None, "{node}");
    }
    // The others need its votes when another is away.
    cluster.cut(&[3]);
    let mut waited = cluster.put(1, put(9, "after", b"1"));
    let became = cluster.settle(&mut waited, &[1, 2, 4]);
    assert!(matches!(became, Settled::Applied(_)), "{became:?}");
}

#[test]
fn a_replica_posts_the_key_it_votes_with_next_once() {
    let cluster = Cluster::new();
    let replica = cluster.replica(1);
    let renew = |tenure| -> Waited<'_> {
        Box::pin(async move {
            let posted = replica.renew(tenure).await;
            posted.map(|()| Settled::Endorsed)
        })
    };
    assert!(poll(&mut renew(Tenure::Next)).is_none(), "it is on its way");
    cluster.posted(Tenure::Next);
    assert!(
        poll(&mut renew(Tenure::Next)).is_some(),
        "a height holds it"
    );
    let heir = Tenure::Heir(shard().epoch());
    assert!(poll(&mut renew(heir)).is_none(), "that is another");
}

#[test]
fn a_replica_tells_how_long_its_epoch_lasts() {
    let cluster = Cluster::new();
    let age = |node| cluster.replica(node).course().age();
    let pass = |nanos| {
        let _before = cluster.net.clock.fetch_add(nanos, Ordering::Relaxed);
    };
    pass(5_000);
    assert_eq!(age(1), Duration::ZERO, "it decided nothing");
    without_the_fourth(&cluster, 1, 1);
    assert!(age(1) < Duration::from_micros(5), "from its first height");
    pass(9_000);
    without_the_fourth(&cluster, 2, 1);
    assert!(age(1) >= Duration::from_micros(9), "not its last");
    let next = cluster.renewed(&[1, 2, 3, 4]);
    made(&cluster, &[1, 2, 3], &next);
    assert_eq!(cluster.replica(1).epoch(), Epoch::new(1));
    assert!(age(1) < Duration::from_micros(9), "anew");
}
