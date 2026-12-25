//! A chunk no replica of its shard has is asked of every other node.

use std::collections::BTreeSet;

use futures_util::FutureExt as _;
use oleaph_consensus::NodeId;
use oleaph_shard::{NamespaceId, Shard};

use super::{Node, Nodes, client, registry};
use crate::remote::{Chunk, ChunkName, Reply, Request};
use crate::shards::{Shards as _, Sought};

/// What asking every node but node 1 for the chunk of the bytes `wanted`
/// comes to, and who was asked for it.
fn sought(nodes: &[(u8, Node)], wanted: &[u8]) -> (Sought, BTreeSet<u64>) {
    let entry: Vec<u8> = nodes.iter().map(|(id, _)| *id).collect();
    let client = client(Nodes::new(nodes, registry(&[Shard::first()])), &entry);
    let name = ChunkName::of(wanted);
    let first = BTreeSet::from([NodeId::new(1)]);
    let sought = client
        .elsewhere(NamespaceId::DEFAULT, name, &first)
        .now_or_never();
    let requests = std::mem::take(&mut *client.reach.asked.lock());
    let kept = Request::Kept(NamespaceId::DEFAULT, name);
    let asked = requests.into_iter().filter(|(_, request)| *request == kept);
    (sought.unwrap(), asked.map(|(id, _)| id.get()).collect())
}

#[test]
fn any_node_that_has_a_chunk_still_gives_it() {
    let chunk = Chunk::new(b"wanted".to_vec()).unwrap();
    let other = Chunk::new(b"other".to_vec()).unwrap();
    let has = |held: &Chunk| Node::says(Reply::Chunk(Some(held.clone())));
    let nodes = [
        (1, has(&chunk)),
        (2, Node::Down),
        (3, Node::says(Reply::Chunk(None))),
        (4, has(&other)),
        (5, Node::says(Reply::NoReplica)),
        (6, has(&chunk)),
    ];
    let (found, asked) = sought(&nodes, b"wanted");
    assert_eq!(found, Sought::Found(chunk));
    assert_eq!(asked, [2, 3, 4, 5, 6].into(), "each but the one asked");
}

#[test]
fn a_chunk_is_nowhere_only_once_every_node_says_so() {
    let lacks = || Node::says(Reply::Chunk(None));
    let none = || Node::says(Reply::NoReplica);
    let (found, _) = sought(&[(1, Node::Down), (2, lacks()), (3, none())], b"wanted");
    assert_eq!(found, Sought::Nowhere);
    let (perhaps, _) = sought(&[(1, lacks()), (2, lacks()), (3, Node::Down)], b"wanted");
    assert_eq!(perhaps, Sought::Unanswered, "one may have it");
    let other = Chunk::new(b"other".to_vec()).unwrap();
    let lies = Node::says(Reply::Chunk(Some(other)));
    let (unproved, _) = sought(&[(2, lacks()), (3, lies)], b"wanted");
    assert_eq!(unproved, Sought::Nowhere, "other bytes are not the chunk");
}
