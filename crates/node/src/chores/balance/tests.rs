use std::collections::{BTreeMap, BTreeSet};

use oleaph_net::Leading;
use oleaph_raft::NodeId;
use oleaph_shard::{Rate, ShardId};

use super::{Move, plan};

/// Shard `shard`, as busy as `reads` reads a second.
fn led(shard: u64, reads: u64) -> Leading {
    Leading::new(ShardId::new(shard), Rate::new(reads, 0, 0))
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

fn moved(shard: u64, from: u64, to: u64) -> Move {
    Move {
        shard: ShardId::new(shard),
        from: node(from),
        to: node(to),
    }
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
    let chosen = plan(&busy, &replicas, &BTreeSet::new());
    assert_eq!(chosen, Some(moved(2, 1, 3)));
    let chosen = chosen.unwrap();
    assert_eq!(
        (chosen.shard(), chosen.from(), chosen.to()),
        (ShardId::new(2), node(1), node(3))
    );
    // Resting, it stays; the next best move is s1's.
    let resting = BTreeSet::from([ShardId::new(2)]);
    assert_eq!(plan(&busy, &replicas, &resting), Some(moved(1, 1, 3)));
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
        plan(&busy, &replicas, &BTreeSet::new()),
        None,
        "n2 is not a quarter less busy, and n3 holds no replica"
    );
    let _held = replicas.insert(ShardId::new(1), BTreeSet::from([node(1), node(3)]));
    assert_eq!(
        plan(&busy, &replicas, &BTreeSet::new()),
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
    assert_eq!(plan(&even(100), &replicas, &BTreeSet::new()), None);
    assert_eq!(
        plan(&even(99), &replicas, &BTreeSet::new()),
        Some(moved(1, 1, 2))
    );
}

#[test]
fn a_lead_that_would_only_swap_the_load_stays() {
    // Moving the one shard of n1 only makes n2 the busy one.
    let busy = BTreeMap::from([(node(1), vec![led(1, 500)]), (node(2), vec![led(2, 10)])]);
    let replicas = everywhere(&busy, &[1, 2]);
    assert_eq!(plan(&busy, &replicas, &BTreeSet::new()), None);
    assert_eq!(plan(&BTreeMap::new(), &replicas, &BTreeSet::new()), None);
    // Nor does one that leaves them as far apart.
    let alone = BTreeMap::from([(node(1), vec![led(1, 40)]), (node(2), Vec::new())]);
    let held = everywhere(&alone, &[1, 2]);
    assert_eq!(plan(&alone, &held, &BTreeSet::new()), None);
}
