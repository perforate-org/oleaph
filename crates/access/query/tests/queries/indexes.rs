//! Indexes that come and go while queries change the graph.

use std::collections::BTreeMap;
use std::sync::Arc;

use futures_util::future::{join, join_all};
use oleaph_client::Direct;
use oleaph_data::{Worded, WordedAs};
use oleaph_graph::{GlobalVertexId, Vgp};
use oleaph_query::{
    Broken, Catalogs, Error, Known, Queries, Room, Text, Unanswered, Unindexed, Value,
};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_sim::Cluster;
use oleaph_storage::{End, Span};
use openraft_rt_sim::SimRuntime;

use crate::edits::{ask, change};
use crate::graph::{HERE, MIDDLE, cluster, name, slot};

const MAKE: &str = "CREATE INDEX ages FOR (n:Person) ON (n.age)";
const DROP: &str = "DROP INDEX ages";
const ONLY: &str = "CREATE CONSTRAINT names FOR (n:Person) REQUIRE n.name IS UNIQUE";

/// Every entry of an index of all that there is, in order.
async fn entries(cluster: &Cluster) -> Vec<(Vec<u8>, Vec<u8>)> {
    range(cluster, b"\xFF\xFFX", b"\xFF\xFFY").await
}

async fn range(cluster: &Cluster, from: &[u8], to: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
    let span = Span::new(from.to_vec(), End::Before(to.to_vec())).unwrap();
    Direct::new(cluster).range(HERE, &span).await.unwrap()
}

/// Every entry that lies beside a vertex.
async fn entries_beside(cluster: &Cluster) -> Vec<(Vec<u8>, Vec<u8>)> {
    all_beside(cluster, b'X').await
}

/// All of what lies beside a vertex that is of `kind`.
async fn all_beside(cluster: &Cluster, kind: u8) -> Vec<(Vec<u8>, Vec<u8>)> {
    // Each half is of one of the two shards.
    let middle = slot(MIDDLE);
    let mut all = range(cluster, b"\xFF\xFE", &middle).await;
    all.extend(range(cluster, &middle, b"\xFF\xFF").await);
    all.retain(|(key, _)| key.get(6) == Some(&kind));
    all
}

/// Asserts that the index `of` tells of each person with a `property` once
/// and of nobody else, in the order of what they have.
async fn assert_whole(cluster: &Cluster, of: &str, property: &str, why: &str) {
    let catalog = Catalogs::new(cluster).read(HERE).await.unwrap();
    let (_, index) = catalog.indexes().named(&name(of)).unwrap();
    let entries = entries(cluster).await;
    let entries = entries.iter();
    let told: Vec<_> = entries
        .map(|(key, value)| Value::Uint64(index.vertex(key, value).unwrap().to_bits()))
        .collect();
    let text = format!(
        "MATCH (n:Person) WHERE n.{property} IS NOT NULL \
         RETURN ELEMENT_ID(n) AS id, n.{property} AS has ORDER BY has, id"
    );
    let wanted = ask(cluster, &text).await;
    let wanted: Vec<_> = wanted.into_iter().map(|row| row[0].clone()).collect();
    assert_eq!(told, wanted, "{why}");
}

/// Asserts that the index `of` has `entries`, one of each of the edges that
/// people are tied by of which `is` is true, with their ends.
async fn assert_edges(
    cluster: &Cluster,
    (of, is): (&str, &str),
    entries: impl IntoIterator<Item = (Vec<u8>, Vec<u8>)>,
    why: &str,
) {
    let catalog = Catalogs::new(cluster).read(HERE).await.unwrap();
    let (_, index) = catalog.indexes().named(&name(of)).unwrap();
    let told = entries.into_iter().map(|(key, value)| {
        let ends = index.edge(&key, &value).unwrap().ends;
        [ends.from(), ends.to()].map(|end| Value::Uint64(end.to_bits()))
    });
    let mut told: Vec<_> = told.collect();
    let text =
        format!("MATCH (a)-[e:TIED]->(b) WHERE {is} RETURN ELEMENT_ID(a) AS a, ELEMENT_ID(b) AS b");
    let rows = ask(cluster, &text).await.into_iter();
    let mut wanted: Vec<_> = rows.map(|row| [row[0].clone(), row[1].clone()]).collect();
    let in_order = |ends: &[Value; 2]| format!("{ends:?}");
    told.sort_by_key(in_order);
    wanted.sort_by_key(in_order);
    assert_eq!(told, wanted, "{why}");
}

/// Asserts that the index `since` tells of each edge with a time once.
async fn assert_tied(cluster: &Cluster, why: &str) {
    let of = ("since", "e.at IS NOT NULL");
    assert_edges(cluster, of, entries(cluster).await, why).await;
}

/// As [`assert_tied`], of each edge with a `turn` once beside the vertex it
/// leaves, and once beside the one it comes to.
async fn assert_tied_beside(cluster: &Cluster, why: &str) {
    let all = entries_beside(cluster).await;
    let catalog = Catalogs::new(cluster).read(HERE).await.unwrap();
    for of in ["leaving", "coming"] {
        let (id, _) = catalog.indexes().named(&name(of)).unwrap();
        let number = id.to_string().parse::<u32>().unwrap().to_be_bytes();
        let own = all.iter().filter(|(key, _)| key[7..11] == number).cloned();
        assert_edges(cluster, (of, "e.turn IS NOT NULL"), own, why).await;
    }
}

/// Asserts that the index of words tells of each person with a text for a
/// `name` once, beside them.
async fn assert_worded(cluster: &Cluster, why: &str) {
    let catalog = Catalogs::new(cluster).read(HERE).await.unwrap();
    let (id, _) = catalog.indexes().named(&name("words")).unwrap();
    let property = catalog.property(&name("name")).unwrap();
    let told = all_beside(cluster, b'W').await.into_iter();
    let told = told.map(|(key, value)| {
        let worded = Worded::told_by(&key).unwrap();
        assert_eq!(
            (worded.index, WordedAs::from_bytes(&value).unwrap().property),
            (id.get(), property),
            "{why}"
        );
        let node = lara_graph::NodeId::new(worded.node.index());
        let partition = Vgp::new(worded.node.partition());
        Value::Uint64(GlobalVertexId::new(partition, node).to_bits())
    });
    let text = "MATCH (n:Person) RETURN ELEMENT_ID(n) AS id, n.name ORDER BY id";
    let mut wanted = ask(cluster, text).await;
    wanted.retain(|row| matches!(row[1], Value::Text(_)));
    let wanted = wanted.into_iter();
    let wanted: Vec<_> = wanted.map(|row| row[0].clone()).collect();
    assert_eq!(told.collect::<Vec<_>>(), wanted, "{why}");
}

fn failed(answer: Result<oleaph_query::Answer, Unanswered>) -> Unanswered {
    answer.unwrap_err()
}

#[test]
fn an_index_of_words_says_beside_each_vertex_that_it_has_a_text() {
    SimRuntime::with_seed(73).block_on(async {
        let cluster = cluster(73).await;
        change(
            &cluster,
            "INSERT (:Person {id: 1, name: 'Ann Lee'}), (:Person {id: 2, name: 'Bob'}), (:Person {id: 3, name: 7}), \
             (:City {name: 'Rome'})",
        )
        .await;
        change(
            &cluster,
            "CREATE TEXT INDEX words FOR (n:Person) ON (n.name)",
        )
        .await;
        assert_eq!(all_beside(&cluster, b'W').await.len(), 2);
        assert_worded(&cluster, "what was there").await;
        for text in [
            "INSERT (:Person {id: 4, name: 'Di'})",
            "MATCH (n:Person) WHERE n.id = 2 SET n.name = 'Bob Ray'",
            "MATCH (n:Person) WHERE n.id = 3 SET n.name = 'Seven'",
            "MATCH (n:City) SET n:Person",
            "MATCH (n:Person) WHERE n.id = 1 REMOVE n:Person",
            "MATCH (n:Person) WHERE n.id = 4 DETACH DELETE n",
        ] {
            change(&cluster, text).await;
            assert_worded(&cluster, text).await;
        }
        let queries = Queries::new(&cluster);
        for text in [
            "MATCH (n:Person) RETURN text_score(n.name, 'bob') AS score",
            "MATCH (n:Person) WHERE text_score(n.name, 'bob') > 0 SET n.id = 9",
        ] {
            let error = failed(queries.gql(HERE, text, &BTreeMap::new()).await);
            assert!(
                matches!(error, Unanswered::Broken(Broken::Unread(_))),
                "no node here has its words: {error:?}"
            );
        }
        change(&cluster, "DROP TEXT INDEX words").await;
        assert_eq!(all_beside(&cluster, b'W').await, []);
        change(&cluster, "INSERT (:Person {name: 'Eve'})").await;
        assert_eq!(all_beside(&cluster, b'W').await, []);
    });
}

#[test]
fn an_index_holds_what_was_there_and_what_comes() {
    SimRuntime::with_seed(71).block_on(async {
        let cluster = cluster(71).await;
        change(
            &cluster,
            "INSERT (:Person {name: 'Ann', age: 30}), (:Person {name: 'Bob', age: 7}), \
             (:Person {name: 'Cy'}), (:City {name: 'Rome', age: 2700})",
        )
        .await;
        change(&cluster, MAKE).await;
        assert_eq!(entries(&cluster).await.len(), 2);
        assert_whole(&cluster, "ages", "age", "what was there").await;
        for text in [
            "INSERT (:Person {name: 'Di', age: 8})",
            "MATCH (n:Person) WHERE n.name = 'Cy' SET n.age = 9",
            "MATCH (n:Person) WHERE n.name = 'Ann' REMOVE n:Person",
            "MATCH (n:City) SET n:Person",
            "MATCH (n:Person) WHERE n.name = 'Di' DETACH DELETE n",
            "MATCH (n:Person) WHERE n.name = 'Bob' REMOVE n.age",
        ] {
            change(&cluster, text).await;
            assert_whole(&cluster, "ages", "age", text).await;
        }
        change(&cluster, DROP).await;
        assert_eq!(entries(&cluster).await, []);
        change(&cluster, "INSERT (:Person {name: 'Eve', age: 1})").await;
        assert_eq!(entries(&cluster).await, []);
        let catalog = Catalogs::new(&cluster).read(HERE).await.unwrap();
        assert_eq!(catalog.indexes().iter().count(), 0);
    });
}

//= docs/protection.md#memory-for-requests
//# What there is room for goes on at once, and the rest after it.
#[test]
fn large_rows_are_gone_through_with_as_many_at_once_as_there_is_room_for() {
    SimRuntime::with_seed(91).block_on(async {
        let cluster = cluster(91).await;
        let none = BTreeMap::new();
        let long = Value::Text("x".repeat(100_000));
        let long = BTreeMap::from([("long".to_owned(), long)]);
        let within = async |room: usize, text: &str| {
            let queries = Queries::new(&cluster).in_room(Room::for_most(room));
            queries.ask(HERE, Text::sql(text), &none).await.map(drop)
        };
        within(1 << 20, "CREATE TABLE big (k INT PRIMARY KEY, long TEXT)").await.unwrap();
        for first in [1, 21] {
            let text = format!("INSERT INTO big SELECT i, $long FROM generate_series({first}, {first} + 19) AS t(i)");
            let _made = Queries::new(&cluster).ask(HERE, Text::sql(&text), &long).await.unwrap();
        }
        // Not two of these rows fit beside each other.
        let column = "ALTER TABLE big ADD COLUMN new INT NOT NULL DEFAULT 7";
        within(1 << 16, column).await.unwrap();
        within(1 << 16, "CREATE INDEX news ON big (new)").await.unwrap();
        let count = "SELECT count(*) AS all FROM big WHERE new = 7";
        let count = Queries::new(&cluster).ask(HERE, Text::sql(count), &none).await;
        assert_eq!(count.unwrap().rows(), [[Value::Int64(40)]], "each of them");
    });
}

const TIES: &str = "CREATE INDEX since FOR ()-[e:TIED]->() ON (e.at)";

#[test]
fn an_index_of_edges_holds_what_was_there_and_what_comes() {
    SimRuntime::with_seed(79).block_on(async {
        let cluster = cluster(79).await;
        change(
            &cluster,
            "INSERT (a:Person {name: 'Ann'})-[:TIED {at: 1}]->(b:Person {name: 'Bob'}), \
             (b)-[:TIED {at: 2}]->(a), (b)-[:TIED]->(c:Person {name: 'Cy'}), \
             (a)-[:OTHER {at: 1}]->(c)",
        )
        .await;
        change(&cluster, TIES).await;
        assert_eq!(entries(&cluster).await.len(), 2);
        assert_tied(&cluster, "what was there").await;
        for text in [
            "MATCH (a:Person {name: 'Ann'}) INSERT (a)-[:TIED {at: 2}]->(:Person {name: 'Di'})",
            "MATCH ()-[e:TIED]->(:Person {name: 'Cy'}) SET e.at = 7",
            "MATCH ()-[e:TIED]->() WHERE e.at = 1 SET e.at = 3",
            "MATCH ()-[e:TIED]->(:Person {name: 'Cy'}) REMOVE e.at",
            "MATCH ()-[e:TIED {at: 3}]->() DELETE e",
            "MATCH (n:Person {name: 'Bob'}) DETACH DELETE n",
        ] {
            change(&cluster, text).await;
            assert_tied(&cluster, text).await;
        }
        let ends = ask(
            &cluster,
            "MATCH (a)-[e:TIED]->(b) WHERE e.at = 2 RETURN a.name, b.name",
        );
        let named = ["Ann", "Di"].map(|name| Value::Text(name.to_owned()));
        assert_eq!(ends.await, [named]);
        change(&cluster, "DROP INDEX since").await;
        assert_eq!(entries(&cluster).await, []);
    });
}

const BESIDE: [&str; 2] = [
    "CREATE INDEX leaving FOR (n)-[e:TIED]->() ON (n, e.at)",
    "CREATE INDEX coming FOR (n)<-[e:TIED]-() ON (n, e.at)",
];

#[test]
fn an_index_beside_the_vertices_holds_what_was_there_and_what_comes() {
    SimRuntime::with_seed(83).block_on(async {
        let cluster = cluster(83).await;
        change(
            &cluster,
            "INSERT (a:Person {name: 'Ann'})-[:TIED {at: 1, turn: 0}]->(b:Person {name: 'Bob'}), \
             (b)-[:TIED {turn: 0}]->(a), (b)-[:TIED]->(c:Person {name: 'Cy'}), \
             (a)-[:TIED {at: 4, turn: 0}]->(a), (a)-[:OTHER {at: 1}]->(c)",
        )
        .await;
        for text in BESIDE {
            change(&cluster, text).await;
        }
        assert_eq!(entries_beside(&cluster).await.len(), 6);
        assert_tied_beside(&cluster, "what was there").await;
        for text in [
            "MATCH (a:Person {name: 'Ann'}) \
             INSERT (a)-[:TIED {at: 2, turn: 1}]->(:Person {name: 'Di'})",
            "MATCH ()-[e:TIED]->(:Person {name: 'Cy'}) SET e.at = 7, e.turn = 1",
            "MATCH ()-[e:TIED]->() WHERE e.at = 1 SET e.at = 3",
            "MATCH ()-[e:TIED]->(:Person {name: 'Cy'}) REMOVE e.at",
            "MATCH ()-[e:TIED {at: 3}]->() DELETE e",
            "MATCH (n:Person {name: 'Bob'}) DETACH DELETE n",
        ] {
            change(&cluster, text).await;
            assert_tied_beside(&cluster, text).await;
        }
        assert_eq!(
            entries_beside(&cluster).await.len(),
            4,
            "two edges are left"
        );
        // One that has nothing any more is told of without a value.
        change(
            &cluster,
            "MATCH ()-[e:TIED {at: 4}]->() REMOVE e.at, e.turn",
        )
        .await;
        for (pattern, wanted) in [
            ("(n)-[e:TIED]->(m)", vec!["Ann", "Di"]),
            ("(m)-[e:TIED]->(n)", vec!["Ann"]),
        ] {
            let text = format!(
                "MATCH (n:Person {{name: 'Ann'}}) MATCH {pattern} \
                 RETURN m.name ORDER BY e.at NULLS FIRST LIMIT 2"
            );
            let named = wanted
                .iter()
                .map(|name| vec![Value::Text((*name).to_owned())]);
            assert_eq!(ask(&cluster, &text).await, named.collect::<Vec<_>>());
        }
        for text in ["DROP INDEX leaving", "DROP INDEX coming"] {
            change(&cluster, text).await;
        }
        assert_eq!(entries_beside(&cluster).await, []);
    });
}

#[test]
fn an_index_goes_whole_from_beside_a_vertex_of_many_edges() {
    SimRuntime::with_seed(85).block_on(async {
        let cluster = cluster(85).await;
        let all: Vec<_> = (0..1100).collect();
        let tie = format!("MATCH (a:Person) FOR i IN {all:?} INSERT (a)-[:TIED {{at: i}}]->(a)");
        for text in ["INSERT (:Person {name: 'Ann'})", BESIDE[0], &tie] {
            change(&cluster, text).await;
        }
        assert_eq!(entries_beside(&cluster).await.len(), 1100);
        change(&cluster, "DROP INDEX leaving").await;
        let left = entries_beside(&cluster).await.len();
        assert_eq!(left, 0, "it goes in more than one part");
    });
}

#[test]
fn an_index_beside_the_vertices_is_made_and_dropped_while_others_write() {
    SimRuntime::with_seed(84).block_on(async {
        let cluster = cluster(84).await;
        let busy = |some: std::ops::Range<usize>| join_all(some.map(|who| tying(&cluster, who)));
        let made = join_all(BESIDE.map(|text| change(&cluster, text)));
        let _made = join(busy(0..2), made).await;
        assert_tied_beside(&cluster, "they were made meanwhile").await;
        let dropped = ["DROP INDEX leaving", "DROP INDEX coming"];
        let dropped = join_all(dropped.map(|text| change(&cluster, text)));
        let _dropped = join(busy(2..4), dropped).await;
        assert_eq!(entries_beside(&cluster).await, [], "they went meanwhile");
    });
}

/// Changes ties between those called `who`, by names that no other knows of.
async fn tying(cluster: &Cluster, who: usize) {
    let queries = Queries::knowing(cluster, Arc::new(Known::nothing()));
    let none = BTreeMap::new();
    for turn in 0..8 {
        let at = (turn * 7 + who) % 5;
        for text in [
            format!(
                "INSERT (:Person {{name: '{who}'}})-[:TIED {{at: {at}, turn: {turn}}}]->\
                 (:Person {{name: '{who}'}})"
            ),
            format!(
                "MATCH (:Person {{name: '{who}'}})-[e:TIED]->() WHERE e.at > 2 SET e.at = {turn}"
            ),
            format!("MATCH (:Person {{name: '{who}'}})-[e:TIED {{at: {at}}}]->() DELETE e"),
        ] {
            let answer = queries.gql(HERE, &text, &none).await;
            assert!(answer.is_ok(), "{text}: {answer:?}");
        }
    }
}

#[test]
fn an_index_of_edges_is_made_while_others_write() {
    for seed in 80..82 {
        SimRuntime::with_seed(seed).block_on(async {
            let cluster = cluster(seed).await;
            change(
                &cluster,
                "INSERT (:Person {name: 'Ann'})-[:TIED {at: 3}]->(:Person {name: 'Bob'})",
            )
            .await;
            let busy = join_all((0..3).map(|who| tying(&cluster, who)));
            let _made = join(busy, change(&cluster, TIES)).await;
            assert_tied(&cluster, "it was made meanwhile").await;
        });
    }
}

/// Changes people, as `who`, by names that no other knows of.
async fn busy(cluster: &Cluster, who: usize) {
    let known = Arc::new(Known::nothing());
    let queries = Queries::knowing(cluster, known);
    let none = BTreeMap::new();
    for turn in 0..12 {
        let is = format!("{{name: '{who}-{turn}', age: {}}}", (turn * 7 + who) % 5);
        let before = turn - turn % 3;
        for text in [
            format!("INSERT (:Person {is})"),
            format!("MATCH (n:Person {{name: '{who}-{before}'}}) SET n.age = {turn}"),
            format!("MATCH (n:Person {{name: '{who}-{before}'}}) FILTER n.age > 7 DELETE n"),
        ] {
            let answer = queries.gql(HERE, &text, &none).await;
            assert!(answer.is_ok(), "{text}: {answer:?}");
        }
    }
}

/// Asks for Ann by her age, however the indexes stand.
async fn sought(cluster: &Cluster) {
    let queries = Queries::knowing(cluster, Arc::new(Known::nothing()));
    let none = BTreeMap::new();
    let text = "MATCH (n:Person) WHERE n.age = 3 AND n.name = 'Ann' RETURN n.name";
    for turn in 0..40 {
        let answer = queries.gql(HERE, text, &none).await;
        let rows = answer.map(|answer| answer.rows().len());
        assert!(matches!(rows, Ok(1)), "turn {turn}: {rows:?}");
    }
}

fn made_while_busy(seed: u64) {
    SimRuntime::with_seed(seed).block_on(async {
        let cluster = cluster(seed).await;
        change(&cluster, "INSERT (:Person {name: 'Ann', age: 3})").await;
        let busy = |some: std::ops::Range<usize>| join_all(some.map(|who| busy(&cluster, who)));
        let made = join(busy(0..3), change(&cluster, MAKE));
        let _made = join(made, sought(&cluster)).await;
        assert_whole(&cluster, "ages", "age", "it was made meanwhile").await;
        let dropped = join(busy(3..6), change(&cluster, DROP));
        let _dropped = join(dropped, sought(&cluster)).await;
        assert_eq!(
            entries(&cluster).await,
            [],
            "seed {seed}: it went meanwhile"
        );
    });
}

//= docs/queries.md#indexes
//# Others read and write the graph meanwhile.
#[test]
fn an_index_is_made_and_dropped_while_others_write() {
    (72..74).for_each(made_while_busy);
}

#[test]
fn indexes_are_made_at_once() {
    SimRuntime::with_seed(78).block_on(async {
        let cluster = cluster(78).await;
        change(&cluster, "INSERT (:Person {name: 'Ann', age: 3})").await;
        let _both = join(change(&cluster, MAKE), change(&cluster, ONLY)).await;
        for by in ["n.name = 'Ann'", "n.age = 3"] {
            let text = format!("MATCH (n:Person) WHERE {by} RETURN n.age");
            assert_eq!(ask(&cluster, &text).await, [[Value::Int64(3)]], "{by}");
        }
        assert_eq!(entries(&cluster).await.len(), 2);
    });
}

#[test]
fn what_an_index_did_not_tell_of_is_not_there_when_a_change_commits() {
    SimRuntime::with_seed(76).block_on(async {
        let cluster = cluster(76).await;
        change(&cluster, "INSERT (:Person {name: 'Ann', age: 3})").await;
        change(&cluster, MAKE).await;
        // Each of them is to add the only one of that age.
        let text = "MATCH (n:Person) WHERE n.age > 4 AND n.age < 9 RETURN count(*) AS some \
                    NEXT FILTER some = 0 INSERT (:Person {age: 5})";
        let _all = join_all((0..5).map(|_| change(&cluster, text))).await;
        let there = ask(&cluster, "MATCH (n:Person) WHERE n.age = 5 RETURN n.age").await;
        assert_eq!(there, [[Value::Int64(5)]]);
    });
}

#[test]
fn whoever_meets_a_newer_index_goes_by_it_from_then_on() {
    SimRuntime::with_seed(77).block_on(async {
        let cluster = cluster(77).await;
        change(&cluster, "INSERT (:Person {name: 'Ann', age: 3})").await;
        let ids = ask(&cluster, "MATCH (n) RETURN ELEMENT_ID(n)").await;
        let Value::Uint64(id) = ids[0][0] else {
            panic!("{ids:?}")
        };
        let by_id = format!("MATCH (n) WHERE ELEMENT_ID(n) = {id} RETURN n.name");
        for text in [
            by_id.as_str(),
            "MATCH (n:Person) WHERE n.age = 3 RETURN n.name",
            "MATCH (n:Person) WHERE n.age = 3 SET n.name = 'Bo'",
        ] {
            let known = Arc::new(Known::nothing());
            let queries = Queries::knowing(&cluster, Arc::clone(&known));
            let none = BTreeMap::new();
            let is_known = async || {
                let _answer = queries.gql(HERE, text, &none).await.unwrap();
                format!("{known:?}").contains("ages")
            };
            assert!(!is_known().await, "there is none");
            change(&cluster, MAKE).await;
            assert!(is_known().await, "{text}");
            change(&cluster, DROP).await;
            assert!(!is_known().await, "it is gone: {text}");
        }
    });
}

//= docs/queries.md#indexes
//# With a uniqueness constraint, a statement that makes a second node with the
//# same value fails.
#[test]
fn a_value_that_only_one_may_have_is_given_once() {
    SimRuntime::with_seed(75).block_on(async {
        let cluster = cluster(75).await;
        let queries = Queries::new(&cluster);
        let none = BTreeMap::new();
        let taken = |error: Unanswered| {
            assert!(matches!(error, Unanswered::Taken(_)), "{error}");
        };
        change(
            &cluster,
            "INSERT (:Person {name: 'Ann'}), (:Person {name: 'Ann'})",
        )
        .await;
        taken(failed(queries.gql(HERE, ONLY, &none).await));
        assert_eq!(entries(&cluster).await, [], "nothing is left of it");

        change(&cluster, "MATCH (n:Person) DELETE n").await;
        change(&cluster, "INSERT (:Person {name: 'Ann'})").await;
        change(&cluster, ONLY).await;
        assert_whole(&cluster, "names", "name", "what was there").await;
        let again = "INSERT (:Person {name: 'Ann'})";
        taken(failed(queries.gql(HERE, again, &none).await));

        let bob = "INSERT (:Person {name: 'Bob'})";
        let at_once = join_all((0..3).map(|_| queries.gql(HERE, bob, &none))).await;
        let (made, refused): (Vec<_>, Vec<_>) = at_once.into_iter().partition(Result::is_ok);
        assert_eq!(made.len(), 1);
        for answer in refused {
            taken(failed(answer));
        }

        // Two give each other their names, and one leaves its own.
        let swap = "MATCH (a:Person {name: 'Ann'}), (b:Person {name: 'Bob'}) \
                    SET a.name = b.name, b.name = a.name";
        change(&cluster, swap).await;
        assert_whole(&cluster, "names", "name", "swapped").await;
        change(&cluster, "MATCH (n:Person {name: 'Bob'}) DELETE n").await;
        change(&cluster, bob).await;
        assert_whole(&cluster, "names", "name", "it was free").await;
    });
}

/// Datetimes from 1677 to 2262 lie in 8 bytes, and the others in 12.
#[test]
fn an_index_has_near_and_far_datetimes_in_the_order_of_time() {
    const TIMES: [&str; 7] = [
        "0001-01-01T00:00:00",
        "1677-09-21T00:12:43.145224191",
        "1677-09-21T00:12:43.145224192",
        "1969-12-31T23:59:59.999999999",
        "2262-04-11T23:47:16.854775807",
        "2262-04-11T23:47:16.854775808",
        "9999-12-31T23:59:59.999999999",
    ];
    SimRuntime::with_seed(77).block_on(async {
        let cluster = cluster(77).await;
        let make = "CREATE INDEX born FOR (n:Person) ON (n.born)";
        for (at, time) in TIMES.iter().enumerate().rev() {
            let text = format!("INSERT (:Person {{at: {at}, born: CAST('{time}' AS TIMESTAMP)}})");
            change(&cluster, &text).await;
            if at == 3 {
                change(&cluster, make).await;
            }
        }
        assert_whole(&cluster, "born", "born", "in the order of time").await;
        for (bound, time) in TIMES.iter().enumerate() {
            for (op, than) in [
                ("<", 0..bound),
                ("<=", 0..bound + 1),
                ("=", bound..bound + 1),
                (">=", bound..TIMES.len()),
                (">", bound + 1..TIMES.len()),
            ] {
                let text = format!(
                    "MATCH (n:Person) WHERE n.born {op} CAST('{time}' AS TIMESTAMP) \
                     RETURN n.at AS at ORDER BY n.born"
                );
                let told = ask(&cluster, &text).await;
                let wanted: Vec<_> = than
                    .map(|at| vec![Value::Int64(at.try_into().unwrap())])
                    .collect();
                assert_eq!(told, wanted, "{op} {time}");
            }
        }
    });
}

#[test]
fn a_change_with_nothing_to_do_says_so_or_holds() {
    SimRuntime::with_seed(76).block_on(async {
        let cluster = cluster(76).await;
        let queries = Queries::new(&cluster);
        let none = BTreeMap::new();
        change(&cluster, MAKE).await;
        let mut said = Vec::new();
        for text in [
            MAKE,
            "DROP INDEX other",
            // It is no constraint.
            "DROP CONSTRAINT ages",
        ] {
            let error = failed(queries.gql(HERE, text, &none).await);
            let Unanswered::Catalog(Error::Unindexed(error)) = error else {
                panic!("{text}: {error}")
            };
            said.push(error);
        }
        let [ages, other] = ["ages", "other"].map(name);
        let wanted = [
            Unindexed::Named(ages.clone()),
            Unindexed::Unknown(other),
            Unindexed::Unknown(ages),
        ];
        assert_eq!(said, wanted);
        for text in [
            "CREATE INDEX ages IF NOT EXISTS FOR (n:Person) ON (n.age)",
            "DROP INDEX other IF EXISTS",
            // One of the same is kept once.
            "CREATE INDEX other FOR (n:Person) ON (n.age)",
        ] {
            change(&cluster, text).await;
        }
        let read = queries.read(HERE, Text::gql(DROP), &none).await;
        assert!(matches!(read, Err(Unanswered::Unfit(_))), "{read:?}");
        let all = queries.all(HERE, &[(Text::gql(DROP), &none)]).await;
        assert!(matches!(all, Err(Unanswered::Unfit(_))), "{all:?}");
        let catalog = Catalogs::new(&cluster).read(HERE).await.unwrap();
        assert_eq!(catalog.indexes().iter().count(), 1);
    });
}
