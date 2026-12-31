//! Queries that change the graph, one after another and at the same time.

use std::collections::BTreeMap;

use futures_util::future::{join, join_all};
use oleaph_client::Direct;
use oleaph_query::{Queries, Text, Unanswered, Unfit, Value};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_sim::Cluster;
use oleaph_storage::{End, Span};
use openraft_rt_sim::SimRuntime;

use crate::graph::{HERE, MIDDLE, cluster, slot};
use crate::moved::hand_over;

mod derived;
mod joined;
mod led;
mod sought;
mod transaction;

/// The rows that `text` comes to.
pub(crate) async fn ask(cluster: &Cluster, text: &str) -> Vec<Vec<Value>> {
    let answer = Queries::new(cluster)
        .gql(HERE, text, &BTreeMap::new())
        .await;
    answer
        .unwrap_or_else(|error| panic!("{text}: {error}"))
        .rows()
        .to_vec()
}

/// Has `text`, which returns nothing, change the graph.
pub(crate) async fn change(cluster: &Cluster, text: &str) {
    assert!(ask(cluster, text).await.is_empty(), "{text}");
}

/// A row of `numbers`.
fn numbers<const N: usize>(numbers: [i64; N]) -> [Vec<Value>; 1] {
    [numbers.map(Value::Int64).to_vec()]
}

/// A row of `text`.
fn text(text: &str) -> [Vec<Value>; 1] {
    [vec![Value::Text(text.to_owned())]]
}

#[test]
fn one_who_may_only_read_changes_nothing() {
    SimRuntime::with_seed(22).block_on(async {
        let cluster = cluster(22).await;
        change(&cluster, "INSERT (:Person {name: 'Ann'})").await;
        let queries = Queries::new(&cluster);
        let none = BTreeMap::new();
        for text in [
            "INSERT (:Person)",
            "MATCH (n:Person) SET n.name = 'Bob'",
            "MATCH (n:Person) DELETE n",
            "MATCH (n:Person) RETURN n NEXT DETACH DELETE n RETURN 1 AS one",
        ] {
            let answer = queries.read(HERE, Text::gql(text), &none).await;
            let refused = matches!(answer, Err(Unanswered::Unfit(Unfit::Refused(_))));
            assert!(refused, "{text}: {answer:?}");
        }
        let names = "MATCH (n) RETURN n.name AS name";
        let answer = queries.read(HERE, Text::gql(names), &none).await.unwrap();
        assert_eq!(answer.rows(), text("Ann"));
    });
}

#[test]
fn a_graph_is_written_and_read_in_gql() {
    SimRuntime::with_seed(21).block_on(async {
        let cluster = cluster(21).await;
        let made = ask(
            &cluster,
            "INSERT (a:Person {name: 'Ann', age: 30})-[:KNOWS]->(b:Person {name: 'Bob'}), \
             (b)-[:KNOWS]->(c:Person&Late {name: 'Cy'}) RETURN a, c.name AS name",
        )
        .await;
        let ann = ask(&cluster, "MATCH (a {name: 'Ann'}) RETURN a, 'Cy' AS name").await;
        assert_eq!(made, ann, "as it was returned");
        let known = "MATCH (a {name: 'Ann'})-[:KNOWS]->(b)-[:KNOWS]->(c) RETURN c.name AS name";
        assert_eq!(ask(&cluster, known).await, text("Cy"));

        change(
            &cluster,
            "MATCH (n:Person) SET n.age = 7, n:Seen REMOVE n:Late",
        )
        .await;
        let seen = "MATCH (n:Seen) RETURN sum(n.age) AS age, count(*) AS n";
        assert_eq!(ask(&cluster, seen).await, numbers([21, 3]));
        assert!(ask(&cluster, "MATCH (n:Late) RETURN n").await.is_empty());

        change(
            &cluster,
            "MATCH (a {name: 'Ann'})-[e:KNOWS]->(b) DELETE e INSERT (b)-[:LIKES]->(a)",
        )
        .await;
        let likes = "MATCH (b)-[:LIKES]->(a) RETURN b.name || a.name AS both";
        assert_eq!(ask(&cluster, likes).await, text("BobAnn"));
        assert!(ask(&cluster, known).await.is_empty(), "it went");

        change(&cluster, "MATCH (n) WHERE n.name <> 'Ann' DETACH DELETE n").await;
        let left = "MATCH (n) RETURN n.name AS name";
        assert_eq!(ask(&cluster, left).await, text("Ann"));
        assert!(ask(&cluster, "MATCH ()-[e]->() RETURN e").await.is_empty());
    });
}

/// How many records of edges lie beside the nodes, on both shards.
async fn records(cluster: &Cluster) -> usize {
    let of_edge = |key: &[u8]| matches!(key, [0xFF, 0xFE, _, _, _, _, b'E', ..]);
    let mut count = 0;
    for (start, end) in [
        (Vec::new(), End::Before(slot(MIDDLE))),
        (slot(MIDDLE), End::Unbounded),
    ] {
        let span = Span::new(start, end).unwrap();
        let held = Direct::new(cluster).range(HERE, &span).await.unwrap();
        count += held.iter().filter(|(key, _)| of_edge(key)).count();
    }
    count
}

#[test]
fn an_edge_keeps_its_properties_beside_the_node_it_leaves() {
    SimRuntime::with_seed(22).block_on(async {
        let cluster = cluster(22).await;
        change(
            &cluster,
            "INSERT (a:Person {name: 'Ann'})-[:KNOWS {since: 1, how: 'work'}]->(b:Person {name: 'Bob'}), \
             (a)-[:KNOWS {since: 2}]->(b), (a)-[:KNOWS]->(b), (b)-[:KNOWS {since: 4}]->(a)",
        )
        .await;
        assert_eq!(records(&cluster).await, 3);
        let sums = "MATCH (a {name: 'Ann'})-[e:KNOWS]->(b) RETURN sum(e.since) AS all, count(*) AS n";
        assert_eq!(ask(&cluster, sums).await, numbers([3, 3]));
        let back = "MATCH (b {name: 'Bob'})<-[e:KNOWS {since: 1}]-(a) RETURN e.how || a.name AS how";
        assert_eq!(ask(&cluster, back).await, text("workAnn"));
        let path = "MATCH (a {name: 'Ann'})-[k:KNOWS]->{2}(b) \
                    RETURN MAX(SUM(k.since)) AS most, MIN(SUM(k.since)) AS least";
        assert_eq!(ask(&cluster, path).await, numbers([6, 4]));

        // The one without properties gets some, and one of those with some
        // gets others.
        let set = "MATCH (a {name: 'Ann'})-[e:KNOWS]->(b) FILTER e.since IS NULL SET e.since = 10";
        change(&cluster, set).await;
        assert_eq!(ask(&cluster, sums).await, numbers([13, 3]));
        assert_eq!(records(&cluster).await, 4);
        change(&cluster, "MATCH ()-[e {since: 2}]->() SET e.since = 20").await;
        assert_eq!(ask(&cluster, sums).await, numbers([31, 3]));
        assert_eq!(records(&cluster).await, 4);

        change(&cluster, "MATCH ()-[e {since: 1}]->() DELETE e").await;
        assert_eq!(ask(&cluster, sums).await, numbers([30, 2]));
        assert_eq!(records(&cluster).await, 3);
        change(&cluster, "MATCH (n {name: 'Bob'}) DETACH DELETE n").await;
        assert_eq!(ask(&cluster, sums).await[0][1], Value::Int64(0));
        assert_eq!(records(&cluster).await, 0, "they go with the edges");
    });
}

/// Each of some queries at once counts the nodes and adds one with the count:
/// it reads which nodes there are, and none that it writes over.
fn count_up(seed: u64) {
    const EACH: usize = 4;
    SimRuntime::with_seed(seed).block_on(async {
        let cluster = cluster(seed).await;
        let counting = |_: usize| async {
            for _ in 0..EACH {
                let text = "MATCH (t:Tick) RETURN count(*) AS n NEXT INSERT (:Tick {n: n})";
                change(&cluster, text).await;
            }
        };
        let _done = join_all((0..3).map(counting)).await;
        let ticks = ask(&cluster, "MATCH (t:Tick) RETURN t.n AS n ORDER BY n").await;
        let wanted = (0..12).map(|n| vec![Value::Int64(n)]);
        assert_eq!(ticks, wanted.collect::<Vec<_>>(), "seed {seed}");
    });
}

#[test]
fn queries_at_once_come_out_as_one_after_another() {
    (22..25).for_each(count_up);
}

/// Makes a row of words one after another, as `who`, where they are not there
/// yet, and counts itself at the edges between them.
async fn merge_words(cluster: &Cluster, who: i64) {
    for n in 0..4 {
        let text = format!(
            "MERGE (a:Word {{n: {n}}}) ON CREATE SET a.by = {who} \
             MERGE (b:Word {{n: {}}}) \
             MERGE (a)-[e:NEXT]->(b) \
             ON CREATE SET e.times = 1 ON MATCH SET e.times = e.times + 1",
            n + 1
        );
        change(cluster, &text).await;
    }
}

/// Some queries at once make the same nodes and edges once, and count each,
/// `beside` another query.
fn merge_at_once(seed: u64, beside: &str) {
    SimRuntime::with_seed(seed).block_on(async {
        let cluster = cluster(seed).await;
        let merging = join_all((0..3).map(|who| merge_words(&cluster, who)));
        let _done = join(merging, change(&cluster, beside)).await;
        let words = "MATCH (w:Word) RETURN count(*) AS all, count(DISTINCT w.n) AS words";
        assert_eq!(ask(&cluster, words).await, numbers([5, 5]), "seed {seed}");
        let next = "MATCH ()-[e:NEXT]->() RETURN count(*) AS all, sum(e.times) AS times";
        assert_eq!(ask(&cluster, next).await, numbers([4, 12]), "seed {seed}");
    });
}

#[test]
fn what_queries_at_once_merge_is_made_once() {
    for seed in 41..44 {
        merge_at_once(seed, "MATCH (w:Word) RETURN w");
    }
}

#[test]
fn what_queries_at_once_merge_is_made_once_with_a_constraint_too() {
    for seed in 46..49 {
        let only = "CREATE CONSTRAINT words FOR (w:Word) REQUIRE w.n IS UNIQUE";
        merge_at_once(seed, only);
    }
}

/// Some queries at once add to one row what is there of it, or add the row.
fn upsert_at_once(seed: u64) {
    SimRuntime::with_seed(seed).block_on(async {
        let cluster = cluster(seed).await;
        change(
            &cluster,
            "CREATE CONSTRAINT words FOR (w:Word) REQUIRE w.n IS UNIQUE",
        )
        .await;
        let adding = |_: usize| async {
            for n in 0..4 {
                let text = format!(
                    "INSERT (w:Word {{n: {n}, times: 1}}) \
                     ON CONFLICT (n) DO UPDATE SET w.times = w.times + 1"
                );
                change(&cluster, &text).await;
                let new = format!("INSERT (:Word {{n: {}}}) ON CONFLICT DO NOTHING", n + 10);
                change(&cluster, &new).await;
            }
        };
        let _done = join_all((0..3).map(adding)).await;
        let words = "MATCH (w:Word) RETURN count(*) AS all, sum(w.times) AS times";
        assert_eq!(ask(&cluster, words).await, numbers([8, 12]), "seed {seed}");
    });
}

//= docs/tables.md#insert-or-update
//# Rows written at the same time neither repeat nor fail.
#[test]
fn what_queries_at_once_insert_conflicts_with_what_the_others_did() {
    (51..54).for_each(upsert_at_once);
}

#[test]
fn several_queries_are_one_transaction() {
    SimRuntime::with_seed(45).block_on(async {
        let cluster = cluster(45).await;
        let queries = Queries::new(&cluster);
        let nothing = BTreeMap::new();
        let ann = BTreeMap::from([("name".to_owned(), Value::Text("Ann".to_owned()))]);
        let asked = [
            (Text::gql("INSERT (n:Person {name: $name}) RETURN n"), &ann),
            (Text::gql("MATCH (n:Person) SET n.age = 7"), &nothing),
            (Text::gql("MATCH (n:Person) RETURN n.age AS age"), &nothing),
        ];
        let answers = queries.all(HERE, &asked).await.unwrap();
        assert_eq!(answers[2].rows(), numbers([7]));
        assert!(answers[1].rows().is_empty());
        let id = |rows: &[Vec<Value>]| {
            let Value::Record(node) = &rows[0][0] else {
                panic!("a node: {rows:?}")
            };
            node[0].clone()
        };
        let now = ask(&cluster, "MATCH (n:Person) RETURN n").await;
        assert_eq!(id(answers[0].rows()), id(&now), "it has its place");

        let failing = [
            (Text::gql("MATCH (n:Person) DELETE n"), &nothing),
            (Text::gql("INSERT (:City {of: 1 / 0})"), &nothing),
        ];
        let failed = queries.all(HERE, &failing).await;
        assert!(matches!(failed, Err(Unanswered::Broken(_))));
        let left = "MATCH (n) RETURN count(*) AS n";
        assert_eq!(ask(&cluster, left).await, numbers([1]), "nothing went");
        assert_eq!(queries.all(HERE, &[]).await.unwrap(), []);
    });
}

/// How often each node of the ring passes units on.
const STEPS: i64 = 8;

/// Takes a unit from the node `from` of the ring and gives its next two,
/// again and again.
async fn pass(cluster: &Cluster, from: i64) {
    for _ in 0..STEPS {
        let passing = format!(
            "MATCH (a:Ring {{n: {from}}})-[e:NEXT]->(b)-[f:NEXT]->(a) SET a.x = a.x - 1, b.x = b.x + 2, e.x = e.x + 1, f.x = f.x + 1"
        );
        change(cluster, &passing).await;
    }
}

/// Units go around a ring as partitions change hands.
fn pass_around(seed: u64) {
    SimRuntime::with_seed(seed).block_on(async {
        let cluster = cluster(seed).await;
        change(
            &cluster,
            "INSERT (a:Ring {n: 0, x: 0})-[:NEXT {x: 0}]->(b:Ring {n: 1, x: 0}), \
             (b)-[:NEXT {x: 0}]->(a)",
        )
        .await;
        let passing = |from: i64| pass(&cluster, from);
        let moving = async {
            for vgp in [1, 9, 1] {
                hand_over(&cluster, vgp).await;
            }
        };
        let (_done, ()) = join(join_all([0, 1].map(passing)), moving).await;
        let all = "MATCH (r:Ring) RETURN sum(r.x) AS all, max(r.x) AS most";
        assert_eq!(
            ask(&cluster, all).await,
            numbers([2 * STEPS, STEPS]),
            "seed {seed}"
        );
        let edges = "MATCH ()-[e:NEXT]->() RETURN min(e.x) AS least, max(e.x) AS most";
        assert_eq!(
            ask(&cluster, edges).await,
            numbers([2 * STEPS; 2]),
            "seed {seed}"
        );
    });
}

#[test]
fn no_change_is_lost_among_others() {
    (31..34).for_each(pass_around);
}
