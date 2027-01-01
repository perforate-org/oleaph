//! What each member tells whoever keeps answers up to date.

use oleaph_consensus::Watched as _;
use oleaph_feed::{Followable, Followed, Following, Looked};
use oleaph_storage::Witness as _;
use oleaph_watches::{Heard, Holder, Number, Placed, Recorder, Reign, Seen};

use super::*;

/// A node that keeps answers up to date.
const NODE: Holder = Holder::new(7);

/// Has the replica `node` watch `key` as of now.
fn watch(cluster: &Cluster, node: u64, key: &str) -> Reign {
    let watches = cluster.replica(node).watches().unwrap();
    let reign = watches.hold(NODE, Deadline::ZERO);
    let recorder = Recorder::default();
    recorder.key(key.as_bytes());
    let at = cluster.replica(node).holding.ledger().kv().version();
    let looked = (Number::new(1), recorder.recorded().reads);
    let placed = watches.place((NODE, reign), looked, &Seen::new(at, at, |_| false));
    assert_eq!(placed, Placed::Watching);
    reign
}

/// How often the replica `node` tells of `reign`; `None` when it is over.
fn told(cluster: &Cluster, node: u64, reign: Reign) -> Option<usize> {
    let watches = cluster.replica(node).watches()?;
    let words = watches.words(NODE, (reign, Heard::default()), Deadline::ZERO);
    (words.reign == reign).then_some(words.words.len())
}

#[test]
fn every_member_tells_of_a_change_and_one_that_missed_the_heights_watches_nothing_more() {
    for when in When::EACH {
        let cluster = Cluster::when(SHEDDING, when);
        let reigns = [1, 2, 3, 4].map(|node| (node, watch(&cluster, node, "a")));
        cluster.run(1, put(90, "b", b"1"));
        for (node, reign) in reigns {
            assert_eq!(told(&cluster, node, reign), Some(0), "{node}");
        }
        cluster.cut(&[4]);
        let mut waited = cluster.put(1, put(91, "a", b"1"));
        let _became = cluster.settle(&mut waited, &[1, 2, 3]);
        without_the_fourth(&cluster, 1, 9);
        for (node, reign) in reigns {
            let changed = usize::from(node != 4);
            assert_eq!(told(&cluster, node, reign), Some(changed), "{node}");
        }
        cluster.cut(&[]);
        for _ in 0..6 {
            cluster.beat();
        }
        assert_eq!(cluster.replica(4).height(), cluster.replica(1).height());
        assert_eq!(told(&cluster, 4, reigns[3].1), None, "it took the state");
    }
}

/// What a follower of the changes of `replica` is handed now.
fn followed(replica: &dyn Followable) -> Followed {
    let mut taken = None;
    replica.follow(Following::Keys, &mut |_, followed| taken = Some(followed));
    taken.unwrap()
}

#[test]
fn a_follower_of_a_member_hears_of_each_key_written_until_it_stops() {
    for when in When::EACH {
        let cluster = Cluster::when(SHEDDING, when);
        let member = cluster.replica(2);
        assert_eq!(followed(member), Followed::Everything, "at first");
        cluster.run(1, put(90, "a", b"1"));
        assert_eq!(followed(member), Followed::Keys(vec![b"a".to_vec()]));
        assert_eq!(followed(member), Followed::Keys(Vec::new()), "no more");
        member.unfollow(Following::Keys);
        cluster.run(1, put(91, "b", b"2"));
        assert_eq!(followed(member), Followed::Everything, "it starts over");

        let mut held = None;
        member.look(&mut |state| held = Some((state.shard().clone(), state.get(b"b"))));
        let value = cluster.read(2, "b");
        assert!(value.is_some(), "it was written");
        assert_eq!(held, Some((member.of(), Ok(value))));
        let Looked { keys, next, .. } = member.words_in(&Span::FULL).unwrap();
        assert_eq!((keys, next), (Vec::new(), None), "none tells of words");
    }
}
