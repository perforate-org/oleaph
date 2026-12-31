//! How a client learns of the shards, and what it tells when it cannot.

use futures_util::FutureExt as _;
use oleaph_consensus::NodeId;
use oleaph_shard::{Shard, ShardId, SpaceId};

use super::{Node, Nodes, client, halves, peers, registry};
use crate::shards::Shards as _;
use crate::shards::reach::{Mismatch, Unheard};

#[test]
fn a_client_learns_the_shards_from_any_node() {
    let nodes = Nodes::new(&[(1, Node::Down), (2, Node::Leads)], registry(&halves()));
    let client = client(nodes, &[1, 2]);
    assert_eq!(
        client.locate(SpaceId::DEFAULT, b"z"),
        Some(ShardId::FIRST),
        "one shard at first"
    );
    assert_eq!(client.shards(), [Shard::first()], "the founding map");
    let shards = client.refresh().now_or_never().unwrap();
    assert_eq!(shards, halves(), "both halves");
    assert_eq!(
        client.locate(SpaceId::DEFAULT, b"a"),
        Some(ShardId::FIRST),
        "left"
    );
    assert_eq!(
        client.locate(SpaceId::DEFAULT, b"z"),
        Some(ShardId::new(2)),
        "right"
    );
    assert_eq!(
        client.reach.maps(),
        2,
        "asked the first node, then the next"
    );
}

#[test]
fn a_client_learns_the_shards_of_a_space_from_its_region() {
    let nodes = Nodes::new(&[(1, Node::Leads)], registry(&halves()));
    let client = client(nodes, &[1]);
    assert_eq!(client.shards(), [Shard::first()], "the founding map");
    let of = |space| client.refresh_of(space).now_or_never().unwrap();
    assert_eq!(of(SpaceId::DEFAULT), Some(halves().to_vec()), "both halves");
    assert_eq!(of(SpaceId::new(9)), None, "none of the others");
}

#[test]
fn a_client_keeps_its_map_when_no_node_answers() {
    let nodes = Nodes::new(&[(1, Node::Down)], registry(&halves()));
    let client = client(nodes, &[1]);
    assert!(!client.learn().now_or_never().unwrap(), "no map");
    assert_eq!(client.shards(), [Shard::first()], "the founding map");
}

#[test]
fn a_client_tells_why_no_node_answered() {
    let learned = |behaviour: &[(u8, Node)], entry: &[u8]| {
        let client = client(Nodes::new(behaviour, registry(&halves())), entry);
        client.try_learn().now_or_never().unwrap()
    };
    let down = learned(&[(1, Node::Down), (2, Node::Loses)], &[1, 2]);
    assert_eq!(down, Err(Unheard::Silent), "none is there");
    let turned = [
        (1, Node::Down),
        (2, Node::Turns(Mismatch::Stranger)),
        (3, Node::Turns(Mismatch::Release)),
    ];
    let mismatched = Unheard::Mismatched {
        addr: peers(&[2])[&NodeId::new(2)].addr(),
        why: Mismatch::Stranger,
    };
    assert_eq!(learned(&turned, &[1, 2, 3]), Err(mismatched), "the first");
    let another = [(1, Node::Turns(Mismatch::Release)), (2, Node::Leads)];
    assert_eq!(learned(&another, &[1, 2]), Ok(()), "another answers");
}

#[test]
fn a_client_tells_what_bars_it() {
    let barred = |behaviour: &[(u8, Node)], entry: &[u8]| {
        let client = client(Nodes::new(behaviour, registry(&halves())), entry);
        client.barred().now_or_never().unwrap()
    };
    let turns = || (1, Node::Turns(Mismatch::Stranger));
    let mismatched = Unheard::Mismatched {
        addr: peers(&[1])[&NodeId::new(1)].addr(),
        why: Mismatch::Stranger,
    };
    assert_eq!(
        barred(&[turns()], &[1]),
        Some(mismatched),
        "it is a stranger"
    );
    assert_eq!(barred(&[(1, Node::Down)], &[1]), None, "nobody is there");
    assert_eq!(
        barred(&[turns(), (2, Node::Leads)], &[1, 2]),
        None,
        "one talks"
    );
}

#[test]
fn a_client_that_enters_asks_again_while_no_node_answers() {
    let entered = |node: Node| {
        let client = client(Nodes::new(&[(1, node)], registry(&halves())), &[1]);
        let told = client.learn_patiently().now_or_never().unwrap();
        (told, client.reach.asked.lock().len())
    };
    assert_eq!(entered(Node::Leads), (Ok(()), 1), "at once");
    assert_eq!(entered(Node::Down), (Err(Unheard::Silent), 21), "a while");
    let (told, asked) = entered(Node::Turns(Mismatch::Release));
    assert!(matches!(told, Err(Unheard::Mismatched { .. })), "{told:?}");
    assert_eq!(asked, 1, "it never will");
    #[cfg(feature = "bft")]
    assert_eq!(entered(Node::Boots(3)), (Ok(()), 4), "once it is up");
}

#[test]
fn a_registry_that_misses_keys_is_not_routed_by() {
    let [left, _] = halves();
    let nodes = Nodes::new(&[(1, Node::Leads)], registry(&[left]));
    let client = client(nodes, &[1]);
    assert!(client.learn().now_or_never().unwrap(), "a map");
    assert_eq!(client.shards(), [Shard::first()], "still the founding map");
}
