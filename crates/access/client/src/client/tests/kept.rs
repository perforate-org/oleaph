//! What a client asks of nodes about chunks, whether or not they hold a
//! replica.

use std::collections::BTreeMap;

use futures_util::FutureExt as _;
use oleaph_codec::Reader;
use oleaph_consensus::NodeId;
use oleaph_meta::Registry;
use oleaph_meta::keepers::Layouts;
#[cfg(feature = "bft")]
use oleaph_shard::ShardId;
use oleaph_shard::{Shard, SpaceId};
#[cfg(feature = "bft")]
use oleaph_storage::{Command, WriteBatch};

#[cfg(feature = "bft")]
use super::node;
use super::{Node, Nodes, client, registry};
use crate::Direct;
#[cfg(feature = "bft")]
use crate::remote::Call;
use crate::remote::{ChunkName, Reply, Request, Sharing};
use crate::shards::Shards as _;
use crate::shards::limits::ASK_TIMEOUT;

const HERE: SpaceId = SpaceId::DEFAULT;

/// `registry`, with one layout, in which node `i` keeps piece `i` of 1+2 of
/// every chunk.
fn laid_out(registry: &Registry) -> Registry {
    let mut out = Vec::new();
    registry.encode(&mut out).unwrap();
    // The version, that there is no layout, now or before, that no node is
    // away, and that no level is recorded.
    let at = out.len().saturating_sub(19);
    out.truncate(at);
    out.extend_from_slice(&1_u64.to_le_bytes());
    out.extend_from_slice(&[1, 1, 2, 3, 0]);
    out.extend((1_u64..=3).flat_map(u64::to_le_bytes));
    let seats = (0..256).flat_map(|_| 0_u16..3);
    out.extend(seats.flat_map(u16::to_le_bytes));
    out.push(0);
    out.extend_from_slice(&[0; 9]);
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

/// What a client that knows node 1 as the leader is told for `call`, and
/// whom it asks, once that one is silent and `others` answer.
#[cfg(feature = "bft")]
fn outlasted(call: Call, others: [Node; 2]) -> (Option<Reply>, Vec<u64>) {
    let [two, three] = others;
    let nodes = Nodes::new(
        &[(1, Node::Leads), (2, two), (3, three)],
        registry(&[Shard::first()]),
    );
    let client = client(nodes, &[1, 2, 3]);
    let begun = client.call(ShardId::FIRST, Call::Begin).now_or_never();
    assert!(begun.flatten().is_some(), "node 1 led");
    drop(client.reach.behaviour.lock().insert(node(1), Node::Hangs));
    let answer = client.call(ShardId::FIRST, call).now_or_never();
    let mut asked = client.reach.calls().split_off(1);
    if matches!(answer, Some(Some(_))) {
        let again = client.call(ShardId::FIRST, Call::Begin).now_or_never();
        assert!(again.flatten().is_some(), "the leader is known");
        let next = client
            .reach
            .calls()
            .split_off(asked.len().saturating_add(1));
        assert_eq!(next.last(), asked.last(), "at once");
        assert_eq!(next.len(), 1, "{next:?}");
    }
    asked.dedup();
    (answer.flatten(), asked)
}

//= docs/cluster.md#when-a-node-or-a-disk-fails
//# clients go on to it without waiting for the node.
#[cfg(feature = "bft")]
#[test]
fn a_call_goes_on_from_a_silent_node_to_the_leader_another_names() {
    let follows = Node::Follows(Some(node(3)));
    let (answer, asked) = outlasted(Call::Begin, [follows, Node::Leads]);
    assert!(matches!(answer, Some(Reply::Begun { .. })), "{answer:?}");
    assert_eq!(asked, [1, 2, 3], "one is asked who leads");
    let itself = outlasted(Call::Begin, [Node::Leads, Node::Follows(None)]);
    assert!(
        matches!(itself.0, Some(Reply::Begun { .. })),
        "{:?}",
        itself.0
    );
    assert_eq!(itself.1, [1, 2], "it leads itself");
}

#[cfg(feature = "bft")]
#[test]
fn a_call_waits_for_a_silent_node_while_no_other_leads() {
    for named in [None, Some(node(1))] {
        let follows = || Node::Follows(named);
        let (answer, asked) = outlasted(Call::Begin, [follows(), follows()]);
        assert_eq!(answer, None, "none in time");
        assert_eq!(asked, [1, 2], "node 1 alone, and one who leads");
    }
}

#[cfg(feature = "bft")]
#[test]
fn a_write_a_silent_node_may_have_applied_is_not_made_again() {
    let write = Call::Propose(Command::Kv(WriteBatch::new()));
    let (answer, asked) = outlasted(write, [Node::Leads, Node::Leads]);
    assert_eq!(answer, Some(Reply::Discarded(Some(node(2)))));
    assert_eq!(asked, [1, 2], "one is asked who leads, not to write");
}

/// A write that comes while a node is silent is not given to it, so that it
/// need not end without anyone knowing whether it was applied.
#[cfg(feature = "bft")]
#[test]
fn a_write_waits_for_the_next_leader_while_a_node_is_silent() {
    let nodes = Nodes::new(
        &[(1, Node::Leads), (2, Node::Leads), (3, Node::Leads)],
        registry(&[Shard::first()]),
    );
    let client = client(nodes, &[1, 2, 3]);
    let call = |call| client.call(ShardId::FIRST, call).now_or_never().flatten();
    let write = || Call::Propose(Command::Kv(WriteBatch::new()));
    let set = |id, now| drop(client.reach.behaviour.lock().insert(node(id), now));
    assert!(call(Call::Begin).is_some(), "node 1 led");
    set(1, Node::Hangs);
    for id in [2, 3] {
        set(id, Node::Follows(None));
    }
    assert_eq!(call(Call::Begin), None, "no other leads yet");
    let before = client.reach.asked.lock().len();
    assert_eq!(call(write()), None, "still none");
    set(3, Node::Leads);
    // As one was asked a moment ago.
    *client.time.moved.lock() = 1_000;
    assert!(call(write()).is_some(), "the next leader answers");
    let asked = client.reach.asked.lock().split_off(before);
    let writes = asked
        .iter()
        .filter(|(_, request)| request.is_once())
        .map(|(id, _)| *id);
    assert_eq!(writes.collect::<Vec<_>>(), [node(3)], "{asked:?}");
}

#[cfg(feature = "bft")]
#[test]
fn an_app_that_runs_on_a_silent_node_is_waited_for() {
    let (answer, asked) = outlasted(Call::Run(Vec::new()), [Node::Leads, Node::Leads]);
    assert_eq!((answer, asked), (None, vec![1]));
}

#[cfg(feature = "bft")]
#[test]
fn a_silent_node_keeps_no_client_from_learning_where_the_shards_are() {
    let nodes = Nodes::new(
        &[(1, Node::Silent), (2, Node::Leads)],
        registry(&[Shard::first()]),
    );
    let client = client(nodes, &[1, 2]);
    // The first is waited for as long as ever.
    *client.time.longest.lock() = Some(ASK_TIMEOUT);
    assert_eq!(client.learn().now_or_never(), Some(true));
    assert_eq!(client.reach.maps(), 2, "the next beside the first");
}
