//! Queries while what they read changes hands: partitions go from shard to
//! shard and a writer moves units between nodes of two shards, both of
//! them in one transaction, and each answer is of one moment.

use std::collections::BTreeMap;
use std::time::Duration;

use futures_util::future::join3;
use oleaph_client::{Coordinator, Direct, Error, Shards as _};
use oleaph_data::{Record, Value as _};
use oleaph_graph::GlobalVertexId;
use oleaph_query::{Broken, Catalog, Named, Queries, Unanswered, Value};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_shard::{Shard, ShardId};
use oleaph_sim::Cluster;
use oleaph_storage::{End, Span, WriteBatch};
use openraft_rt_sim::SimRuntime;

use crate::graph::{HERE, Link, Node, add, beside, cluster, learn, name, slot};

/// What each of the four nodes has at first.
const EACH: i64 = 10;
/// What they have between them, always.
const TOTAL: i64 = 4 * EACH;
/// The partitions that go to the other shard, one after another.
const MOVES: [u32; 4] = [1, 9, 1, 10];
/// How many units go from one node to another.
const UNITS: usize = 40;
/// Queries and what each comes to at any moment.
const ALWAYS: [(&str, [i64; 2]); 2] = [
    (
        "MATCH (n:N) RETURN sum(n.x) AS all, count(*) AS n",
        [TOTAL, 4],
    ),
    (
        "MATCH (a)-[:R]->(b) RETURN sum(a.x + b.x) AS all, count(*) AS n",
        [2 * TOTAL, 4],
    ),
];

/// Hands partition `vgp` from the shard that holds it to the other.
pub(crate) async fn hand_over(cluster: &Cluster, vgp: u32) {
    hand_over_span(cluster, slot(vgp)..slot(vgp + 1)).await;
}

/// Hands the keys of `span` from the shard that holds them to the other.
pub(crate) async fn hand_over_span(cluster: &Cluster, span: std::ops::Range<Vec<u8>>) {
    let span = Span::new(span.start, End::Before(span.end)).unwrap();
    let shards = cluster.refresh().await;
    let mut others = shards
        .iter()
        .filter(|shard| shard.id() != ShardId::META && !shard.keys().contains(span.start()));
    let to = others.next().map(Shard::id).unwrap();
    let coordinator = Coordinator::new(cluster);
    let _at = coordinator.hand_over(HERE, &span, to).await.unwrap();
    let _shards = cluster.refresh().await;
}

/// Writes `batch`, again for as long as the shards it goes to are others.
/// A write whose fate is unknown would leave the next without a basis.
async fn write(cluster: &Cluster, batch: WriteBatch) {
    while let Err(error) = Direct::new(cluster).write(HERE, batch.clone()).await {
        assert!(
            matches!(error, Error::Misrouted(_) | Error::Refused(_)),
            "it was not written: {error}"
        );
        let _shards = cluster.refresh().await;
        SimRuntime::sleep(Duration::from_millis(20)).await;
    }
}

/// Moves units one by one between the nodes, two shards apart.
async fn shuffle(cluster: &Cluster, catalog: &Catalog, vertices: &[GlobalVertexId]) {
    let x = catalog.property(&name("x")).unwrap();
    let record = |held: i64| {
        let field = (x, Value::Int64(held).to_binary_bytes().unwrap());
        Record::of([field]).unwrap().to_bytes()
    };
    let mut held = [EACH; 4];
    for unit in 0..UNITS {
        let (from, to) = (unit % 4, (unit + 1) % 4);
        held[from] -= 1;
        held[to] += 1;
        let batch = WriteBatch::new()
            .put(beside(vertices[from]), record(held[from]))
            .put(beside(vertices[to]), record(held[to]));
        write(cluster, batch).await;
        SimRuntime::sleep(Duration::from_millis(20)).await;
    }
}

/// Asks what always holds, and says how often there was an answer.
async fn ask(cluster: &Cluster, seed: u64) -> usize {
    let queries = Queries::new(cluster);
    let mut answered = 0;
    for _ in 0..UNITS {
        for (text, wanted) in ALWAYS {
            match queries.gql(HERE, text, &BTreeMap::new()).await {
                Ok(answer) => {
                    let wanted = wanted.map(Value::Int64).to_vec();
                    assert_eq!(answer.rows(), [wanted], "seed {seed}: {text}");
                    answered += 1;
                }
                Err(Unanswered::Broken(Broken::Unread(_))) => {}
                Err(error) => panic!("seed {seed}: {text}: {error}"),
            }
        }
        SimRuntime::sleep(Duration::from_millis(10)).await;
    }
    answered
}

/// Asks while units and partitions move.
fn run(seed: u64) {
    SimRuntime::with_seed(seed).block_on(async {
        let cluster = cluster(seed).await;
        let names = [
            Named::NodeLabel(name("N")),
            Named::EdgeLabel(name("R")),
            Named::Property(name("x")),
        ];
        let catalog = learn(&cluster, &names).await;
        let node = Node {
            labels: vec!["N"],
            properties: BTreeMap::from([("x", Value::Int64(EACH))]),
        };
        let nodes = vec![node; 4];
        let links = [0, 1, 2, 3].map(|from| Link {
            from,
            label: "R",
            to: (from + 1) % 4,
        });
        let vertices = add(&cluster, &catalog, &nodes, &links).await;
        let moving = async {
            for vgp in MOVES {
                hand_over(&cluster, vgp).await;
            }
        };
        let shuffling = shuffle(&cluster, &catalog, &vertices);
        let ((), (), answered) = join3(moving, shuffling, ask(&cluster, seed)).await;
        assert!(
            answered > UNITS,
            "seed {seed}: most of the {} queries have an answer, not {answered}",
            2 * UNITS
        );
    });
}

//= docs/queries.md#where-to-ask-from
//# Every query answers as of one moment, whichever shards hold what it reads.
#[test]
fn an_answer_is_of_one_moment_while_partitions_move() {
    for seed in 1..=4 {
        run(seed);
    }
}
