//! Tables that are declared, of a graph on two shards: whoever writes keeps
//! to them, in either language, and what was there before is made to.

mod altered;
mod comments;
mod computed;
mod conditions;
mod enums;
mod inline;
mod keys;
mod names;
mod presets;
mod references;
mod renames;
mod sequences;
pub(super) mod together;
mod views;

use std::collections::{BTreeMap, BTreeSet};

use futures_util::future::join3;
use leaph_gql::value::uuid::Uuid;
use oleaph_client::{Direct, Snapshot};
use oleaph_gql::Rows;
use oleaph_query::{Catalogs, Queries, Text, Unanswered, Value};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_sim::Cluster;
use oleaph_storage::{End, Span, group};
use openraft_rt_sim::SimRuntime;

use crate::graph::{HERE, MIDDLE, cluster, slot};

/// The two languages, asked by one who knows nothing yet of the names.
pub(super) struct Asked<'c>(&'c Cluster);

impl<'c> Asked<'c> {
    /// They, of `cluster`.
    pub(super) const fn of(cluster: &'c Cluster) -> Self {
        Self(cluster)
    }

    async fn ask(&self, text: Text) -> Result<Vec<Vec<Value>>, Unanswered> {
        let queries = Queries::new(self.0);
        let answer = queries.ask(HERE, text, &BTreeMap::new()).await?;
        Ok(answer.rows().to_vec())
    }

    /// Has `text` in SQL done, which comes to no rows.
    pub(super) async fn does(&self, text: &str) {
        assert_eq!(self.sql(text).await, Vec::<Vec<Value>>::new(), "{text}");
    }

    /// Has `text` in GQL done, which comes to no rows.
    async fn writes(&self, text: &str) {
        assert_eq!(self.gql(text).await, Vec::<Vec<Value>>::new(), "{text}");
    }

    /// The rows that `text` in SQL comes to.
    async fn sql(&self, text: &str) -> Vec<Vec<Value>> {
        let rows = self.ask(Text::sql(text)).await;
        rows.unwrap_or_else(|error| panic!("{text}: {error}"))
    }

    /// The rows that `text` in GQL comes to.
    async fn gql(&self, text: &str) -> Vec<Vec<Value>> {
        let rows = self.ask(Text::gql(text)).await;
        rows.unwrap_or_else(|error| panic!("{text}: {error}"))
    }

    /// `text` in SQL comes to nothing, as `why` says.
    pub(super) async fn sql_fails(&self, text: &str, why: &str) {
        self.fails(Text::sql(text), why).await;
    }

    /// `text` in GQL comes to nothing, as `why` says.
    async fn gql_fails(&self, text: &str, why: &str) {
        self.fails(Text::gql(text), why).await;
    }

    async fn fails(&self, text: Text, why: &str) {
        let asked = text.as_str().to_owned();
        match self.ask(text).await {
            Ok(rows) => panic!("{asked}: {rows:?}"),
            Err(error) => assert!(error.to_string().contains(why), "{asked}: {error}"),
        }
    }
}

fn text(text: &str) -> Value {
    Value::Text(text.to_owned())
}

/// The texts that `question` comes to, one for each row.
pub(super) async fn told(asked: &Asked<'_>, question: &str) -> Vec<String> {
    let rows = asked.sql(question).await;
    let texts = rows.iter().map(|row| match &**row {
        [Value::Text(text)] => text.clone(),
        other => panic!("{question}: {other:?}"),
    });
    texts.collect()
}

/// Runs `test` over a graph that has nothing.
pub(super) fn over<F: Future<Output = ()>>(seed: u64, test: impl FnOnce(&'static Cluster) -> F) {
    SimRuntime::with_seed(seed).block_on(async {
        let cluster = Box::leak(Box::new(cluster(seed).await));
        test(cluster).await;
    });
}

const PERSON: &str = "CREATE TABLE person (no INTEGER PRIMARY KEY, name TEXT NOT NULL, \
                      age SMALLINT DEFAULT 18)";

//= docs/tables.md#tables
//# The declaration then holds for writes in GQL as well as in SQL.
#[test]
fn whoever_writes_keeps_to_a_table_in_either_language() {
    over(301, async |cluster| {
        let asked = Asked(cluster);
        asked.does(PERSON).await;
        asked
            .does("INSERT INTO person (no, name) VALUES (1, 'Ann')")
            .await;
        asked
            .writes("INSERT (:person {no: 2, name: 'Bob', age: 30})")
            .await;
        let rows = asked
            .sql("SELECT no, name, age FROM person ORDER BY no")
            .await;
        assert_eq!(
            rows,
            [
                [Value::Int32(1), text("Ann"), Value::Int16(18)],
                [Value::Int32(2), text("Bob"), Value::Int16(30)]
            ]
        );
        for (query, why) in [
            (
                "INSERT (:person {no: 3})",
                "name of the table person may not be null",
            ),
            (
                "INSERT (:person {no: 'x', name: 'Cy'})",
                "a value for no of the table person",
            ),
            (
                "INSERT (:person {no: 3, name: 'Cy', age: 70000})",
                "a value for age",
            ),
            ("INSERT (:person {no: 2, name: 'Cy'})", "only one may"),
            (
                "MATCH (p:person {no: 1}) SET p.name = NULL",
                "may not be null",
            ),
            ("MATCH (p:person {no: 1}) REMOVE p.name", "may not be null"),
            ("INSERT (n:other) SET n:person", "may not be null"),
        ] {
            asked.gql_fails(query, why).await;
        }
        let count = asked.gql("MATCH (n) RETURN count(*)").await;
        assert_eq!(count, [[Value::Int64(2)]], "none of these changed anything");
        // What only counts when a query is over may be made up for in it.
        asked
            .writes("INSERT (n:other {no: 4}) SET n:person SET n.name = 'Dee'")
            .await;
        let dee = asked
            .gql("MATCH (p:person {name: 'Dee'}) RETURN p.no, p.age")
            .await;
        assert_eq!(dee, [[Value::Int32(4), Value::Int16(18)]]);
    });
}

#[test]
fn what_was_there_is_made_to_keep_to_a_table_or_there_is_none() {
    over(302, async |cluster| {
        let asked = Asked(cluster);
        asked
            .writes("INSERT (:person {no: 1, name: 'Ann'}), (:person {no: 2}), (:other {no: 2})")
            .await;
        asked
            .sql_fails(PERSON, "name of the table person may not be null")
            .await;
        // Nothing is declared, so anything goes.
        asked.writes("INSERT (:person {no: 'x', name: 'X'})").await;
        asked
            .writes("MATCH (p:person) WHERE p.name IS NULL SET p.name = 'Bob'")
            .await;
        asked
            .sql_fails(PERSON, "a value for no of the table person")
            .await;
        asked
            .writes("MATCH (p:person {name: 'X'}) SET p.no = 2")
            .await;
        asked.sql_fails(PERSON, "only one may").await;
        // All of it is looked at before anything is made of it, an index too.
        asked.writes("INSERT (:person {no: 'y', name: 'Y'})").await;
        asked
            .sql_fails(PERSON, "a value for no of the table person")
            .await;
        asked.writes("MATCH (p:person {name: 'Y'}) DELETE p").await;
        asked
            .writes("MATCH (p:person {name: 'X'}) SET p.no = 3")
            .await;
        asked.does(PERSON).await;
        let rows = asked
            .sql("SELECT no, name, age FROM person ORDER BY no")
            .await;
        let row = |id, name| vec![Value::Int32(id), text(name), Value::Int16(18)];
        assert_eq!(rows, [row(1, "Ann"), row(2, "Bob"), row(3, "X")]);
        asked
            .sql_fails(PERSON, "there is a table called person")
            .await;
        asked
            .does("CREATE TABLE IF NOT EXISTS person (no INTEGER PRIMARY KEY)")
            .await;
        asked
            .gql_fails("DROP CONSTRAINT person_pkey", "needs that index")
            .await;
    });
}

#[test]
fn a_table_gets_and_loses_columns() {
    over(303, async |cluster| {
        let asked = Asked(cluster);
        asked.does(PERSON).await;
        asked
            .does("INSERT INTO person (no, name) VALUES (1, 'Ann'), (2, 'Bob')")
            .await;
        asked
            .sql_fails(
                "ALTER TABLE person ADD COLUMN mail TEXT NOT NULL",
                "mail of the table person may not be null",
            )
            .await;
        asked
            .does("INSERT INTO person (no, name) VALUES (3, 'Cy')")
            .await;
        asked
            .does("ALTER TABLE person ADD COLUMN level BIGINT NOT NULL DEFAULT 1")
            .await;
        asked
            .does("INSERT INTO person (no, name) VALUES (4, 'Dee')")
            .await;
        let levels = asked.sql("SELECT level FROM person").await;
        assert_eq!(levels, vec![vec![Value::Int64(1)]; 4]);
        asked
            .sql_fails(
                "ALTER TABLE person ADD COLUMN level TEXT",
                "has a column called level",
            )
            .await;
        asked.does("ALTER TABLE person DROP COLUMN no").await;
        asked.does("INSERT INTO person (name) VALUES ('Eve')").await;
        // What the rows had is theirs still, and nothing keeps it apart.
        asked.writes("INSERT (:person {no: 4, name: 'Dee'})").await;
        let ids = asked.gql("MATCH (p:person {no: 4}) RETURN p.name").await;
        assert_eq!(ids, [[text("Dee")], [text("Dee")]]);
        asked
            .sql_fails("ALTER TABLE person DROP COLUMN no", "no column called no")
            .await;
        asked
            .does("ALTER TABLE person DROP COLUMN IF EXISTS no")
            .await;
    });
}

#[test]
fn a_table_goes_with_its_rows() {
    over(304, async |cluster| {
        let asked = Asked(cluster);
        asked.does(PERSON).await;
        asked
            .does("CREATE EDGE TABLE knows (FROM person TO person)")
            .await;
        asked
            .does("INSERT INTO person (no, name) VALUES (1, 'Ann'), (2, 'Bob')")
            .await;
        asked
            .does("INSERT INTO knows (src, dst) VALUES (1, 2)")
            .await;
        asked
            .sql_fails(
                "DROP TABLE person",
                "the edges of the table knows go between",
            )
            .await;
        assert_eq!(asked.sql("SELECT no FROM person").await.len(), 2);

        asked.does("DROP TABLE knows").await;
        let edges = "MATCH (:person)-[k]->(:person) RETURN k.since";
        assert!(asked.gql(edges).await.is_empty());
        assert_eq!(asked.sql("SELECT no FROM person").await.len(), 2);
        asked.does("DROP TABLE person").await;
        let left = "MATCH (p) RETURN p.name";
        assert!(asked.gql(left).await.is_empty());
        asked
            .sql_fails("DROP TABLE person", "no table called person")
            .await;
        asked.does("DROP TABLE IF EXISTS person").await;
        asked
            .writes("INSERT (:person {no: 1}), (:person {no: 1})")
            .await;
    });
}

/// More rows than whoever drops a table clears away by themselves.
const MANY: u32 = 8_000;

/// How many vertices the graph itself has, whoever sees them.
async fn held(cluster: &Cluster) -> usize {
    let graph = Snapshot::now(cluster, HERE);
    graph.vertices(None).await.unwrap().len()
}

//= docs/tables.md#what-a-table-checks
//# `DROP TABLE` takes a table away with all of its rows at one moment, however
//# many there are.
//= docs/tables.md#what-a-table-checks
//# The rows of a large table that was dropped or emptied give their room back
//# little by little, while others read and write.
#[test]
fn what_is_left_of_a_large_table_is_there_for_nobody() {
    over(797, async |cluster| {
        let asked = Asked(cluster);
        asked.does(PERSON).await;
        asked
            .does("CREATE EDGE TABLE knows (FROM person TO person, since INT STORAGE INLINE)")
            .await;
        for from in (0..MANY).step_by(4_000) {
            let rows = format!("generate_series({}, {}) AS s (n)", from + 1, from + 4_000);
            asked
                .does(&format!(
                    "INSERT INTO person (no, name) SELECT n, 'p' FROM {rows}"
                ))
                .await;
        }
        asked
            .writes(
                "MATCH (a:person {no: 1}), (b:person {no: 2}) INSERT (a)-[:knows {since: 7}]->(b), \
                 (a)-[:likes]->(b), (c:pet {name: 'Rex'}), (a)-[:keeps]->(c), \
                 (:person&boss {no: 0, name: 'Zoe'})-[:likes]->(c)",
            )
            .await;
        asked.does("DROP TABLE person CASCADE").await;
        let left = held(cluster).await;
        assert!(left > 2, "some are left: {left}");
        let catalog = Catalogs::new(cluster).read(HERE).await.unwrap();
        let keys = catalog.indexes().iter().count();
        assert_eq!(keys, 1, "so are entries of the index of its key");

        // Nobody sees any of them, on whatever way they come.
        let names = "MATCH (n) RETURN n.name ORDER BY n.name";
        assert_eq!(asked.gql(names).await, [[text("Rex")], [text("Zoe")]]);
        assert!(
            asked
                .gql("MATCH (:!boss)-[k]->() RETURN k")
                .await
                .is_empty()
        );
        let likes = "MATCH (b)-[:likes]->(c) RETURN b.name, c.name";
        assert_eq!(asked.gql(likes).await, [[text("Zoe"), text("Rex")]]);
        assert!(asked.gql("MATCH (p:person) RETURN p").await.is_empty());

        let seen = "MATCH (n) SET n.seen = TRUE RETURN n.name ORDER BY n.name";
        assert_eq!(asked.gql(seen).await, [[text("Rex")], [text("Zoe")]]);

        // The name is free, and what is there can be changed.
        asked.does(PERSON).await;
        asked
            .does("INSERT INTO person (no, name) VALUES (1, 'Ann')")
            .await;
        asked.gql_fails("MATCH (c:pet) DELETE c", "DETACH").await;
        asked.writes("MATCH (c:pet) DETACH DELETE c").await;
        assert_eq!(asked.gql(names).await, [[text("Ann")], [text("Zoe")]]);

        let queries = Queries::new(cluster);
        queries.clear_away(HERE).await.unwrap();
        assert_eq!(held(cluster).await, 2, "all of it is gone");
        let latest = Catalogs::new(cluster).read(HERE).await.unwrap();
        assert_eq!(latest.indexes().iter().count(), 1, "that of the new one");
        assert_eq!(latest.discarded().count(), 0);
        for gone in catalog.discarded() {
            if let Rows::Nodes(label) = gone.rows() {
                let graph = Snapshot::now(cluster, HERE);
                assert_eq!(graph.vertices(Some(label)).await.unwrap(), []);
            }
        }
        assert_eq!(asked.gql(names).await, [[text("Ann")], [text("Zoe")]]);
        assert_eq!(
            asked.gql("MATCH (b:boss) RETURN b.no").await,
            [[Value::Int32(0)]]
        );
        queries.clear_away(HERE).await.unwrap();
        asked.does("DROP TABLE person").await;
        assert_eq!(held(cluster).await, 1);
        let latest = Catalogs::new(cluster).read(HERE).await.unwrap();
        assert!(!latest.has_left(), "a small one goes whole");
    });
}

#[test]
fn what_needs_a_table_goes_with_it_or_holds_it() {
    over(796, async |cluster| {
        let asked = Asked(cluster);
        asked.does(PERSON).await;
        asked
            .does("CREATE EDGE TABLE knows (FROM person TO person)")
            .await;
        asked
            .does("CREATE TABLE pet (id INT PRIMARY KEY, owner INT REFERENCES person (no))")
            .await;
        asked
            .does("INSERT INTO person (no, name) VALUES (1, 'Ann'), (2, 'Bob')")
            .await;
        asked
            .does("INSERT INTO knows (src, dst) VALUES (1, 2)")
            .await;
        asked.does("INSERT INTO pet VALUES (7, 1)").await;
        asked.does("DROP TABLE person CASCADE").await;
        let edges = "MATCH ()-[k]->() RETURN k.since";
        assert!(asked.gql(edges).await.is_empty());
        assert_eq!(asked.sql("SELECT id, owner FROM pet").await.len(), 1);
        asked
            .sql_fails("DROP TABLE knows", "no table called knows")
            .await;
        asked.does("INSERT INTO pet VALUES (8, 5)").await;
    });
}

#[test]
fn edges_go_between_the_rows_they_are_declared_to() {
    over(305, async |cluster| {
        let asked = Asked(cluster);
        asked.does(PERSON).await;
        asked
            .does("CREATE TABLE city (no INTEGER PRIMARY KEY)")
            .await;
        asked
            .writes(
                "INSERT (a:person {no: 1, name: 'Ann'}), (b:person {no: 2, name: 'Bob'}), \
                 (c:city {no: 1}), (a)-[:lives]->(c), (a)-[:knows]->(b)",
            )
            .await;
        asked
            .does("CREATE EDGE TABLE lives (FROM person TO city, since INTEGER DEFAULT 2000)")
            .await;
        asked
            .does("CREATE EDGE TABLE knows (FROM person TO person) ON DELETE CASCADE")
            .await;
        let since = asked.gql("MATCH ()-[l:lives]->() RETURN l.since").await;
        assert_eq!(since, [[Value::Int32(2000)]], "an edge that had nothing");
        let between = "may not go between these nodes";
        for query in [
            "MATCH (a:person {no: 1}), (b:person {no: 2}) INSERT (a)-[:lives]->(b)",
            "MATCH (c:city) INSERT (c)-[:knows]->(c)",
            "MATCH (a:person {no: 1}) REMOVE a:person",
            "MATCH (c:city) REMOVE c:city",
        ] {
            asked.gql_fails(query, between).await;
        }
        asked.gql_fails("MATCH (c:city) DELETE c", "DETACH").await;
        asked
            .sql_fails("DROP TABLE city", "lives go between rows")
            .await;
        // The edges that are to go with an end go with it.
        asked.writes("MATCH (b:person {no: 2}) DELETE b").await;
        assert_eq!(
            asked.sql("SELECT count(*) FROM knows").await,
            [[Value::Int64(0)]]
        );
        asked
            .writes(
                "MATCH (a:person {no: 1}) \
                 INSERT (a)-[:knows]->(b:person {no: 3, name: 'Cy'}), (b)-[:knows]->(b)",
            )
            .await;
        asked
            .writes("MATCH (b:person {no: 3}) REMOVE b:person")
            .await;
        assert_eq!(
            asked.sql("SELECT count(*) FROM knows").await,
            [[Value::Int64(0)]]
        );
        asked.writes("MATCH ()-[l:lives]->() DELETE l").await;
        for table in ["lives", "city", "knows"] {
            asked.writes(&format!("MATCH (n:{table}) DELETE n")).await;
            asked.does(&format!("DROP TABLE {table}")).await;
        }
    });
}

#[test]
fn a_table_has_a_column_called_id_beside_what_the_database_calls_a_row() {
    over(307, async |cluster| {
        let asked = Asked(cluster);
        asked
            .does("CREATE TABLE person (id INTEGER PRIMARY KEY, name TEXT)")
            .await;
        asked
            .does("CREATE EDGE TABLE follows (FROM person TO person)")
            .await;
        asked
            .does("INSERT INTO person (id, name) VALUES (1, 'Ann'), (2, 'Bob')")
            .await;
        asked
            .does("INSERT INTO follows (src, dst) VALUES (1, 2)")
            .await;
        let rows = asked.sql("SELECT * FROM person ORDER BY id").await;
        assert_eq!(
            rows,
            [
                [Value::Int32(1), text("Ann")],
                [Value::Int32(2), text("Bob")]
            ]
        );
        let ends = asked.sql("SELECT src, dst FROM follows").await;
        assert_eq!(ends, [[Value::Int32(1), Value::Int32(2)]]);
        let followed = "SELECT q.name FROM person p JOIN follows f ON p.id = f.src \
                        JOIN person q ON q.id = f.dst WHERE p.id = 1";
        assert_eq!(asked.sql(followed).await, [[text("Bob")]]);
        // In GQL it is a property, and `ELEMENT_ID` is what SQL calls `_id`.
        let system = asked.sql("SELECT _id FROM person WHERE id = 2").await;
        let element = asked
            .gql("MATCH (p:person {id: 2}) RETURN ELEMENT_ID(p)")
            .await;
        assert_eq!(system, element);
        assert_ne!(system, [[Value::Int32(2)]]);
        let to = asked.sql("SELECT _dst FROM follows").await;
        assert_eq!(to, element);
        for query in [
            "CREATE TABLE other (_id INTEGER)",
            "ALTER TABLE follows ADD COLUMN _src INTEGER",
            "UPDATE person SET _id = NULL",
        ] {
            asked.sql_fails(query, "cannot be").await;
        }
    });
}

#[test]
fn a_strict_table_has_nothing_but_its_columns() {
    over(306, async |cluster| {
        let asked = Asked(cluster);
        asked.writes("INSERT (:item {no: 1, colour: 'red'})").await;
        let strict = "CREATE TABLE item (no INTEGER) STRICT";
        asked.sql_fails(strict, "item has no column colour").await;
        asked.writes("MATCH (i:item) REMOVE i.colour").await;
        asked.does(strict).await;
        asked
            .gql_fails(
                "MATCH (i:item) SET i.colour = 'red'",
                "item has no column colour",
            )
            .await;
        // Unless another table of the same vertex has it.
        asked.does("CREATE TABLE painted (colour TEXT)").await;
        asked
            .writes("MATCH (i:item) SET i:painted, i.colour = 'red'")
            .await;
        assert_eq!(
            asked.sql("SELECT colour FROM painted").await,
            [[text("red")]]
        );
    });
}

/// Writes rows, ever more of them, and says how many were refused.
async fn busy(cluster: &Cluster, who: i64) -> usize {
    // It goes on with the names that it knows at first.
    let queries = Queries::new(cluster);
    let mut refused = 0_usize;
    for nth in 0..12 {
        let id = who * 100 + nth;
        let named = if nth % 3 == 0 { "" } else { ", name: 'N'" };
        let query = format!("INSERT (:person {{no: {id}{named}}})");
        match queries.gql(HERE, &query, &BTreeMap::new()).await {
            Ok(_) => {}
            Err(Unanswered::Breach { .. }) => refused += 1,
            Err(error) => panic!("{query}: {error}"),
        }
    }
    refused
}

//= docs/tables.md#tables
//# Others go on reading and writing meanwhile.
#[test]
fn a_table_is_declared_while_others_write() {
    for seed in 310..313 {
        over(seed, async |cluster| {
            let asked = Asked(cluster);
            let table = "CREATE TABLE person (no INTEGER PRIMARY KEY, \
                         name TEXT NOT NULL DEFAULT 'none', age INTEGER NOT NULL DEFAULT 18)";
            let widen = "ALTER TABLE person ADD COLUMN level INTEGER NOT NULL DEFAULT 1";
            let declare = async {
                asked.does(table).await;
                asked.does(widen).await;
            };
            let (first, second, ()) =
                Box::pin(join3(busy(cluster, 1), busy(cluster, 2), declare)).await;
            assert_eq!((first, second), (0, 0), "there is a default for each");
            let rows = "SELECT count(*), count(no), count(name), count(age), count(level) \
                        FROM person WHERE age = 18 AND level = 1";
            assert_eq!(asked.sql(rows).await, [[(); 5].map(|()| Value::Int64(24))]);
        });
    }
}

#[test]
fn a_table_that_cannot_be_leaves_nothing_behind_while_others_write() {
    for seed in 320..323 {
        over(seed, async |cluster| {
            let asked = Asked(cluster);
            let declared = async {
                match asked.ask(Text::sql(PERSON)).await {
                    Ok(_) => true,
                    Err(Unanswered::Breach { .. }) => false,
                    Err(error) => panic!("{error}"),
                }
            };
            let (first, second, is_declared) =
                Box::pin(join3(busy(cluster, 1), busy(cluster, 2), declared)).await;
            let count = asked
                .gql("MATCH (p:person) RETURN count(*), count(p.name)")
                .await;
            let [all, named] = [&count[0][0], &count[0][1]].map(Clone::clone);
            assert_eq!(named, Value::Int64(16));
            if is_declared {
                assert_eq!(all, named, "nobody has no name");
                assert_eq!(first + second, 8);
            } else {
                asked.writes("INSERT (:person)").await;
            }
        });
    }
}

#[test]
fn a_node_that_is_there_becomes_a_row_of_another_table() {
    over(311, async |cluster| {
        let asked = Asked(cluster);
        asked
            .does("CREATE TABLE person (no INTEGER PRIMARY KEY)")
            .await;
        asked
            .does("CREATE TABLE worker (pay INTEGER NOT NULL)")
            .await;
        asked.does("INSERT INTO person VALUES (1)").await;
        let ids = asked.sql("SELECT _id FROM person").await;
        let Some([Value::Uint64(id)]) = ids.first().map(Vec::as_slice) else {
            panic!("{ids:?}");
        };
        let hired = format!("INSERT INTO worker (_id, pay) VALUES ({id}, 5)");
        asked.does(&hired).await;
        let both = "MATCH (n:person&worker) RETURN n.no AS no, n.pay AS pay";
        assert_eq!(asked.gql(both).await, [[Value::Int32(1), Value::Int32(5)]]);
        for none in [
            hired.as_str(),
            "INSERT INTO worker (_id, pay) VALUES (5, 5)",
            "INSERT INTO worker (_id, pay) VALUES (NULL, 5)",
        ] {
            asked.sql_fails(none, "no node outside the table").await;
        }
        asked.writes("OPTIONAL MATCH (n:nobody) SET n:worker").await;
    });
}

/// The one integer in each of `rows`.
fn numbers(rows: &[Vec<Value>]) -> Vec<i64> {
    let numbers = rows.iter().map(|row| match row.as_slice() {
        [Value::Int64(number)] => *number,
        [Value::Int32(number)] => i64::from(*number),
        [Value::Int16(number)] => i64::from(*number),
        other => panic!("{other:?}"),
    });
    numbers.collect()
}

//= docs/tables.md#numbers-and-uuids
//# No number repeats
#[test]
fn a_column_numbers_the_rows_that_say_nothing_of_it() {
    over(121, async |cluster| {
        let asked = Asked(cluster);
        asked
            .does("CREATE TABLE item (no SERIAL PRIMARY KEY, name TEXT)")
            .await;
        // Whoever goes on asking has some numbers left from before.
        let queries = Queries::new(cluster);
        let none = BTreeMap::new();
        for name in ["a", "b", "c", "d"] {
            let text = format!("INSERT INTO item (name) VALUES ('{name}')");
            let made = queries.ask(HERE, Text::sql(&text), &none).await;
            assert!(made.is_ok(), "{made:?}");
        }
        let all = asked.sql("SELECT no FROM item ORDER BY name").await;
        assert_eq!(numbers(&all), [1, 2, 3, 4]);
        // Those that were taken ahead are left out by others.
        let more = "INSERT INTO item (name) VALUES ('e'), ('f'), ('g') RETURNING no";
        assert_eq!(numbers(&asked.sql(more).await), [8, 9, 10]);
        asked.writes("INSERT (:item {name: 'h'})").await;
        let last = asked.sql("SELECT no FROM item WHERE name = 'h'").await;
        assert_eq!(numbers(&last), [11]);
        // One that says a number has that, and the count does not mind.
        asked
            .does("INSERT INTO item (no, name) VALUES (12, 'i')")
            .await;
        let taken = "INSERT INTO item (name) VALUES ('j')";
        asked.sql_fails(taken, "only one may").await;
        asked.does(taken).await;
        let next = asked.sql("SELECT no FROM item WHERE name = 'j'").await;
        assert_eq!(numbers(&next), [13]);
    });
}

#[test]
fn a_column_that_always_numbers_takes_no_other_number() {
    over(122, async |cluster| {
        let asked = Asked(cluster);
        asked
            .does(
                "CREATE TABLE item (no SMALLINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, \
                 name TEXT)",
            )
            .await;
        let refused = "INSERT INTO item (no, name) VALUES (1, 'a')";
        asked.sql_fails(refused, "takes no value but its own").await;
        asked
            .does("INSERT INTO item (no, name) VALUES (DEFAULT, 'a')")
            .await;
        asked.does("INSERT INTO item DEFAULT VALUES").await;
        asked.does("UPDATE item SET name = 'b' WHERE no = 1").await;
        let changed = "UPDATE item SET no = 7 WHERE no = 1";
        asked.sql_fails(changed, "for good").await;
        let all = asked.sql("SELECT no FROM item ORDER BY no").await;
        assert_eq!(numbers(&all), [1, 2]);
    });
}

#[test]
fn a_new_column_numbers_what_is_there_and_counts_anew_each_time() {
    over(123, async |cluster| {
        let asked = Asked(cluster);
        asked
            .writes("INSERT (:Item {name: 'a'}), (:Item {name: 'b'})")
            .await;
        asked.does("CREATE TABLE item (name TEXT)").await;
        for _ in 0..2 {
            asked.does("ALTER TABLE item ADD COLUMN no BIGSERIAL").await;
            let all = asked.sql("SELECT no FROM item ORDER BY no").await;
            assert_eq!(numbers(&all), [1, 2]);
            let made = asked
                .sql("INSERT INTO item (name) VALUES ('c') RETURNING no")
                .await;
            assert_eq!(numbers(&made), [3]);
            asked.does("DELETE FROM item WHERE name = 'c'").await;
            asked.does("ALTER TABLE item DROP COLUMN no").await;
            asked.writes("MATCH (i:Item) REMOVE i.no").await;
        }
        // What is there already is not given again.
        asked
            .writes("MATCH (i:Item {name: 'a'}) SET i.no = 40")
            .await;
        asked
            .does("ALTER TABLE item ADD COLUMN no INTEGER GENERATED BY DEFAULT AS IDENTITY UNIQUE")
            .await;
        let all = numbers(&asked.sql("SELECT no FROM item ORDER BY no").await);
        assert!(matches!(*all, [40, next] if next > 40), "{all:?}");
    });
}

/// How many columns the space keeps how far they counted.
async fn counts_kept(cluster: &Cluster) -> usize {
    // They lie apart, by the first three bytes of each.
    let called = group::numbers(&[]).split_off(3);
    let is_count = |(key, _): &(Vec<u8>, _)| {
        let own = key.get(3..);
        own.is_some_and(|own| own.starts_with(&called))
    };
    let mut counts = 0;
    for (from, to) in [
        (Vec::new(), End::Before(slot(MIDDLE))),
        (slot(MIDDLE), End::Unbounded),
    ] {
        let half = Span::new(from, to).unwrap();
        let half = Direct::new(cluster).range(HERE, &half).await.unwrap();
        counts += half.iter().filter(|held| is_count(held)).count();
    }
    counts
}

#[test]
fn each_column_that_numbers_rows_counts_by_itself_until_it_goes() {
    over(126, async |cluster| {
        let asked = Asked(cluster);
        asked
            .does("CREATE TABLE item (no SERIAL, name TEXT, also SERIAL)")
            .await;
        asked
            .does("INSERT INTO item (name) VALUES ('a'), ('b')")
            .await;
        for column in ["no", "also"] {
            let all = format!("SELECT {column} FROM item ORDER BY {column}");
            assert_eq!(numbers(&asked.sql(&all).await), [1, 2], "{column}");
        }
        assert_eq!(counts_kept(cluster).await, 2);
        asked.does("ALTER TABLE item DROP COLUMN also").await;
        assert_eq!(counts_kept(cluster).await, 1);
        asked.does("DELETE FROM item").await;
        asked.does("DROP TABLE item").await;
        assert_eq!(counts_kept(cluster).await, 0, "nothing is left of them");
    });
}

#[test]
fn a_column_that_changes_counts_on_as_long_as_it_numbers_the_rows() {
    over(148, async |cluster| {
        let asked = Asked(cluster);
        asked
            .does("CREATE TABLE item (no SMALLSERIAL, name TEXT)")
            .await;
        let another = "INSERT INTO item (name) VALUES ('a')";
        asked.does(another).await;
        for change in ["DROP NOT NULL", "TYPE INTEGER"] {
            let change = format!("ALTER TABLE item ALTER COLUMN no {change}");
            asked.does(&change).await;
            asked.does(another).await;
            assert_eq!(counts_kept(cluster).await, 1, "{change}");
        }
        let all = asked.sql("SELECT no FROM item ORDER BY no").await;
        assert_eq!(numbers(&all), [1, 2, 3]);
        asked
            .does("ALTER TABLE item ALTER COLUMN no DROP DEFAULT")
            .await;
        assert_eq!(counts_kept(cluster).await, 0, "it numbers them no more");
    });
}

#[test]
fn a_key_that_rows_do_not_keep_leaves_its_columns_as_they_were() {
    over(149, async |cluster| {
        let asked = Asked(cluster);
        asked.does("CREATE TABLE item (no INTEGER)").await;
        asked.does("INSERT INTO item (no) VALUES (1), (1)").await;
        asked
            .sql_fails("ALTER TABLE item ADD PRIMARY KEY (no)", "only one may")
            .await;
        asked.does("INSERT INTO item (no) VALUES (NULL)").await;
    });
}

/// The one UUID in each of `rows`.
fn uuids(rows: &[Vec<Value>]) -> Vec<Uuid> {
    let uuids = rows.iter().map(|row| match row.as_slice() {
        [Value::Uuid(uuid)] => *uuid,
        other => panic!("{other:?}"),
    });
    uuids.collect()
}

#[test]
fn each_row_has_a_uuid_of_its_own() {
    over(124, async |cluster| {
        let asked = Asked(cluster);
        asked
            .writes("INSERT (:Item {no: 1}), (:Item {no: 2}), (:Item {no: 3})")
            .await;
        asked.does("CREATE TABLE item (no INTEGER)").await;
        for column in [
            "a UUID DEFAULT gen_random_uuid()",
            "b UUID DEFAULT uuidv7()",
        ] {
            let added = format!("ALTER TABLE item ADD COLUMN {column}");
            asked.does(&added).await;
        }
        asked
            .does("INSERT INTO item (no) VALUES (4), (5), (6), (7), (8)")
            .await;
        asked.does("INSERT INTO item (no) VALUES (9)").await;
        for (column, version) in [("a", 4), ("b", 7)] {
            let all = format!("SELECT {column} FROM item ORDER BY no");
            let all = uuids(&asked.sql(&all).await);
            let apart: BTreeSet<_> = all.iter().collect();
            assert_eq!((all.len(), apart.len()), (9, 9), "{all:?}");
            for uuid in &all {
                assert_eq!(uuid.into_bytes()[6] >> 4, version, "{uuid}");
            }
            // What was there before is in no order, nor are random ones,
            // but for chance.
            let made = &all[3..];
            assert!(version == 4 || made.is_sorted(), "{made:?}");
        }
        asked
            .does("CREATE TABLE user (id UUID PRIMARY KEY DEFAULT gen_random_uuid(), no INTEGER)")
            .await;
        let made = "INSERT INTO user (no) VALUES (1), (2), (3) RETURNING id";
        for uuid in uuids(&asked.sql(made).await) {
            let one = format!("SELECT id FROM user WHERE id = '{uuid}'");
            assert_eq!(uuids(&asked.sql(&one).await), [uuid]);
            let twice = format!("INSERT INTO user (id) VALUES ('{uuid}')");
            asked.sql_fails(&twice, "only one may").await;
        }
    });
}

/// Beside a name that nothing has, before and after.
#[test]
fn whoever_knew_a_label_before_reads_it_as_it_is_declared_now() {
    over(125, async |cluster| {
        let asked = Asked(cluster);
        asked
            .writes("INSERT (:item {id: 5})-[:near]->(:item {id: 6}), (:other {no: 1})")
            .await;
        let queries = Queries::new(cluster);
        let none = BTreeMap::new();
        let read = async || {
            let text =
                Text::sql("SELECT near.src, other.nothing FROM near JOIN other ON other.no = 1");
            let answer = queries.ask(HERE, text, &none).await.unwrap();
            answer.rows().to_vec()
        };
        let own = asked.sql("SELECT _src, NULL FROM near").await;
        assert_eq!(read().await, own);
        asked
            .does("CREATE TABLE item (id INTEGER PRIMARY KEY)")
            .await;
        asked
            .does("CREATE EDGE TABLE near (FROM item TO item)")
            .await;
        assert_eq!(read().await, [[Value::Int32(5), Value::Null]]);
    });
}

/// Of a statement whose names were all there before.
#[test]
fn whoever_finds_by_an_index_reads_a_table_as_it_is_declared_now() {
    over(126, async |cluster| {
        let asked = Asked(cluster);
        asked.does(PERSON).await;
        asked
            .does("INSERT INTO person (no, name) VALUES (1, 'Ann')")
            .await;
        let queries = Queries::new(cluster);
        let none = BTreeMap::new();
        let read = async || {
            let text = Text::sql("SELECT * FROM person WHERE no = 1");
            let answer = queries.ask(HERE, text, &none).await.unwrap();
            answer.rows().to_vec()
        };
        let known = [Value::Int32(1), text("Ann"), Value::Int16(18)];
        assert_eq!(read().await, [&known[..]]);
        asked
            .does("ALTER TABLE person ADD COLUMN level BIGINT NOT NULL DEFAULT 7")
            .await;
        asked
            .does("CREATE TABLE item (id INTEGER PRIMARY KEY)")
            .await;
        let now = [&known[..], &[Value::Int64(7)]].concat();
        assert_eq!(read().await, [now]);
    });
}
