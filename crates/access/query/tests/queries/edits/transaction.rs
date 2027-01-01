//! Transactions whose queries are asked one by one.

use std::collections::BTreeMap;

use oleaph_client::Error::Contended;
use oleaph_query::{Broken, Queries, Saved, Text, Transaction, Unanswered, Value};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_sim::Cluster;
use openraft_rt_sim::SimRuntime;

use crate::edits::{ask, change};
use crate::graph::{HERE, cluster};

/// The rows that `text` comes to in `transaction`.
async fn rows(
    transaction: &mut Transaction<'_, Cluster>,
    text: &str,
    parameters: &[(&str, Value)],
) -> Result<Vec<Vec<Value>>, Unanswered> {
    let parameters = parameters.iter().cloned();
    let parameters: BTreeMap<_, _> = parameters
        .map(|(name, value)| (name.to_owned(), value))
        .collect();
    let answer = transaction.ask(Text::gql(text), &parameters).await?;
    Ok(answer.rows().to_vec())
}

const COUNT: &str = "MATCH (n:Person) RETURN count(*) AS n";

/// A row of `number`.
fn number(number: i64) -> [Vec<Value>; 1] {
    [vec![Value::Int64(number)]]
}

#[test]
fn a_query_sees_what_those_before_it_changed_and_nobody_else_does() {
    SimRuntime::with_seed(61).block_on(async {
        let cluster = cluster(61).await;
        change(&cluster, "INSERT (:Person {name: 'Ann'})").await;
        let mut kept = Queries::new(&cluster).begin(HERE);
        let mut dropped = Queries::new(&cluster).begin(HERE);
        for transaction in [&mut kept, &mut dropped] {
            let insert = "INSERT (:Person {name: 'Bob'})";
            assert!(rows(transaction, insert, &[]).await.unwrap().is_empty());
            assert_eq!(rows(transaction, COUNT, &[]).await.unwrap(), number(2));
            let link = "MATCH (a {name: 'Ann'}), (b {name: 'Bob'}) INSERT (a)-[:KNOWS]->(b)";
            assert!(rows(transaction, link, &[]).await.unwrap().is_empty());
        }
        drop(dropped);
        assert_eq!(ask(&cluster, COUNT).await, number(1));
        kept.commit().await.unwrap();
        let known = "MATCH (:Person {name: 'Ann'})-[:KNOWS]->(b) RETURN count(*) AS n";
        assert_eq!(ask(&cluster, known).await, number(1));
        assert_eq!(ask(&cluster, COUNT).await, number(2));
    });
}

#[test]
fn a_new_vertex_is_known_by_its_id_from_the_start() {
    SimRuntime::with_seed(62).block_on(async {
        let cluster = cluster(62).await;
        let mut transaction = Queries::new(&cluster).begin(HERE);
        let insert = "INSERT (n:Person {name: 'Ann'}) RETURN ELEMENT_ID(n) AS id";
        let ann = rows(&mut transaction, insert, &[]).await.unwrap();
        let id = ann[0][0].clone();
        assert!(matches!(id, Value::Uint64(_)), "{id:?}");
        let more = "INSERT (n:Person {name: 'Bob'}) RETURN ELEMENT_ID(n) AS id";
        let bob = rows(&mut transaction, more, &[]).await.unwrap();
        assert_ne!(ann, bob);

        let by_id =
            "MATCH (n) WHERE ELEMENT_ID(n) = $id RETURN n.name AS name, ELEMENT_ID(n) AS id";
        let wanted = [("id", id.clone())];
        let named = [vec![Value::Text("Ann".to_owned()), id.clone()]];
        let found = rows(&mut transaction, by_id, &wanted).await.unwrap();
        assert_eq!(found, named);
        let whole = "MATCH (n) WHERE ELEMENT_ID(n) = $id RETURN n";
        let whole = rows(&mut transaction, whole, &wanted).await.unwrap();
        let link =
            "MATCH (a {name: 'Bob'}), (b) WHERE ELEMENT_ID(b) = $id INSERT (a)-[:KNOWS]->(b)";
        let _none = rows(&mut transaction, link, &wanted).await.unwrap();
        let towards = "MATCH (a:Person)-[:KNOWS]->(b) WHERE ELEMENT_ID(b) = $id \
                       AND a.name = 'Bob' RETURN b.name AS name";
        let led = rows(&mut transaction, towards, &wanted).await.unwrap();
        assert_eq!(led, [vec![Value::Text("Ann".to_owned())]]);
        let between = "MATCH (a)-[:KNOWS]->(b) WHERE ELEMENT_ID(a) = $from \
                       AND ELEMENT_ID(b) = $id RETURN b.name AS name";
        let ends = [("from", bob[0][0].clone()), ("id", id.clone())];
        assert_eq!(rows(&mut transaction, between, &ends).await.unwrap(), led);
        transaction.commit().await.unwrap();

        let parameters = BTreeMap::from([("id".to_owned(), id)]);
        let queries = Queries::new(&cluster);
        let answer = queries.gql(HERE, by_id, &parameters).await.unwrap();
        assert_eq!(answer.rows(), named);
        let known = "MATCH (:Person {name: 'Bob'})-[:KNOWS]->(n) RETURN n";
        assert_eq!(ask(&cluster, known).await, whole);
    });
}

#[test]
fn a_vertex_whose_id_was_told_may_go_again() {
    SimRuntime::with_seed(63).block_on(async {
        let cluster = cluster(63).await;
        let mut transaction = Queries::new(&cluster).begin(HERE);
        let insert = "INSERT (n:Person) RETURN ELEMENT_ID(n) AS id";
        let _id = rows(&mut transaction, insert, &[]).await.unwrap();
        let delete = "MATCH (n:Person) DELETE n";
        let _none = rows(&mut transaction, delete, &[]).await.unwrap();
        transaction.commit().await.unwrap();
        assert_eq!(ask(&cluster, COUNT).await, number(0));
    });
}

#[test]
fn a_transaction_is_begun_anew_when_what_it_read_changed() {
    SimRuntime::with_seed(64).block_on(async {
        let cluster = cluster(64).await;
        change(&cluster, "INSERT (:Person {age: 1})").await;
        let older = "MATCH (n:Person) SET n.age = n.age + 1";
        let mut transaction = Queries::new(&cluster).begin(HERE);
        let _none = rows(&mut transaction, older, &[]).await.unwrap();
        change(&cluster, older).await;
        let late = transaction.commit().await;
        let is_contended = matches!(late, Err(Unanswered::Broken(Broken::Unread(Contended))));
        assert!(is_contended, "{late:?}");
        let ages = "MATCH (n:Person) RETURN n.age AS age";
        assert_eq!(ask(&cluster, ages).await, number(2));

        let mut reading = Queries::new(&cluster).begin(HERE);
        assert_eq!(rows(&mut reading, ages, &[]).await.unwrap(), number(2));
        change(&cluster, older).await;
        assert_eq!(rows(&mut reading, ages, &[]).await.unwrap(), number(2));
        reading.commit().await.unwrap();
    });
}

#[test]
fn a_transaction_is_begun_anew_when_a_name_it_did_not_find_is_there() {
    SimRuntime::with_seed(66).block_on(async {
        let cluster = cluster(66).await;
        change(&cluster, "INSERT (:Person {name: 'Ann'})").await;
        let ghosts = "MATCH (n:Ghost) RETURN count(*) AS n";
        for appears in [None, Some("INSERT (:Ghost)")] {
            let mut transaction = Queries::new(&cluster).begin(HERE);
            let none = rows(&mut transaction, ghosts, &[]).await.unwrap();
            assert_eq!(none, number(0));
            let insert = "INSERT (:Person {name: 'nobody'})";
            drop(rows(&mut transaction, insert, &[]).await.unwrap());
            if let Some(ghost) = appears {
                change(&cluster, ghost).await;
            }
            let ended = transaction.commit().await;
            assert_eq!(ended.is_ok(), appears.is_none(), "{ended:?}");
        }
    });
}

#[test]
fn a_transaction_goes_back_after_a_query_that_failed() {
    SimRuntime::with_seed(65).block_on(async {
        let cluster = cluster(65).await;
        let mut transaction = Queries::new(&cluster).begin(HERE);
        let insert = "INSERT (:Person)";
        let _none = rows(&mut transaction, insert, &[]).await.unwrap();
        let saved = transaction.save();
        let told = rows(&mut transaction, "RETURN 1 / 0 AS n", &[]).await;
        assert!(matches!(told, Err(Unanswered::Broken(_))), "{told:?}");
        transaction.back(saved);
        drop(rows(&mut transaction, insert, &[]).await.unwrap());
        let _unknown = rows(&mut transaction, "DROP INDEX i", &[])
            .await
            .unwrap_err();
        let broken = transaction.save();
        for _ in 0..2 {
            let undone = rows(&mut transaction, COUNT, &[]).await;
            assert!(matches!(undone, Err(Unanswered::Undone)), "{undone:?}");
            transaction.back(broken);
        }
        transaction.back(saved);
        assert_eq!(rows(&mut transaction, COUNT, &[]).await.unwrap(), number(1));
        transaction.back(Saved::default());
        assert_eq!(rows(&mut transaction, COUNT, &[]).await.unwrap(), number(0));
        drop(rows(&mut transaction, insert, &[]).await.unwrap());
        let one = transaction.save();
        drop(rows(&mut transaction, insert, &[]).await.unwrap());
        let two = transaction.save();
        // Its place is that of the next, and the later one is gone with it.
        transaction.release(two);
        assert_eq!(transaction.save(), two);
        transaction.release(one);
        assert_eq!(transaction.save(), one);
        assert_eq!(rows(&mut transaction, COUNT, &[]).await.unwrap(), number(2));
        transaction.back(Saved::default());
        drop(rows(&mut transaction, insert, &[]).await.unwrap());
        transaction.commit().await.unwrap();
        assert_eq!(ask(&cluster, COUNT).await, number(1));

        let mut failed = Queries::new(&cluster).begin(HERE);
        drop(rows(&mut failed, insert, &[]).await.unwrap());
        assert!(rows(&mut failed, "MATCH", &[]).await.is_err());
        let refused = failed.commit().await;
        assert!(matches!(refused, Err(Unanswered::Undone)), "{refused:?}");
        assert_eq!(ask(&cluster, COUNT).await, number(1));
    });
}

#[test]
fn a_transaction_does_not_go_on_by_newer_tables_than_it_began_by() {
    SimRuntime::with_seed(68).block_on(async {
        let cluster = cluster(68).await;
        let queries = Queries::new(&cluster);
        let mut transaction = queries.begin(HERE);
        let adds = "INSERT (:Person)";
        let _none = rows(&mut transaction, adds, &[]).await.unwrap();
        let table = Text::sql("CREATE TABLE other (age INTEGER)");
        let _made = queries.ask(HERE, table, &BTreeMap::new()).await.unwrap();
        let late = rows(&mut transaction, adds, &[]).await;
        assert!(late.is_err(), "it went on");
    });
}

#[test]
fn a_transaction_that_learned_a_name_declares_nothing() {
    SimRuntime::with_seed(69).block_on(async {
        let cluster = cluster(69).await;
        change(&cluster, "INSERT (:Person {age: 1})").await;
        let queries = Queries::new(&cluster);
        let table = "CREATE TABLE other (age INTEGER)";
        for (adds, may_go_on) in [("INSERT (:Person)", true), ("INSERT (:City)", false)] {
            let mut transaction = queries.begin(HERE);
            // It is of the moment when it first reads something.
            let there = rows(&mut transaction, COUNT, &[]).await.unwrap();
            assert_eq!(there, number(1));
            let _none = rows(&mut transaction, adds, &[]).await.unwrap();
            let declared = transaction.ask(Text::sql(table), &BTreeMap::new()).await;
            assert_eq!(declared.is_ok(), may_go_on, "{adds}: {declared:?}");
        }
    });
}

#[test]
fn a_transaction_that_was_asked_nothing_changes_nothing() {
    SimRuntime::with_seed(66).block_on(async {
        let cluster = cluster(66).await;
        Queries::new(&cluster).begin(HERE).commit().await.unwrap();
        assert!(ask(&cluster, "MATCH (n) RETURN n").await.is_empty());
    });
}

/// Whether a transaction by `queries` that adds a person is made.
async fn adds(queries: &Queries<'_, Cluster>) -> bool {
    let mut transaction = queries.begin(HERE);
    let _none = rows(&mut transaction, "INSERT (:Person)", &[])
        .await
        .unwrap();
    transaction.commit().await.is_ok()
}

#[test]
fn a_transaction_goes_by_newer_tables_than_one_that_failed_by_older_ones() {
    SimRuntime::with_seed(67).block_on(async {
        let cluster = cluster(67).await;
        let (queries, others) = (Queries::new(&cluster), Queries::new(&cluster));
        let asks = async |by: &Queries<'_, Cluster>, text: &str| {
            let none = BTreeMap::new();
            by.ask(HERE, Text::sql(text), &none).await
        };
        let table = r#"CREATE TABLE "Person" (age INTEGER)"#;
        assert!(asks(&queries, table).await.is_ok());
        assert!(adds(&queries).await);

        let column = r#"ALTER TABLE "Person" ADD COLUMN name TEXT"#;
        assert!(asks(&others, column).await.is_ok());
        assert!(!adds(&queries).await, "it went by the older table");
        assert!(adds(&queries).await);

        // One that is not made leaves marks as well, but its asker knows.
        let refused = asks(
            &queries,
            r#"ALTER TABLE "Person" ADD CHECK (age IS NOT NULL)"#,
        )
        .await;
        assert!(refused.is_err(), "one has none: {refused:?}");
        assert!(adds(&queries).await);
        let unique = "CREATE CONSTRAINT ages FOR (n:Person) REQUIRE n.age IS UNIQUE";
        change(&cluster, "INSERT (:Person {age: 1}), (:Person {age: 1})").await;
        let taken = queries.gql(HERE, unique, &BTreeMap::new()).await;
        assert!(taken.is_err(), "two have one value: {taken:?}");
        assert!(adds(&queries).await);
    });
}

#[test]
fn the_rows_that_are_there_get_one_time_in_a_new_column() {
    SimRuntime::with_seed(71).block_on(async {
        let cluster = cluster(71).await;
        let queries = Queries::new(&cluster);
        let mut transaction = queries.begin(HERE);
        let none = BTreeMap::new();
        for text in [
            "CREATE TABLE item (no INTEGER)",
            "INSERT INTO item (no) VALUES (1), (2)",
            "ALTER TABLE item ADD COLUMN made TIMESTAMPTZ NOT NULL DEFAULT now()",
        ] {
            let _made = transaction.ask(Text::sql(text), &none).await.unwrap();
        }
        transaction.commit().await.unwrap();
        // Outside a transaction it is that of the statement, which is later.
        let seen = "ALTER TABLE item ADD COLUMN seen TIMESTAMPTZ NOT NULL DEFAULT now()";
        let _seen = queries.ask(HERE, Text::sql(seen), &none).await.unwrap();
        for (text, wanted) in [
            ("MATCH (i:item) RETURN count(DISTINCT i.made) AS n", 1),
            ("MATCH (i:item) RETURN count(DISTINCT i.seen) AS n", 1),
            (
                "MATCH (i:item) WHERE i.made < i.seen RETURN count(*) AS n",
                2,
            ),
        ] {
            assert_eq!(ask(&cluster, text).await, number(wanted), "{text}");
        }
    });
}

#[test]
fn a_transaction_gives_the_rows_of_a_table_uuids_of_their_own() {
    SimRuntime::with_seed(69).block_on(async {
        let cluster = cluster(69).await;
        let queries = Queries::new(&cluster);
        let mut transaction = queries.begin(HERE);
        let none = BTreeMap::new();
        for text in [
            "CREATE TABLE item (no INTEGER)",
            "INSERT INTO item (no) VALUES (1), (2)",
            "ALTER TABLE item ADD COLUMN id UUID DEFAULT gen_random_uuid()",
        ] {
            let _made = transaction.ask(Text::sql(text), &none).await.unwrap();
        }
        transaction.commit().await.unwrap();
        let ids = "MATCH (i:item) RETURN count(DISTINCT i.id) AS n";
        assert_eq!(ask(&cluster, ids).await, number(2));
    });
}
