use std::collections::{BTreeMap, BTreeSet};

use oleaph_net::Leading;
use oleaph_raft::NodeId;
use std::num::NonZeroU64;

use oleaph_raft::Rate;
use oleaph_shard::ShardId;

use super::{Cut, Move, Step, closest, plan};
use crate::args::Heat;

/// Shard `shard`, as busy as `reads` reads a second, with no even split.
fn led(shard: u64, reads: u64) -> Leading {
    Leading::new(ShardId::new(shard), Rate::new(reads, 0, 0), None)
}

/// Shard `shard`, as busy as `reads` reads a second, whose requests a
/// split at `m` would halve.
fn even(shard: u64, reads: u64) -> Leading {
    Leading::new(
        ShardId::new(shard),
        Rate::new(reads, 0, 0),
        Some(b"m".to_vec()),
    )
}

/// A shard splits at 100 reads a second.
fn heat() -> Heat {
    Heat::new(NonZeroU64::MAX, NonZeroU64::new(100).unwrap())
}

/// `plan` with [`heat`].
fn planned(
    busy: &BTreeMap<NodeId, Vec<Leading>>,
    replicas: &BTreeMap<ShardId, BTreeSet<NodeId>>,
    resting: &BTreeSet<ShardId>,
) -> Option<Step> {
    plan(busy, replicas, resting, heat())
}

fn node(id: u64) -> NodeId {
    NodeId::new(id)
}

/// Every shard of `busy` held by all of `nodes`.
fn everywhere(
    busy: &BTreeMap<NodeId, Vec<Leading>>,
    nodes: &[u64],
) -> BTreeMap<ShardId, BTreeSet<NodeId>> {
    busy.values()
        .flatten()
        .map(|led| (led.shard(), nodes.iter().copied().map(node).collect()))
        .collect()
}

fn moved(shard: u64, from: u64, to: u64) -> Step {
    Step::Lead(Move {
        shard: ShardId::new(shard),
        from: node(from),
        to: node(to),
    })
}

fn cut(shard: u64, leader: u64) -> Step {
    Step::Split(Cut {
        shard: ShardId::new(shard),
        leader: node(leader),
        at: b"m".to_vec(),
    })
}

#[test]
fn the_lead_that_evens_the_busiest_node_and_another_moves() {
    // n1 leads 100 + 300 + 40, n2 100, n3 nothing.
    let busy = BTreeMap::from([
        (node(1), vec![led(1, 100), led(2, 300), led(3, 40)]),
        (node(2), vec![led(4, 100)]),
        (node(3), Vec::new()),
    ]);
    let replicas = everywhere(&busy, &[1, 2, 3]);
    // Moving s2 to n3 leaves 140, 100 and 300, 200 apart; s1 to n3 leaves
    // 340, 100 and 100, and s1 to n2 340, 200 and 0.
    let chosen = planned(&busy, &replicas, &BTreeSet::new());
    assert_eq!(chosen, Some(moved(2, 1, 3)));
    let Some(Step::Lead(chosen)) = chosen else {
        panic!("{chosen:?}");
    };
    assert_eq!(
        (chosen.shard(), chosen.from(), chosen.to()),
        (ShardId::new(2), node(1), node(3))
    );
    // Resting, it stays; the next best move is s1's.
    let resting = BTreeSet::from([ShardId::new(2)]);
    assert_eq!(planned(&busy, &replicas, &resting), Some(moved(1, 1, 3)));
}

#[test]
fn a_lead_moves_only_to_a_node_that_holds_a_replica() {
    let busy = BTreeMap::from([
        (node(1), vec![led(1, 200), led(2, 200)]),
        (node(2), vec![led(3, 300)]),
        (node(3), Vec::new()),
    ]);
    let mut replicas = everywhere(&busy, &[1, 2]);
    assert_eq!(
        planned(&busy, &replicas, &BTreeSet::new()),
        None,
        "n2 is not a quarter less busy, and n3 holds no replica"
    );
    let _held = replicas.insert(ShardId::new(1), BTreeSet::from([node(1), node(3)]));
    assert_eq!(
        planned(&busy, &replicas, &BTreeSet::new()),
        Some(moved(1, 1, 3))
    );
}

#[test]
fn nodes_within_a_quarter_of_each_other_stay_as_they_are() {
    let even = |cold: u64| {
        BTreeMap::from([
            (node(1), vec![led(1, 20), led(2, 105)]),
            (node(2), vec![led(3, cold)]),
        ])
    };
    let replicas = everywhere(&even(0), &[1, 2]);
    // 125 is five in four of 100: not busier by more than a quarter.
    assert_eq!(planned(&even(100), &replicas, &BTreeSet::new()), None);
    assert_eq!(
        planned(&even(99), &replicas, &BTreeSet::new()),
        Some(moved(1, 1, 2))
    );
}

#[test]
fn a_lead_that_would_only_swap_the_load_stays() {
    // Moving the one shard of n1 only makes n2 the busy one.
    let busy = BTreeMap::from([(node(1), vec![led(1, 500)]), (node(2), vec![led(2, 10)])]);
    let replicas = everywhere(&busy, &[1, 2]);
    assert_eq!(planned(&busy, &replicas, &BTreeSet::new()), None);
    assert_eq!(planned(&BTreeMap::new(), &replicas, &BTreeSet::new()), None);
    // Nor does one that leaves them as far apart.
    let alone = BTreeMap::from([(node(1), vec![led(1, 40)]), (node(2), Vec::new())]);
    let held = everywhere(&alone, &[1, 2]);
    assert_eq!(planned(&alone, &held, &BTreeSet::new()), None);
}

#[test]
fn a_busy_shard_splits_when_a_half_of_it_could_move() {
    // n1 leads one shard of 500, n2 10: moving the lead only swaps them,
    // moving half of it evens them.
    let busy = BTreeMap::from([(node(1), vec![even(1, 500)]), (node(2), vec![led(2, 10)])]);
    let replicas = everywhere(&busy, &[1, 2]);
    let chosen = planned(&busy, &replicas, &BTreeSet::new());
    assert_eq!(chosen, Some(cut(1, 1)));
    let step = chosen.unwrap();
    assert_eq!((step.shard(), step.from()), (ShardId::new(1), node(1)));
    let lead = moved(2, 3, 1);
    assert_eq!((lead.shard(), lead.from()), (ShardId::new(2), node(3)));
    // Resting, or not busy enough, or with no even split, it stays whole.
    let resting = BTreeSet::from([ShardId::new(1)]);
    assert_eq!(planned(&busy, &replicas, &resting), None);
    let cool = BTreeMap::from([(node(1), vec![even(1, 99)]), (node(2), Vec::new())]);
    assert_eq!(
        planned(&cool, &everywhere(&cool, &[1, 2]), &BTreeSet::new()),
        None
    );
    let warm = BTreeMap::from([(node(1), vec![even(1, 100)]), (node(2), Vec::new())]);
    assert_eq!(
        planned(&warm, &everywhere(&warm, &[1, 2]), &BTreeSet::new()),
        Some(cut(1, 1))
    );
    // Half of 200 to n2 leaves 100 and 200, as far apart as before.
    let level = BTreeMap::from([(node(1), vec![even(1, 200)]), (node(2), vec![led(2, 100)])]);
    let both = everywhere(&level, &[1, 2]);
    assert_eq!(planned(&level, &both, &BTreeSet::new()), None);
    let hot_key = BTreeMap::from([(node(1), vec![led(1, 500)]), (node(2), Vec::new())]);
    let held = everywhere(&hot_key, &[1, 2]);
    assert_eq!(planned(&hot_key, &held, &BTreeSet::new()), None);
}

#[test]
fn a_node_alone_never_splits_by_load() {
    let busy = BTreeMap::from([(node(1), vec![even(1, 5000)])]);
    let replicas = everywhere(&busy, &[1]);
    assert_eq!(planned(&busy, &replicas, &BTreeSet::new()), None);
    // Nor does one whose shard no other node holds a replica of.
    let two = BTreeMap::from([(node(1), vec![even(1, 5000)]), (node(2), Vec::new())]);
    assert_eq!(planned(&two, &replicas, &BTreeSet::new()), None);
}

#[test]
fn a_lead_moves_before_a_shard_splits() {
    // Moving s2 to n2 leaves 400, 300 and 100, as near as splitting s1
    // would: a lead moves, and a shard splits only if no lead can.
    let busy = BTreeMap::from([
        (node(1), vec![even(1, 400), led(2, 200)]),
        (node(2), vec![led(3, 100)]),
        (node(3), vec![led(4, 100)]),
    ]);
    let replicas = everywhere(&busy, &[1, 2]);
    assert_eq!(
        planned(&busy, &replicas, &BTreeSet::new()),
        Some(moved(2, 1, 2))
    );
    // Of two shards to split, the one whose half evens them most.
    let two = BTreeMap::from([
        (node(1), vec![even(1, 600)]),
        (node(2), vec![even(2, 300)]),
        (node(3), Vec::new()),
    ]);
    assert_eq!(
        planned(&two, &everywhere(&two, &[1, 2, 3]), &BTreeSet::new()),
        Some(cut(1, 1))
    );
}

#[test]
fn half_of_a_load_goes_where_it_evens_the_nodes_most() {
    let loads = BTreeMap::from([(node(1), 300), (node(2), 100), (node(3), 0)]);
    let all = BTreeSet::from([node(1), node(2), node(3)]);
    // 150 to n3 leaves 150, 100, 150: 50 apart; to n2 150, 250, 0.
    assert_eq!(
        closest(&loads, node(1), 150, Some(&all)),
        Some((50, node(3)))
    );
    assert_eq!(closest(&loads, node(1), 150, None), None, "no holders");
    // Of two that leave them as far apart, the first.
    let idle = BTreeMap::from([(node(1), 300), (node(2), 0), (node(3), 0)]);
    assert_eq!(
        closest(&idle, node(1), 150, Some(&all)),
        Some((150, node(2)))
    );
    assert_eq!(closest(&loads, node(9), 150, Some(&all)), None, "unknown");
}
