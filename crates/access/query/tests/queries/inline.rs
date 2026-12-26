//! Columns of edges that are stored inline, of a graph on two shards: what a
//! client knows of the tables may be old, and edges alike may come at once.

use std::collections::BTreeMap;

use futures_util::future::join_all;
use oleaph_client::Snapshot;
use oleaph_query::{Queries, Text, Transaction, Value};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_sim::Cluster;
use openraft_rt_sim::SimRuntime;

use crate::graph::{HERE, cluster};

/// Runs `test` over a graph with two rows, between which edges may go.
fn over<F: Future<Output = ()>>(seed: u64, test: impl FnOnce(&'static Cluster) -> F) {
    SimRuntime::with_seed(seed).block_on(async {
        let cluster = Box::leak(Box::new(cluster(seed).await));
        let queries = Queries::new(&*cluster);
        for text in [
            "CREATE TABLE person (no INTEGER PRIMARY KEY)",
            "INSERT INTO person (no) VALUES (1), (2)",
            MET,
        ] {
            does(&queries, Text::sql(text)).await;
        }
        test(cluster).await;
    });
}

const MET: &str = "CREATE EDGE TABLE met (FROM person TO person, on_day DATE STORAGE INLINE)";

async fn asked(queries: &Queries<'_, Cluster>, text: Text) -> Vec<Vec<Value>> {
    let shown = text.as_str().to_owned();
    let answer = queries.ask(HERE, text, &BTreeMap::new()).await;
    let answer = answer.unwrap_or_else(|error| panic!("{shown}: {error}"));
    answer.rows().to_vec()
}

/// Has `text` done, which comes to no rows.
async fn does(queries: &Queries<'_, Cluster>, text: Text) {
    assert!(asked(queries, text).await.is_empty(), "nothing is asked");
}

/// Has the first meet the second on the day `day` of the year.
fn meet(day: u32) -> Text {
    Text::gql(format!(
        "MATCH (a:person {{no: 1}}), (b:person {{no: 2}}) \
         INSERT (a)-[:met {{on_day: CAST('2026-01-{day:02}' AS DATE)}}]->(b)"
    ))
}

/// How many edges there are, from either end.
async fn met(queries: &Queries<'_, Cluster>) -> [i64; 2] {
    let mut both = [0; 2];
    for (many, text) in both.iter_mut().zip([
        "MATCH (:person {no: 1})-[m:met]->() RETURN count(m)",
        "MATCH (:person {no: 2})<-[m:met]-() RETURN count(m)",
    ]) {
        let rows = asked(queries, Text::gql(text)).await;
        let [row] = rows.as_slice() else {
            panic!("{text}: {rows:?}");
        };
        let [Value::Int64(count)] = row.as_slice() else {
            panic!("{text}: {row:?}");
        };
        *many = *count;
    }
    both
}

#[test]
fn edges_alike_are_as_many_as_were_added() {
    over(401, async |cluster| {
        let clients: [_; 3] = std::array::from_fn(|_| Queries::new(cluster));
        let queries = Queries::new(cluster);
        does(&queries, meet(1)).await;
        assert_eq!(met(&queries).await, [1, 1]);
        does(&queries, meet(1)).await;
        assert_eq!(met(&queries).await, [2, 2]);
        // At once, some of a day that nobody has yet.
        let each = clients.iter().zip([1, 2, 2]);
        let _all = join_all(each.map(|(client, day)| does(client, meet(day)))).await;
        assert_eq!(met(&queries).await, [5, 5]);
        let mut transaction = Transaction::new(&queries, HERE);
        for day in [1, 3, 3] {
            let answer = transaction.ask(meet(day), &BTreeMap::new()).await;
            assert!(answer.unwrap().rows().is_empty());
        }
        transaction.commit().await.unwrap();
        assert_eq!(met(&queries).await, [8, 8]);
        let count = "MATCH ()-[m:met]->() RETURN CAST(m.on_day AS STRING) AS day, \
                    count(*) AS n ORDER BY day";
        let days = asked(&queries, Text::gql(count)).await;
        let many: Vec<_> = days.iter().map(|row| row[1].clone()).collect();
        assert_eq!(many, [4, 2, 2].map(Value::Int64), "{days:?}");
        // One of those alike goes, whichever way it is kept.
        let end = "MATCH (:person {no: 1})-[m:met]->() DELETE m";
        does(&queries, Text::gql(end)).await;
        assert_eq!(met(&queries).await, [0, 0]);
    });
}

#[test]
fn who_knew_another_table_finds_the_edges_of_this_one() {
    over(402, async |cluster| {
        let [reads, from, to, writes, sums, numbered, counts, forgets] =
            std::array::from_fn(|_| Queries::new(cluster));
        let first = asked(&reads, meet(1)).await;
        assert!(first.is_empty());
        for old in [
            &reads, &from, &to, &writes, &sums, &numbered, &counts, &forgets,
        ] {
            assert_eq!(met(old).await, [1, 1]);
        }
        let queries = Queries::new(cluster);
        let id = "MATCH (p:person {no: 1}) RETURN ELEMENT_ID(p)";
        let id = asked(&queries, Text::gql(id)).await.remove(0);
        let [Value::Uint64(id)] = *id else {
            panic!("{id:?} is no number");
        };
        for text in [
            "DELETE FROM met",
            "DROP TABLE met",
            "CREATE EDGE TABLE met (FROM person TO person, times SMALLINT STORAGE INLINE)",
            "INSERT INTO met (src, dst, times) VALUES (1, 2, 7)",
        ] {
            does(&queries, Text::sql(text)).await;
        }
        let times = "MATCH (:person {no: 1})-[m:met]->() RETURN m.times";
        assert_eq!(asked(&from, Text::gql(times)).await, [[Value::Int16(7)]]);
        // No index tells whoever has the number of the vertex.
        let its = format!("MATCH (p)-[m:met]->() WHERE ELEMENT_ID(p) = {id} RETURN m.times");
        assert_eq!(asked(&numbered, Text::gql(its)).await, [[Value::Int16(7)]]);
        // Nor does any name that is new to them tell whoever counts.
        let many = format!("MATCH (p)-[m:met]->() WHERE ELEMENT_ID(p) = {id} RETURN count(m)");
        assert_eq!(asked(&counts, Text::gql(many)).await, [[Value::Int64(1)]]);
        let back = "MATCH (:person {no: 2})<-[m:met]-() RETURN m.times";
        assert_eq!(asked(&to, Text::gql(back)).await, [[Value::Int16(7)]]);
        let sum = asked(&sums, Text::sql("SELECT sum(times) FROM met")).await;
        assert_eq!(sum.len(), 1);
        assert_ne!(sum, [[Value::Null]]);
        // A change that finds nothing would be lost.
        let more = "MATCH (:person {no: 1})-[m:met]->() SET m.times = 8";
        does(&writes, Text::gql(more)).await;
        assert_eq!(asked(&reads, Text::gql(times)).await, [[Value::Int16(8)]]);
        let gone = format!("MATCH (p)-[m:met]->() WHERE ELEMENT_ID(p) = {id} DELETE m");
        does(&forgets, Text::gql(gone)).await;
        assert!(asked(&reads, Text::gql(times)).await.is_empty());
    });
}

#[test]
fn who_knew_no_table_reads_what_edges_carried_at_a_moment() {
    over(404, async |cluster| {
        let old = Queries::new(cluster);
        let queries = Queries::new(cluster);
        let seen = "INSERT (:person {no: 3})-[:saw {times: 1}]->(:person {no: 4})";
        does(&old, Text::gql(seen)).await;
        for text in [
            "CREATE EDGE TABLE saw (FROM person TO person, times BIGINT STORAGE INLINE)",
            "INSERT INTO saw (src, dst, times) VALUES (3, 4, 2)",
        ] {
            does(&queries, Text::sql(text)).await;
        }
        let then = Snapshot::now(cluster, HERE).moment();
        does(&queries, Text::sql("DELETE FROM saw")).await;
        let times = "MATCH (:person {no: 3})-[s:saw]->() RETURN s.times ORDER BY s.times";
        let given = BTreeMap::new();
        let was = old.read_at((HERE, then), Text::gql(times), &given).await;
        let was = was.unwrap();
        assert_eq!(was.rows(), [[Value::Int64(1)], [Value::Int64(2)]]);
    });
}

#[test]
fn who_knew_no_table_reads_what_its_edges_carry() {
    over(403, async |cluster| {
        let old = Queries::new(cluster);
        let queries = Queries::new(cluster);
        let seen = "INSERT (:person {no: 3})-[:saw {times: 1}]->(:person {no: 4})";
        does(&old, Text::gql(seen)).await;
        for text in [
            "CREATE EDGE TABLE saw (FROM person TO person, times BIGINT STORAGE INLINE)",
            "INSERT INTO saw (src, dst, times) VALUES (3, 4, 2)",
        ] {
            does(&queries, Text::sql(text)).await;
        }
        let times = "MATCH (:person {no: 3})-[s:saw]->() RETURN s.times ORDER BY s.times";
        let wanted = [[Value::Int64(1)], [Value::Int64(2)]];
        assert_eq!(asked(&old, Text::gql(times)).await, wanted);
        does(&old, Text::gql("MATCH ()-[s:saw]->() SET s.times = 5")).await;
        assert_eq!(
            asked(&queries, Text::gql(times)).await,
            [[Value::Int64(5)], [Value::Int64(5)]]
        );
    });
}

#[test]
fn whoever_sees_some_of_it_reads_what_edges_carry_as_it_is_declared_now() {
    over(405, async |cluster| {
        let [old, other] = std::array::from_fn(|_| Queries::new(cluster));
        let queries = Queries::new(cluster);
        does(&queries, meet(1)).await;
        for text in [
            "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES * TO PUBLIC",
            "GRANT READ ON GRAPH CURRENT_GRAPH NODES person {no} TO PUBLIC",
            "GRANT MATCH ON GRAPH CURRENT_GRAPH EDGES met TO PUBLIC",
            "GRANT READ ON GRAPH CURRENT_GRAPH EDGES met {times} TO PUBLIC",
        ] {
            does(&queries, Text::gql(text)).await;
        }
        let none = BTreeMap::new();
        let seen = async |reader: &Queries<'_, Cluster>, text: &str| {
            let answer = reader.read_as(HERE, None, Text::gql(text), &none).await;
            answer.unwrap().rows().to_vec()
        };
        let many = "MATCH (:person {no: 1})-[m:met]->() RETURN count(m), count(m.on_day)";
        let one = [[Value::Int64(1), Value::Int64(0)]];
        assert_eq!(seen(&old, many).await, one, "the day is not to be read");
        assert_eq!(seen(&other, many).await, one);
        for text in [
            "DELETE FROM met",
            "DROP TABLE met",
            "CREATE EDGE TABLE met (FROM person TO person, times SMALLINT STORAGE INLINE)",
            "INSERT INTO met (src, dst, times) VALUES (1, 2, 7)",
        ] {
            does(&queries, Text::sql(text)).await;
        }
        let from = "MATCH (:person {no: 1})-[m:met]->() RETURN m.times";
        assert_eq!(seen(&old, from).await, [[Value::Int16(7)]]);
        let back = "MATCH (:person {no: 2})<-[m:met]-() RETURN m.times";
        assert_eq!(seen(&other, back).await, [[Value::Int16(7)]]);
    });
}
