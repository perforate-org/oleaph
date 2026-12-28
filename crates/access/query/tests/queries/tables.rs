//! SQL over the graph as tables, of a graph on two shards.

use std::collections::BTreeMap;

use oleaph_gql::Parsed;
use oleaph_query::{Queries, ResultColumn, Text, Transaction, Unanswered, Unfit, Value};
use oleaph_raft::rt::AsyncRuntime as _;
use openraft_rt_sim::SimRuntime;

use crate::edits::change;
use crate::graph::{HERE, cluster};

/// The rows that `text`, whose first parameter is 30, comes to.
async fn sql(queries: &Queries<'_, oleaph_sim::Cluster>, text: &str) -> Vec<Vec<Value>> {
    let answer = queries.sql(HERE, text, &[Value::Int64(30)]).await;
    answer
        .unwrap_or_else(|error| panic!("{text}: {error}"))
        .rows()
        .to_vec()
}

fn text(text: &str) -> Value {
    Value::Text(text.to_owned())
}

//= docs/queries.md#gql-and-sql
//# what one writes, the other reads
#[test]
fn the_same_graph_is_asked_in_both_languages() {
    SimRuntime::with_seed(91).block_on(async {
        let cluster = cluster(91).await;
        change(
            &cluster,
            "INSERT (a:Person {name: 'Ann', age: 30})-[:KNOWS {since: 2001}]->\
             (b:Person {name: 'Bob', age: 25})-[:KNOWS {since: 2010}]->(:Person {name: 'Cy'})",
        )
        .await;
        let queries = Queries::new(&cluster);
        let friends = "SELECT who, friend FROM GRAPH_TABLE (\
                       MATCH (a:Person)-[k:KNOWS]->(b:Person) \
                       COLUMNS (a.name AS who, b.name AS friend, k.since AS since)) t \
                       ORDER BY since";
        assert_eq!(
            sql(&queries, friends).await,
            [
                [text("Ann"), text("Bob")].to_vec(),
                [text("Bob"), text("Cy")].to_vec()
            ]
        );
        assert_eq!(
            sql(&queries, "SELECT name FROM person WHERE age < $1").await,
            [[text("Bob")]]
        );
        assert_eq!(
            sql(&queries, "UPDATE person SET age = age + 1 WHERE age >= $1").await,
            Vec::<Vec<Value>>::new()
        );
        assert_eq!(
            sql(&queries, "SELECT max(age) FROM person").await,
            [[Value::Int64(31)]]
        );
    });
}

//= docs/queries.md#tables-and-labels
//# Table names ignore case.
#[test]
fn a_table_keeps_its_name_whatever_the_case_it_is_written_in() {
    SimRuntime::with_seed(92).block_on(async {
        let cluster = cluster(92).await;
        // It reads the names before there are any.
        let early = Queries::new(&cluster);
        assert!(sql(&early, "SELECT name FROM pets").await.is_empty());
        change(&cluster, "INSERT (:Pets {name: 'Rex'})").await;
        let _made = sql(&early, "INSERT INTO pets (name) VALUES ('Tom')").await;
        for queries in [&early, &Queries::new(&cluster)] {
            let all = sql(queries, "SELECT name FROM PETS ORDER BY name").await;
            assert_eq!(all, [[text("Rex")], [text("Tom")]]);
        }
        let none = BTreeMap::new();
        let read = |text| early.read(HERE, Text::sql(text), &none);
        let answer = read("SELECT 1 AS one").await.unwrap();
        let names: Vec<_> = answer.columns().iter().map(ResultColumn::name).collect();
        assert_eq!(names, ["one"]);
        let refused = read("DELETE FROM pets WHERE name = 'Tom'").await;
        let refused = matches!(refused, Err(Unanswered::Unfit(Unfit::Refused(_))));
        assert!(refused, "it may only read");
    });
}

#[test]
fn the_shape_of_what_is_known_is_told_without_asking() {
    SimRuntime::with_seed(94).block_on(async {
        let cluster = cluster(94).await;
        let [early, other] = [(); 2].map(|()| Queries::new(&cluster));
        let parsed = Parsed::sql("SELECT k FROM t").unwrap();
        let told = async |queries: &Queries<'_, oleaph_sim::Cluster>, of: &Parsed| {
            let shape = queries.shape(HERE, of).await.unwrap();
            format!("{:?}", shape.columns)
        };
        let shape = async |queries| told(queries, &parsed).await;
        let _made = sql(&early, "CREATE TABLE t (k INT)").await;
        let known = shape(&early).await;
        let _gone = sql(&other, "DROP TABLE t").await;
        let _anew = sql(&other, "CREATE TABLE t (k TEXT)").await;
        assert_eq!(shape(&early).await, known, "it has no reason to ask");
        let newest = shape(&other).await;
        assert_ne!(newest, known);
        let late = Queries::new(&cluster);
        assert_eq!(shape(&late).await, newest, "it knew of no such table");

        let bare = Parsed::sql("SELECT k FROM bare").unwrap();
        let unknown = told(&early, &bare).await;
        let _declared = sql(&other, "CREATE TABLE bare (k INT)").await;
        assert_eq!(told(&early, &bare).await, unknown, "it asked once");
        assert_ne!(told(&other, &bare).await, unknown);
        let transaction = Transaction::new(&other, HERE);
        let within = transaction.shape(&bare).await.unwrap();
        assert_eq!(format!("{:?}", within.columns), told(&other, &bare).await);
    });
}
