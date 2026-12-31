//! What a split of the shard asks of its members, and what it leaves them.

use super::*;
use crate::order::Founding;

/// Has the replica `node` of `cluster` endorse `reshaping` through the
/// shard's blocks.
fn divide(cluster: &Cluster, node: u64, reshaping: &Reshaping) {
    let mut divided: Waited<'_> = Box::pin(async {
        let divided = cluster.replica(node).reshape(reshaping.clone()).await;
        divided.map(|()| Settled::Endorsed)
    });
    assert!(poll(&mut divided).is_none());
    let became = cluster.settle(&mut divided, &[1, 2, 3]);
    assert_eq!(became, Settled::Endorsed);
}

#[test]
fn a_split_a_quorum_endorsed_is_the_one_every_member_holds_also_one_that_took_the_state() {
    let cluster = Cluster::shaped(SHEDDING);
    cluster.cut(&[4]);
    let split = Reshaping::Split(division(&cluster, b"m"));
    assert_eq!(cluster.replica(1).reshaped(), []);
    assert_eq!(
        cluster.replica(1).division(Ceiling::BFT),
        None,
        "it is small"
    );
    let tiny = Ceiling::new(NonZeroU64::MIN);
    assert_eq!(cluster.replica(1).division(tiny), None, "no keys to split");
    assert!(!cluster.replica(1).outgrows(tiny), "none");
    for (nonce, key) in [(90, "a"), (91, "z")] {
        let mut waited = cluster.put(1, put(nonce, key, b"1"));
        let became = cluster.settle(&mut waited, &[1, 2, 3]);
        assert!(matches!(became, Settled::Applied(_)), "{key}");
    }
    let halved = division(&cluster, b"z");
    assert_eq!(cluster.replica(3).division(tiny), Some(halved), "its own");
    assert_eq!(cluster.replica(3).division(Ceiling::BFT), None, "small yet");
    assert!(cluster.replica(3).outgrows(tiny));
    assert!(!cluster.replica(3).outgrows(Ceiling::BFT));
    // It hands the new shard on to members it holds the keys of there.
    let known = Division::new(shard().id(), shard().epoch(), b"m", committee());
    let known = cluster.replica(1).reshape(Reshaping::Split(known));
    let refused = cluster.finish(known).unwrap_err().to_string();
    assert!(refused.contains("keep an old key"), "{refused}");
    // Nor on to one under a key it did not post for that.
    let theirs = division(&cluster, b"m").heirs().clone();
    let named = theirs.members().map(|node| {
        let posted = theirs.key(node).unwrap().clone();
        let other = (node == NodeId::new(2)).then(|| caller().verifying_key());
        (node, other.unwrap_or(posted))
    });
    let heirs = Committee::new(named.collect()).unwrap();
    let other = Division::new(shard().id(), shard().epoch(), b"m", heirs);
    let holding = &cluster.replica(1).holding;
    let endorsed = |of| holding.consent(|consent| consent.reshape(&of));
    let unposted = Err(Rejection::Unposted(NodeId::new(2)));
    assert_eq!(endorsed(Reshaping::Split(other)), unposted);
    for node in [1, 2] {
        divide(&cluster, node, &split);
    }
    let gathered = cluster.replica(3).division(tiny);
    assert_eq!(
        gathered.map(Reshaping::Split),
        Some(split.clone()),
        "the one others endorse"
    );
    assert!(cluster.replica(1).reshapes(&split));
    assert!(!cluster.replica(3).reshapes(&split));
    assert_eq!(cluster.replica(3).reshaped(), [], "two are no quorum");
    divide(&cluster, 3, &split);
    let divided = cluster.replica(1).reshaped();
    let [consented] = divided.as_slice() else {
        panic!("{divided:?}");
    };
    let opened = consented.clone().open(shard().id(), &vouchers());
    assert_eq!(opened.map(|(what, _)| what), Some(split));
    for node in 1..=3 {
        assert_eq!(cluster.replica(node).reshaped(), divided, "{node}");
    }
    // The fourth lacks the blocks that held the endorsements, which
    // the others let go: they come with the state it takes.
    without_the_fourth(&cluster, 1, 9);
    assert_eq!(cluster.replica(4).reshaped(), []);
    cluster.cut(&[]);
    for _ in 0..6 {
        cluster.beat();
    }
    assert_eq!(cluster.replica(4).height(), cluster.replica(1).height());
    assert_eq!(cluster.replica(4).reshaped(), divided);
    cluster.resume(4, put(100, "y", b"1"));
}

#[test]
fn a_member_that_starts_again_holds_the_consent_it_ran_before() {
    let cluster = Cluster::shaped(SHEDDING);
    let split = Reshaping::Split(division(&cluster, b"m"));
    for node in 1..=3 {
        divide(&cluster, node, &split);
    }
    let before = cluster.replica(1).reshaped();
    let height = cluster.replica(1).height();
    let cluster = cluster.again(SHEDDING);
    for node in 1..=3 {
        assert_eq!(cluster.replica(node).height(), height, "{node}");
        let kept = cluster.replica(node).reshaped();
        assert_eq!(kept, before, "{node}");
    }
    assert!(cluster.replica(2).reshapes(&split));
    cluster.run(1, put(1, "x", b"1"));
}

#[test]
fn a_member_that_went_on_without_the_blocks_holds_what_the_next_committee_consented_to() {
    for when in When::EACH {
        let cluster = Cluster::when(SHEDDING, when);
        cluster.cut(&[4]);
        without_the_fourth(&cluster, 1, 4);
        let change = Order::Change(change_to(1, &[1, 2, 3, 4])).encode();
        let mut changed = cluster.give(1, change);
        let became = cluster.settle(&mut changed, &[1, 2, 3]);
        assert_eq!(became, Settled::Change(Epoch::new(1)));
        let split = Reshaping::Split(division(&cluster, b"m"));
        for node in 1..=3 {
            divide(&cluster, node, &split);
        }
        let divided = cluster.replica(1).reshaped();
        without_the_fourth(&cluster, 5, 9);
        cluster.cut(&[]);
        for _ in 0..8 {
            cluster.beat();
        }
        assert_eq!(cluster.replica(4).epoch(), Epoch::new(1));
        assert_eq!(cluster.replica(4).height(), cluster.replica(1).height());
        assert_eq!(cluster.replica(4).reshaped(), divided);
    }
}

/// A registry that lists, at a version as many as its keys are, a split
/// of the span in epoch 0 at `m` to shard 8, and the committee of shard 8.
#[derive(Debug)]
struct Splitting;

impl Directory for Splitting {
    fn spans(&self, _here: ShardId) -> Vec<Span> {
        vec![Span::FULL]
    }

    fn list(
        &self,
        _here: ShardId,
        entries: &[(Vec<u8>, Vec<u8>)],
    ) -> std::result::Result<Listing, Disallowed> {
        let version = u64::try_from(entries.len()).map_err(Disallowed::new)?;
        let split = Split::new("m", ShardId::new(8), oleaph_shard::Epoch::ZERO);
        let peers = Peers::none().with(ShardId::new(8), vouchers());
        Ok(Listing::new(version, peers, Granted::default()).splitting(split, Granted::default()))
    }
}

/// Has the replica `node` of `cluster` post the key it votes with in the shard
/// asked for first.
fn posts(cluster: &Cluster, node: u64) {
    let mut posted: Waited<'_> = Box::pin(async {
        let posted = cluster.replica(node).renew(Tenure::Founder(1)).await;
        posted.map(|()| Settled::Endorsed)
    });
    let became = cluster.settle(&mut posted, &[1, 2, 3]);
    assert_eq!(became, Settled::Endorsed, "{node}");
}

#[test]
fn a_quorum_founds_a_shard_beside_theirs_with_the_keys_they_posted_for_it() {
    let cluster = Cluster::new();
    let (beside, new) = (shard().id(), ShardId::new(9));
    let founding = |node, round| cluster.replica(node).founding(new, round);
    assert_eq!(founding(1, 1), None, "no keys posted");
    // None but its own node has a member post a key for it.
    posts(&cluster, 1);
    for _ in 0..8 {
        cluster.carry();
        cluster.expire(&[1, 2, 3]);
    }
    assert_eq!(founding(1, 1), None, "too few of them");
    posts(&cluster, 2);
    posts(&cluster, 3);
    let ours = founding(1, 1).unwrap();
    assert_eq!(
        (ours.shard(), ours.beside(), ours.round()),
        (new, beside, 1)
    );
    assert_eq!(founding(1, 2), None, "another ask");
    // It endorses none that hands the shard to a key a member did not post.
    let astray = Founding::new((new, beside), 2, ours.heirs().clone());
    let refused = cluster.replica(1).reshape(Reshaping::Found(astray));
    let refused = cluster.finish(refused).unwrap_err().to_string();
    assert!(refused.contains("posted"), "{refused}");

    let found = Reshaping::Found(ours.clone());
    for node in [1, 2] {
        divide(&cluster, node, &found);
        assert_eq!(cluster.replica(3).reshaped(), [], "no quorum yet");
    }
    assert_eq!(founding(3, 1), Some(ours), "the one others endorse");
    divide(&cluster, 3, &found);
    let consented = cluster.replica(1).reshaped();
    let opened = consented
        .into_iter()
        .map(|each| each.open(beside, &vouchers()));
    let opened: Vec<_> = opened.map(|each| each.unwrap().0).collect();
    assert_eq!(opened, [found]);
    assert_eq!(cluster.replica(1).shard(), shard(), "its span stays");
}

/// The state of a shard of `id` that holds `key`.
fn holding(id: ShardId, key: &str) -> ShardState {
    let mut kv = KvState::default();
    let write = Write::Kv(WriteBatch::new().put(key, "2"));
    let _applied = kv.apply(Version::new(1), write).unwrap();
    ShardState::new(Shard::whole(SpaceId::DEFAULT, id), kv)
}

/// Shard 7, which believes the committee of the fixture's shard and
/// follows it as its registry, which [`Splitting`] reads.
const FOLLOWING: Shape = (
    |_| {
        let at = shard().id();
        let terms = Terms::first()
            .with(Setting::Peer(at, SpaceId::DEFAULT, vouchers()))
            .with(Setting::Follow(at));
        let ledger = Ledger::new(holding(ShardId::new(7), "z"));
        ledger.on(terms).listed(Arc::new(Splitting))
    },
    |config| config,
);

/// Proofs of all the keys of a registry, the fixture's shard, that
/// holds one key, as its committee's DAG certifies it.
fn listed() -> Listed {
    let registry = Cluster::new();
    registry.run(1, put(1, "x", b"1"));
    for _ in 0..4 {
        registry.beat();
    }
    registry.replica(1).listed(&[Span::FULL.into()]).unwrap()
}

#[test]
fn every_member_tells_its_node_of_the_shard_a_split_made() {
    let follower = Cluster::shaped(FOLLOWING);
    let listed = listed();
    assert_eq!(follower.replica(3).listing(&listed), Ok(1));
    assert!(follower.net.parted.lock().is_empty());
    assert_eq!(
        follower.finish(follower.replica(1).list(&listed)).unwrap(),
        1
    );
    follower.carry();
    let recorded = follower.replica(2).issue_of(&listed).unwrap();
    assert_eq!(
        recorded,
        [ShardId::new(8)],
        "the split the registry records"
    );
    let told = |cluster: &Cluster| {
        let parted = cluster.net.parted.lock().clone();
        let told = parted
            .into_iter()
            .map(|(node, parted)| (node.get(), parted));
        told.collect::<Vec<_>>()
    };
    let parted = told(&follower);
    let nodes: Vec<u64> = parted.iter().map(|(node, _)| *node).collect();
    let mut sorted = nodes.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, [1, 2, 3, 4], "each once: {nodes:?}");
    for (node, made) in &parted {
        assert_eq!(made.shard(), ShardId::new(8), "{node}");
        assert_eq!(made.vouchers(), Some(&vouchers()), "as listed");
        let mut born = Ledger::born(made.clone()).unwrap();
        let kept = born.kv().get(b"z").unwrap();
        assert_eq!(kept.as_deref(), Some(b"2".as_slice()), "its keys");
        let _none = born.apply(&crate::fixture::tick(1, Vec::new()), &vouchers());
        assert!(born.falls(), "a checkpoint at its first height");
    }
    assert_eq!(
        follower.replica(4).terms().following(),
        Some((shard().id(), 1))
    );
    // A node that stopped before it started the new shard's replica
    // learns of it again as the heights it kept run anew.
    let follower = follower.again(FOLLOWING);
    assert_eq!(told(&follower).len(), 4);
    assert_eq!(follower.replica(1).listing(&listed).ok(), None, "taken");
}

/// As [`FOLLOWING`], which keeps a state now and then.
const FOLLOWING_KEPT: Shape = (
    |ledger| FOLLOWING.0(ledger).every(Interval::new(EVERY)),
    |config| config,
);

/// How many heights pass from one state kept to the next there: more than one
/// command takes.
const EVERY: NonZeroU64 = NonZeroU64::new(16).unwrap();

/// A state of after the split replaces those before it only once the new shard
/// is on disk: a node that stops earlier makes it anew, and holds its keys.
#[test]
fn a_node_that_stops_before_it_has_the_new_shard_on_disk_is_handed_it_again() {
    let listed = listed();
    for (keeping, again) in [(Keeping::Never, 4), (Keeping::AtOnce, 0)] {
        let net = Net {
            keeping,
            ..Net::default()
        };
        let cluster = Cluster::on(net, FOLLOWING_KEPT);
        let listing = cluster.replica(1).list(&listed);
        assert_eq!(cluster.finish(listing).unwrap(), 1);
        cluster.carry();
        assert_eq!(cluster.net.parted.lock().len(), 4, "{keeping:?}");
        let split = cluster.replica(1).height().get();
        assert!(split < EVERY.get(), "{split}");
        for nonce in 1.. {
            let heights = (1..=4).map(|node| cluster.replica(node).height().get());
            if heights.min().unwrap() >= EVERY.get() {
                break;
            }
            // Whatever becomes of it, it takes a height.
            let mut waited = cluster.put(1, put(nonce, "a", &[nonce]));
            let _became = cluster.settle(&mut waited, &[1, 2, 3, 4]);
            cluster.carry();
        }
        assert!(cluster.replica(1).height().get() < 2 * EVERY.get());
        // Nobody will have them on disk: the node stopped.
        cluster.net.parted.lock().clear();
        let cluster = cluster.again(FOLLOWING_KEPT);
        let parted = cluster.net.parted.lock().clone();
        assert_eq!(parted.len(), again, "{keeping:?}");
        for (node, made) in parted {
            let born = Ledger::born(made).unwrap();
            let held = born.kv().get(b"z").unwrap();
            assert_eq!(held.as_deref(), Some(b"2".as_slice()), "{node}");
        }
    }
}
