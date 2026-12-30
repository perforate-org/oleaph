//! The typed graph (`oleaph-sdk`) on a simulated cluster whose space
//! is split in two: nodes and edges on both shards, read back from each
//! end, and reads of many nodes as of one moment.

#![expect(
    clippy::unwrap_used,
    reason = "test code: a failure should panic with context"
)]

use std::collections::BTreeMap;

use oleaph_client::Shards as _;
use oleaph_data::{Beside, Record};
use oleaph_graph::{Failure, Refusal};
use oleaph_query::{Queries, Value};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_sdk::{
    Batch, Db, Direction, EdgeLabel, Error, Graph, Map, NodeId, NodeLabel, Property, Snapshot, Step,
};
use oleaph_shard::SpaceId;
use oleaph_sim::{Cluster, Faults, Outcome};
use oleaph_storage::group::{self, Slot};
use openraft_rt_sim::SimRuntime;

const PERSON: NodeLabel = NodeLabel::new(0);
const FOLLOWS: EdgeLabel = EdgeLabel::new(0);
const BLOCKS: EdgeLabel = EdgeLabel::new(1);
const RATED: EdgeLabel<i32> = EdgeLabel::new(2);
const SIGNED: EdgeLabel<[u8; 32]> = EdgeLabel::new(12);
const MET: EdgeLabel = EdgeLabel::new(3);
const ADMIN: NodeLabel = NodeLabel::new(1);
const AGE: Property<u32> = Property::new(0);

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
    for (ends, direction, nodes) in [
        (
            [alice, carol],
            Direction::Outgoing,
            Some(vec![alice, carol]),
        ),
        ([carol, bob], Direction::Incoming, Some(vec![carol, bob])),
        ([carol, alice], Direction::Outgoing, None),
        ([bob, bob], Direction::Outgoing, Some(vec![bob])),
    ] {
        let [a, b] = ends;
        let found = seen.shortest_path(a, b, FOLLOWS, direction).await;
        assert_eq!(found.unwrap(), nodes, "{ends:?} {direction:?}");
    }
}

/// The graph as it is now, once its moment has passed: no later change is
/// of that moment.
async fn settled(graph: Graph<'_, Cluster>, node: NodeId) -> Snapshot<'_, Cluster> {
    let seen = graph.snapshot();
    let _labels = seen.node_labels(node).await.unwrap();
    seen
}

/// What nodes have of their own: labels and properties.
async fn contents(graph: Graph<'_, Cluster>, [alice, bob, carol]: [NodeId; 3]) {
    assert_eq!(
        graph.node_labels(alice).await.unwrap(),
        [PERSON],
        "as added"
    );
    assert!(graph.add_node_label(alice, ADMIN).await.unwrap(), "new");
    assert!(!graph.add_node_label(alice, ADMIN).await.unwrap(), "had it");
    let before = settled(graph, alice).await;
    assert!(graph.remove_node_label(alice, PERSON).await.unwrap(), "had");
    assert!(
        !graph.remove_node_label(alice, PERSON).await.unwrap(),
        "once"
    );
    assert_eq!(
        graph.node_labels(alice).await.unwrap(),
        [ADMIN],
        "the other"
    );
    assert!(!graph.has_node_label(alice, PERSON).await.unwrap(), "gone");
    assert!(graph.has_node_label(alice, ADMIN).await.unwrap(), "stays");
    let had = before.node_labels(alice).await.unwrap();
    assert_eq!(had, [PERSON, ADMIN], "as of its moment");
    assert!(before.has_node_label(alice, PERSON).await.unwrap(), "then");
    assert!(!before.has_node_label(bob, ADMIN).await.unwrap(), "never");

    for (node, age) in [(alice, 31), (carol, 27)] {
        assert_eq!(graph.property(node, AGE).await.unwrap(), None, "unset");
        graph.set_property(node, AGE, age).await.unwrap();
        assert_eq!(
            graph.property(node, AGE).await.unwrap(),
            Some(age),
            "as set"
        );
    }
    let seen = settled(graph, alice).await;
    let was = graph.remove_property(alice, AGE).await.unwrap();
    assert_eq!(was, Some(31), "what it was");
    assert_eq!(
        graph.remove_property(alice, AGE).await.unwrap(),
        None,
        "once"
    );
    assert_eq!(graph.property(alice, AGE).await.unwrap(), None, "gone");
    assert_eq!(
        seen.property(alice, AGE).await.unwrap(),
        Some(31),
        "as of its moment"
    );
    let each = seen.property_each(&[carol, bob, alice], AGE).await.unwrap();
    assert_eq!(each, [Some(27), None, Some(31)], "in the order asked");
    let signed: Property<i32> = Property::new(AGE.id());
    let set = graph.set_property(carol, signed, 1).await;
    assert!(refused(&set, Failure::Mistyped), "another type");
    let read = graph.property(carol, signed).await;
    assert!(refused(&read, Failure::Mistyped), "nor read as one");
    let hash: Property<[u8; 32]> = Property::new(5);
    graph.set_property(carol, hash, [7; 32]).await.unwrap();
    let kept = graph.property(carol, hash).await.unwrap();
    assert_eq!(kept, Some([7; 32]), "of 32 bytes");
    let none = graph.set_property(carol, Property::new(6), ()).await;
    assert!(matches!(none, Err(Error::Unkept(_))), "no bytes: {none:?}");
}

/// Edges that carry values, within a shard and between the two.
async fn values(graph: Graph<'_, Cluster>, [alice, bob, carol]: [NodeId; 3]) {
    for (to, rate) in [(bob, 3), (carol, 5), (carol, 4)] {
        graph
            .add_edge_with_value(alice, to, RATED, rate)
            .await
            .unwrap();
    }
    let seen = settled(graph, alice).await;
    let least = graph.edge_value(alice, carol, RATED).await.unwrap();
    assert_eq!(least, Some(4), "the least of two");
    assert_eq!(
        graph.edge_value(carol, alice, RATED).await.unwrap(),
        None,
        "the other way"
    );
    let out = Direction::Outgoing;
    let mut rated = graph.edges_directed(alice, RATED, out).await.unwrap();
    rated.sort_unstable();
    let mut all = [(bob, 3), (carol, 4), (carol, 5)];
    all.sort_unstable();
    assert_eq!(rated, all, "every edge, with its value");
    assert_eq!(
        graph.degree(alice, RATED, out).await.unwrap(),
        3,
        "of three"
    );

    assert!(
        graph.remove_edge(alice, carol, RATED).await.unwrap(),
        "one of two"
    );
    let into = Direction::Incoming;
    let left = graph.edges_directed(carol, RATED, into).await.unwrap();
    assert_eq!(left, [(alice, 5)], "the least went, at both ends");
    assert!(
        graph.remove_edge(alice, bob, RATED).await.unwrap(),
        "the only one"
    );
    assert!(
        !graph.contains_edge(alice, bob, RATED).await.unwrap(),
        "gone"
    );
    assert!(
        graph.contains_edge(alice, carol, RATED).await.unwrap(),
        "one left"
    );
    assert_eq!(graph.degree(alice, RATED, out).await.unwrap(), 1, "of one");

    let mut had = seen.edges_directed(alice, RATED, out).await.unwrap();
    had.sort_unstable();
    assert_eq!(had, all, "as of its moment");
    assert_eq!(
        seen.degree(carol, RATED, into).await.unwrap(),
        2,
        "both, then"
    );
    assert!(
        seen.contains_edge(alice, bob, RATED).await.unwrap(),
        "there, then"
    );
    assert!(
        !seen.contains_edge(bob, alice, RATED).await.unwrap(),
        "never that way"
    );
    let was = seen.edge_value(alice, carol, RATED).await.unwrap();
    assert_eq!(was, Some(4), "the least, then");

    // The widest value, within a shard and between the two; and one of a
    // width no edge carries.
    for to in [bob, carol] {
        let added = graph.add_edge_with_value(alice, to, SIGNED, [9; 32]).await;
        assert!(added.is_ok(), "32 bytes: {added:?}");
        let kept = graph.edge_value(alice, to, SIGNED).await.unwrap();
        assert_eq!(kept, Some([9; 32]), "all of them");
    }
    let odd = EdgeLabel::new(13);
    let refused_width = graph.add_edge_with_value(alice, bob, odd, [0_u8; 17]).await;
    assert!(matches!(refused_width, Err(Error::Unkept(_))), "17 bytes");

    let another: EdgeLabel<u32> = EdgeLabel::new(RATED.id());
    let read = graph.edge_value(alice, carol, another).await;
    assert!(refused(&read, Failure::Mistyped), "another type");
}

/// Nodes that go, with edges within a shard and between the two.
async fn removals(graph: Graph<'_, Cluster>, [alice, bob, carol]: [NodeId; 3]) {
    let (into, out) = (Direction::Incoming, Direction::Outgoing);
    let dave = graph.add_node_near(&[alice], &[PERSON]).await.unwrap();
    graph.set_property(dave, AGE, 40).await.unwrap();
    for (a, b) in [(dave, bob), (carol, dave), (carol, dave), (dave, dave)] {
        graph.add_edge(a, b, MET).await.unwrap();
    }
    graph.add_edge(carol, bob, MET).await.unwrap();
    let seen = settled(graph, alice).await;
    graph.remove_node(dave).await.unwrap();
    assert!(missing(&graph.remove_node(dave).await), "once");
    assert!(missing(&graph.neighbors(dave, MET).await), "gone");
    assert!(missing(&graph.property(dave, AGE).await), "and what it had");
    assert!(missing(&graph.add_edge(carol, dave, MET).await), "for good");
    let left = graph.neighbors(carol, MET).await.unwrap();
    assert_eq!(left, [bob], "with its edges on the other shard");
    let beside = graph.neighbors_directed(bob, MET, into).await.unwrap();
    assert_eq!(beside, [carol], "and on its own");

    let mut met = seen.neighbors(dave, MET).await.unwrap();
    met.sort_unstable();
    let mut both = [bob, dave];
    both.sort_unstable();
    assert_eq!(met, both, "as of its moment");
    assert_eq!(seen.degree(carol, MET, out).await.unwrap(), 3, "then");
    assert_eq!(seen.property(dave, AGE).await.unwrap(), Some(40), "then");

    let twin = graph.add_node_near(&[alice], &[ADMIN]).await.unwrap();
    graph.set_property(twin, AGE, 50).await.unwrap();
    graph.add_edge(twin, carol, MET).await.unwrap();
    let frank = graph.add_node_near(&[carol], &[PERSON]).await.unwrap();
    graph.merge_nodes(frank, twin).await.unwrap();
    assert!(missing(&graph.merge_nodes(frank, twin).await), "it is gone");
    assert!(missing(&graph.merge_nodes(twin, frank).await), "either way");
    let linked = graph.neighbors(frank, MET).await.unwrap();
    assert_eq!(linked, [carol], "the edge of the other");
    let labels = graph.node_labels(frank).await.unwrap();
    assert_eq!(labels, [PERSON, ADMIN], "of both");
    let age = graph.property(frank, AGE).await.unwrap();
    assert_eq!(age, Some(50), "of the other");
    graph.remove_node(frank).await.unwrap();

    let erin = graph.add_node_near(&[carol], &[]).await.unwrap();
    graph.add_edge(erin, carol, MET).await.unwrap();
    graph.remove_node(erin).await.unwrap();
    let none = graph.neighbors_directed(carol, MET, into).await.unwrap();
    assert_eq!(none, [], "all on one shard");
}

/// What a program keeps about its nodes, as a map of them.
async fn records(db: Db<'_, Cluster>, nodes: [NodeId; 3]) {
    let names: Map<NodeId, String> = Map::named(SpaceId::DEFAULT, "names");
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

/// Many edges at once, within a shard and between the two: all of them, or
/// those before the first that cannot be.
async fn many(graph: Graph<'_, Cluster>, [alice, bob, carol]: [NodeId; 3]) {
    let (likes, weighs) = (EdgeLabel::new(20), EdgeLabel::<u32>::new(21));
    let round = [(alice, bob), (bob, carol), (carol, alice)];
    let edges = |count| round.into_iter().cycle().take(count);
    let all = edges(300).map(|(a, b)| (a, b, likes));
    graph.extend_with_edges(all).await.unwrap();
    let valued = edges(30).zip(0..).map(|((a, b), at)| (a, b, weighs, at));
    graph.extend_with_valued_edges(valued).await.unwrap();
    for (a, b) in round {
        assert_eq!(
            graph.neighbors(a, likes).await.unwrap(),
            [b; 100],
            "a third"
        );
        let into = Direction::Incoming;
        assert_eq!(
            graph.degree(b, likes, into).await.unwrap(),
            100,
            "at the other end"
        );
        assert_eq!(
            graph.degree(a, weighs, into).await.unwrap(),
            10,
            "those that carry a value"
        );
    }
    let mut weighed = graph
        .edges_directed(bob, weighs, Direction::Outgoing)
        .await
        .unwrap();
    weighed.sort_unstable();
    let expected: Vec<_> = (1..30).step_by(3).map(|at| (carol, at)).collect();
    assert_eq!(weighed, expected, "each with its value");

    let nobody = NodeId::new(alice.partition(), u32::MAX - 1);
    let before = edges(7).map(|(a, b)| (a, b, likes));
    let after = edges(9).map(|(a, b)| (a, b, likes));
    let list = before.chain([(carol, nobody, likes)]).chain(after);
    let unfinished = graph.extend_with_edges(list).await.unwrap_err();
    assert_eq!(unfinished.edges(), &(7..8), "the one to nobody");
    assert!(unfinished.to_string().contains("7 to 8"), "{unfinished}");
    let is_missing = |error: &Error| {
        matches!(
            error,
            Error::Refused(Refusal::Failed {
                failure: Failure::Missing,
                ..
            })
        )
    };
    assert!(is_missing(unfinished.error()), "{unfinished}");
    assert!(is_missing(&unfinished.into_error()), "the same");
    let out = Direction::Outgoing;
    let added = [
        graph.degree(alice, likes, out).await.unwrap(),
        graph.degree(bob, likes, out).await.unwrap(),
        graph.degree(carol, likes, out).await.unwrap(),
    ];
    assert_eq!(added, [103, 102, 102], "those before it, and no others");

    let none = [(alice, bob, EdgeLabel::new(22), ())];
    let unkept = graph.extend_with_valued_edges(none).await.unwrap_err();
    assert!(matches!(unkept.error(), Error::Unkept(_)), "{unkept}");
    assert_eq!(unkept.edges(), &(0..1), "the first");
}

/// Whether `outcome` is a refusal for a node that is not there.
fn missing<T>(outcome: &Result<T, Error>) -> bool {
    refused(outcome, Failure::Missing)
}

/// Whether `outcome` is the graph's refusal for `why`.
fn refused<T>(outcome: &Result<T, Error>, why: Failure) -> bool {
    matches!(outcome, Err(Error::Refused(Refusal::Failed { failure, .. })) if *failure == why)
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
        let graph = db.graph(SpaceId::DEFAULT);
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

        contents(graph, nodes).await;
        values(graph, nodes).await;
        many(graph, nodes).await;
        removals(graph, nodes).await;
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

/// The numbers from here on go by names.
const NAMED: u16 = 1 << 15;

/// Whether `told` is that a label or a property goes by a name.
fn reserved<T>(told: &Result<T, Error>) -> bool {
    let reserved = [Refusal::ReservedLabel, Refusal::ReservedProperty];
    matches!(told, Err(Error::Refused(refusal)) if reserved.contains(refusal))
}

/// Everything that a program may not do to `node` by a number of a name.
async fn meddling(graph: Graph<'_, Cluster>, node: NodeId) {
    let (label, edge) = (NodeLabel::new(NAMED), EdgeLabel::new(NAMED));
    let valued: EdgeLabel<i32> = EdgeLabel::new(NAMED);
    let property: Property<u32> = Property::new(NAMED);
    let refused = [
        reserved(&graph.add_node_with_labels(&[label]).await),
        reserved(&graph.add_node_label(node, label).await),
        reserved(&graph.remove_node_label(node, label).await),
        reserved(&graph.add_edge(node, node, edge).await),
        reserved(&graph.add_edge_with_value(node, node, valued, 1).await),
        reserved(&graph.remove_edge(node, node, edge).await),
        reserved(&graph.set_property(node, property, 1).await),
        reserved(&graph.remove_property(node, property).await),
    ];
    assert_eq!(refused, [true; 8], "each in turn");

    let list = [MET, MET, edge, MET].map(|met| (node, node, met));
    let unfinished = graph.extend_with_edges(list).await.unwrap_err();
    assert_eq!(unfinished.edges(), &(2..3), "the one by a name");
    let error: Result<(), _> = Err(unfinished.into_error());
    assert!(reserved(&error), "as alone");
    let met = graph.degree(node, MET, Direction::Outgoing).await.unwrap();
    assert_eq!(met, 2, "those before it");
}

#[test]
fn a_node_removed_by_its_number_takes_what_goes_by_names_with_it() {
    SimRuntime::with_seed(8).block_on(async {
        let mut cluster = Cluster::start(8, 3, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        let graph = Db::new(&cluster).graph(SpaceId::DEFAULT);
        let queries = Queries::new(&cluster);
        let gql = async |text: &str| {
            let nothing = BTreeMap::new();
            let answer = queries.gql(SpaceId::DEFAULT, text, &nothing).await;
            answer.unwrap().rows().to_vec()
        };
        let plain = graph.add_node().await.unwrap();
        graph.remove_node(plain).await.unwrap();

        let _made = gql("CREATE CONSTRAINT models FOR (r:Robot) REQUIRE r.model IS UNIQUE").await;
        let _added = gql("INSERT (:Robot {model: 7})").await;
        let robot = graph.add_node().await.unwrap();
        let part = graph.add_node_near(&[robot], &[]).await.unwrap();
        let [robot_id, part_id] =
            [robot, part].map(|node| (u64::from(node.partition()) << 32) | u64::from(node.index()));
        let _given = gql(&format!(
            "MATCH (r), (p) WHERE ELEMENT_ID(r) = {robot_id} AND ELEMENT_ID(p) = {part_id} \
             SET r:Robot, r.model = 8 INSERT (r)-[:MADE {{at: 9}}]->(p)"
        ))
        .await;
        let record = Beside::<Record>::records().key(robot);
        let kept = async || {
            let direct = oleaph_client::Direct::new(&cluster);
            direct.get(SpaceId::DEFAULT, &record).await.unwrap()
        };
        assert!(kept().await.is_some(), "what a query gave it");
        meddling(graph, robot).await;

        let crowd = std::iter::repeat_n((robot, part, MET), 1 << 14);
        graph.extend_with_edges(crowd).await.unwrap();
        graph.remove_node(robot).await.unwrap();
        assert_eq!(kept().await, None, "gone with it");
        assert!(missing(&graph.remove_node(robot).await), "once");
        let made = gql("MATCH ()-[e:MADE]->() RETURN COUNT(*)").await;
        assert_eq!(made, [[Value::Int64(0)]]);
        let _again = gql("INSERT (:Robot {model: 8})").await;
        cluster.shutdown().unwrap();
    });
}

/// `oleaph-data`, which procedures share, spells the slot's key out rather
/// than depend on the storage: this holds the two together.
#[test]
fn what_is_kept_beside_a_node_moves_with_its_partition() {
    for (partition, index) in [(0, 0), (MIDDLE, 7), (Slot::LAST.get(), u32::MAX)] {
        let slot = Slot::new(partition).unwrap();
        let node = NodeId::new(partition, index);
        let number = index.to_be_bytes();
        let records = Beside::<Record>::records();
        assert_eq!(
            records.key(node),
            group::reserved(slot, &[b"R".as_slice(), &number].concat()),
            "a record"
        );
        let notes = Beside::<String>::named("notes");
        assert_eq!(
            notes.key(node),
            group::reserved(slot, &[b"Nnotes\x00\x01".as_slice(), &number].concat()),
            "a named one"
        );
        assert_eq!(
            group::start(&notes.key(node)),
            Some(slot.start().as_slice())
        );
    }
}
