//! What a client asks of nodes about chunks, whether or not they hold a
//! replica.

use std::collections::BTreeMap;

use futures_util::FutureExt as _;
use oleaph_codec::Reader;
use oleaph_consensus::NodeId;
use oleaph_meta::Registry;
use oleaph_meta::keepers::Layouts;
use oleaph_shard::{Shard, SpaceId};

use super::{Node, Nodes, client, registry};
use crate::Direct;
use crate::remote::{ChunkName, Reply, Request, Sharing};
use crate::shards::Shards as _;

const HERE: SpaceId = SpaceId::DEFAULT;

/// `registry`, with one layout, in which node `i` keeps piece `i` of 1+2 of
/// every chunk.
fn laid_out(registry: &Registry) -> Registry {
    let mut out = Vec::new();
    registry.encode(&mut out).unwrap();
    // The version, that there is no layout, now or before, and that no node
    // is away.
    let at = out.len().saturating_sub(14);
    out.truncate(at);
    out.extend_from_slice(&1_u64.to_le_bytes());
    out.extend_from_slice(&[1, 1, 2, 3, 0]);
    out.extend((1_u64..=3).flat_map(u64::to_le_bytes));
    let seats = (0..256).flat_map(|_| 0_u16..3);
    out.extend(seats.flat_map(u16::to_le_bytes));
    out.push(0);
    out.extend_from_slice(&[0; 4]);
    Registry::decode(&mut Reader::new(&out)).unwrap()
}

#[test]
fn a_client_asks_any_node_it_knows_about_a_chunk() {
    let nodes = [
        (1, Node::Down),
        (2, Node::says(Reply::Shares(Vec::new()))),
        (3, Node::says(Reply::NoReplica)),
    ];
    let client = client(Nodes::new(&nodes, registry(&[Shard::first()])), &[1, 2, 3]);
    assert_eq!(client.nodes(), [1, 2, 3].map(NodeId::new).into());
    let any = || Sharing::Any(ChunkName::of(b"wanted"));
    let ask = |id| {
        let asked = client.ask_one(NodeId::new(id), Request::Share(HERE, any()));
        asked.now_or_never().unwrap()
    };
    let said: BTreeMap<u64, Option<Reply>> = (1..=4).map(|id| (id, ask(id))).collect();
    let expected = [
        (1, None),
        (2, Some(Reply::Shares(Vec::new()))),
        (3, Some(Reply::NoReplica)),
        (4, None),
    ];
    assert_eq!(said, expected.into());
    let asked = std::mem::take(&mut *client.reach.asked.lock());
    let share = Request::Share(HERE, any());
    assert_eq!(asked, [1, 2, 3].map(|id| (NodeId::new(id), share.clone())));
}

#[test]
fn a_client_learns_who_keeps_which_piece() {
    let registry = laid_out(&registry(&[Shard::first()]));
    let layouts = registry.clone().into_layouts();
    let client = client(Nodes::new(&[(1, Node::Leads)], registry), &[1]);
    assert_eq!(*client.layouts(), Layouts::default(), "not yet");
    assert!(client.learn().now_or_never().unwrap());
    assert_eq!(*client.layouts(), layouts);
    let name = ChunkName::of(b"wanted");
    let seats = Direct::new(&client).seats(HERE, Some(b"k"), name).unwrap();
    let pieces = [1, 2, 3, 4].map(|id| seats.part_of(NodeId::new(id)));
    assert_eq!(pieces.map(|part| part.is_some()), [true, true, true, false]);
}
