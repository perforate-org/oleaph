//! The typed graph (`oleaph-sdk`) on a simulated cluster whose namespace
//! is split in two: nodes and edges on both shards, read back from each
//! end, and reads of many nodes as of one moment.

#![expect(
    clippy::unwrap_used,
    reason = "test code: a failure should panic with context"
)]

use oleaph_client::Shards as _;
use oleaph_graph::{Failure, Refusal};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_sdk::{
    Batch, Db, Direction, EdgeLabel, Error, Graph, Map, NodeId, NodeLabel, Snapshot, Step,
};
use oleaph_shard::NamespaceId;
use oleaph_sim::{Cluster, Faults, Outcome};
use oleaph_storage::group::Slot;
use openraft_rt_sim::SimRuntime;

const PERSON: NodeLabel = NodeLabel::new(0);
const FOLLOWS: EdgeLabel = EdgeLabel::new(0);
const BLOCKS: EdgeLabel = EdgeLabel::new(1);

/// The first partition of the second shard: half the slots before it.
const MIDDLE: u16 = 8_192;

/// Adds nodes until each shard holds one, and one more: two on the first
/// shard and one on the second.
async fn three(graph: Graph<'_, Cluster>) -> [NodeId; 3] {
    let (mut left, mut right) = (None, None);
    while left.is_none() || right.is_none() {
        let node = graph.add_node_with_labels(&[PERSON]).await.unwrap();
        let side = if node.partition() < MIDDLE {
            &mut left
        } else {
            &mut right
        };
        *side = Some(node);
    }
    let (left, right) = (left.unwrap(), right.unwrap());
    let beside = graph.add_node_near(&[left], &[]).await.unwrap();
    assert_eq!(beside.partition(), left.partition(), "near its neighbor");
    assert_ne!(beside, left, "a node of its own");
    [left, beside, right]
}

/// Adds, reads and removes edges, within a shard and between the two.
async fn edges(graph: Graph<'_, Cluster>, [alice, bob, carol]: [NodeId; 3]) {
    graph.add_edge(alice, bob, FOLLOWS).await.unwrap();
    graph.add_edge(alice, carol, FOLLOWS).await.unwrap();
    graph.add_edge(bob, carol, FOLLOWS).await.unwrap();
    graph.add_edge(alice, carol, BLOCKS).await.unwrap();

    let mut followed = graph.neighbors(alice, FOLLOWS).await.unwrap();
    followed.sort_unstable();
    assert_eq!(followed, [bob, carol], "on both shards");
    let mut followers = graph
        .neighbors_directed(carol, FOLLOWS, Direction::Incoming)
        .await
        .unwrap();
    followers.sort_unstable();
    assert_eq!(followers, [alice, bob], "from the other end");

    for (a, b) in [(alice, carol), (alice, bob)] {
        assert!(graph.remove_edge(a, b, FOLLOWS).await.unwrap(), "there");
        assert!(!graph.remove_edge(a, b, FOLLOWS).await.unwrap(), "gone");
        graph.add_edge(a, b, FOLLOWS).await.unwrap();
    }
}

/// Reads of many nodes as of one moment.
async fn at_once(seen: &Snapshot<'_, Cluster>, [alice, bob, carol]: [NodeId; 3]) {
    let each = seen
        .neighbors_each(&[carol, bob], FOLLOWS, Direction::Incoming)
        .await
        .unwrap();
    assert_eq!(each.len(), 2, "one for each node");
    assert_eq!(each.last().unwrap(), &[alice], "in the order asked");
    assert_eq!(
        seen.neighbors(bob, FOLLOWS).await.unwrap(),
        [carol],
        "outgoing"
    );
    assert_eq!(
        seen.neighbors_directed(carol, BLOCKS, Direction::Incoming)
            .await
            .unwrap(),
        [alice],
        "the edges of the other label"
    );
    assert_eq!(
        seen.common_neighbors(alice, bob, FOLLOWS, Direction::Outgoing)
            .await
            .unwrap(),
        [carol],
        "not bob, whom only alice follows"
    );
    let out = Step::new(FOLLOWS, Direction::Outgoing);
    assert_eq!(
        seen.follow(&[alice], &[out, out]).await.unwrap(),
        [carol],
        "two hops"
    );
}

/// What a program keeps about its nodes, as a map of them.
async fn records(db: Db<'_, Cluster>, nodes: [NodeId; 3]) {
    let names: Map<NodeId, String> = Map::named(NamespaceId::DEFAULT, "names");
    let batch = nodes
        .iter()
        .zip(["alice", "bob", "carol"])
        .fold(Batch::new(), |batch, (node, name)| {
            batch.put(&names, node, &name.to_owned())
        });
    db.write(batch).await.unwrap();
    let held = db.get_all(&names, &nodes).await.unwrap();
    assert_eq!(
        held.into_iter().flatten().collect::<Vec<_>>(),
        ["alice", "bob", "carol"],
        "each node's record"
    );
}

/// Whether `outcome` is a refusal for a node that is not there.
const fn missing<T>(outcome: &Result<T, Error>) -> bool {
    matches!(
        outcome,
        Err(Error::Refused(Refusal::Failed {
            failure: Failure::Missing,
            ..
        }))
    )
}

#[test]
fn a_graph_reads_and_changes_across_a_split() {
    SimRuntime::with_seed(7).block_on(async {
        let mut cluster = Cluster::start(7, 3, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        let middle = Slot::new(MIDDLE).unwrap().start();
        assert_eq!(cluster.split(&middle).await, Outcome::Acked, "split");
        cluster.settle().await.unwrap();
        let db = Db::new(&cluster);
        let graph = db.graph(NamespaceId::DEFAULT);
        let nodes = three(graph).await;
        let [alice, _, carol] = nodes;
        edges(graph, nodes).await;

        let seen = graph.snapshot();
        at_once(&seen, nodes).await;
        assert!(
            graph.remove_edge(alice, carol, BLOCKS).await.unwrap(),
            "there"
        );
        assert_eq!(
            seen.neighbors(alice, BLOCKS).await.unwrap(),
            [carol],
            "as of its moment"
        );
        let later = graph.snapshot();
        assert_eq!(later.moment(), cluster.now(), "as of when it was taken");
        assert_eq!(
            later.neighbors(alice, BLOCKS).await.unwrap(),
            [],
            "gone since"
        );

        records(db, nodes).await;

        let nobody = NodeId::new(alice.partition(), u32::MAX - 1);
        assert!(
            missing(&graph.add_edge(alice, nobody, FOLLOWS).await),
            "no such node"
        );
        assert!(
            missing(&graph.neighbors(nobody, FOLLOWS).await),
            "no such node"
        );
        assert!(
            missing(&graph.snapshot().neighbors(nobody, FOLLOWS).await),
            "no such node"
        );
        cluster.shutdown().unwrap();
    });
}
