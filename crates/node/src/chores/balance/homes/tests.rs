use oleaph_release::{Course, Release};
use std::collections::{BTreeMap, BTreeSet};

use oleaph_consensus::Peer;
use oleaph_crypto::NodeSecret;
use oleaph_meta::{Placement, Registry};
use oleaph_net::{Founding, Steered};
use oleaph_raft::{Backup, NodeId};
use oleaph_shard::{Epoch, Shard, ShardId, ShardState, SpaceId};
use oleaph_storage::{KvStateOn, Span};

use super::{Pace, Round, Unchanged, Whom, elsewhere, unfounded};

/// A registry of the space `default` that records `placements`.
pub(crate) fn recording(placements: &[Placement]) -> Registry {
    let read = |backup: &Backup| {
        let meta = backup.shards().next().unwrap();
        Registry::read(meta.kv()).unwrap()
    };
    let meta = Shard::whole(SpaceId::DEFAULT, ShardId::META);
    let meta = ShardState::new(meta, KvStateOn::default());
    let mut backup = Backup::new([(meta, 1)]);
    let recorded = read(&backup)
        .reconcile(placements, &BTreeMap::new())
        .unwrap();
    backup.amend(ShardId::META, recorded).unwrap();
    read(&backup)
}

/// Shard `id` of `space` on `nodes`, which are its members since the entry
/// `since` of its log.
pub(crate) fn placed((space, id): (SpaceId, u64), nodes: &[u64], since: u64) -> Placement {
    let shard = Shard::new(space, ShardId::new(id), Span::FULL, Epoch::ZERO);
    Placement::new(
        shard,
        nodes.iter().copied().map(NodeId::new).collect(),
        since,
    )
}

#[test]
fn a_shard_that_was_recorded_but_never_led_is_started() {
    let own = SpaceId::DEFAULT;
    let registry = recording(&[
        placed((own, 1), &[1, 2], 0),
        placed((own, 2), &[1, 2], 0),
        placed((own, 3), &[1, 2], 4),
        placed((own, 4), &[], 0),
        placed((own, 5), &[1, 9], 0),
        placed((SpaceId::new(9), 6), &[1, 2], 0),
    ]);
    let key = NodeSecret::from_seed([4; 32]).transport_key();
    let peer = Peer::new(([10, 0, 0, 4], 7000).into(), key);
    let peers: BTreeMap<NodeId, Peer> = [1, 2, 3].map(|id| (NodeId::new(id), peer.clone())).into();
    let course = Course::first(Release::OURS);
    let started = unfounded((&registry, course), &peers, &[ShardId::new(1)].into());
    let shard = placed((own, 2), &[], 0).shard().clone();
    let voters = peers.into_iter().take(2).collect();
    // The first is led, the third was, the fourth has no nodes, one of the
    // fifth is unknown, and the sixth is of no crash fault tolerant space.
    assert_eq!(started, [Founding::new(shard, voters, course)]);
}

//= docs/cluster.md#where-replicas-are
//# If a shard needs a new replica and no node has room,
//# `oleaph_shards_without_room` on the `--metrics` page of the node that
//# leads `s0` is above zero
#[test]
fn a_round_tells_its_pace_and_how_many_shards_are_stuck() {
    let round = Round {
        pace: Pace::Moving,
        stuck: 3,
    };
    assert_eq!(round.pace(), Pace::Moving);
    let shown = round.metrics();
    assert!(
        shown.contains("\noleaph_shards_without_room 3\n"),
        "{shown}"
    );
}

#[test]
fn a_shard_is_elsewhere_once_the_registry_names_others_only() {
    let on = |ids: &[u64]| {
        let nodes: BTreeSet<NodeId> = ids.iter().copied().map(NodeId::new).collect();
        Placement::new(Shard::first(), nodes, 1)
    };
    let me = NodeId::new(2);
    assert!(elsewhere(&on(&[1, 3]), me));
    assert!(!elsewhere(&on(&[1, 2, 3]), me));
    assert!(!elsewhere(&on(&[1]).with_learners([me].into()), me));
    assert!(!elsewhere(&on(&[]), me), "nobody reported it yet");
}

#[test]
fn a_leader_that_answers_anything_but_done_made_no_change() {
    let done = Steered::Changed;
    assert!(Unchanged::unless(Steered::Changed, &done).is_ok());
    let failed = Unchanged::unless(Steered::Failed("not the leader".to_owned()), &done);
    assert_eq!(failed.unwrap_err().to_string(), "not the leader");
    let other = Unchanged::unless(Steered::Led, &done);
    assert_eq!(
        other.unwrap_err().to_string(),
        "the leader answered something else"
    );
}

#[test]
fn a_node_asks_others_only_over_the_network() {
    let key = NodeSecret::from_seed([1; 32]).transport_key();
    let peer = Peer::new(([10, 0, 0, 1], 7000).into(), key);
    let (me, other) = (NodeId::new(1), NodeId::new(2));
    assert_eq!(Whom::of(me, (me, &peer)), Whom::Me);
    assert_eq!(Whom::of(me, (other, &peer)), Whom::Other(other, &peer));
}
