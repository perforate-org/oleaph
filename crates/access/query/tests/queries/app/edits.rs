//! An app that changes the graph by GQL.

use std::collections::BTreeMap;

use futures_util::future::join_all;
use oleaph_client::{Direct, Error};
use oleaph_query::{Queries, Text, Value, frame};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_sim::Cluster;
use oleaph_storage::{Call, Interpreted};
use openraft_rt_sim::SimRuntime;

use super::{ENGINES, app, asked, cluster, refused, whole};
use crate::graph::HERE;

/// What a call of the app's `procedure` that asks `queries`, and may write,
/// comes to.
async fn edit(cluster: &Cluster, procedure: &str, queries: &[&str]) -> Result<Interpreted, Error> {
    let queries = queries.iter().map(|text| asked(text, &BTreeMap::new()));
    let call = Call::app(app(), procedure.into(), Vec::new(), queries.collect());
    Direct::new(cluster).run_call(HERE, &call).await
}

/// Edits, each of which goes on from what those before it left, with names
/// that are new, properties, indexes and edges of all kinds.
const EDITS: [&str; 12] = [
    "INSERT (:Shop {name: 'north', since: 2019})-[:SELLS {price: 9}]->(:Thing {name: 'cup'})",
    "INSERT (s:Shop {name: 'south'}) RETURN s.name AS name",
    "MATCH (s:Shop), (t:Thing) WHERE s.name = 'south' \
     INSERT (s)-[:SELLS {price: 7}]->(t), (s)-[:SELLS]->(t), (s)-[:NEAR]->(s) RETURN t.name AS name",
    "MATCH (s:Shop) SET s.open = true, s:Known RETURN count(*) AS many",
    "MATCH (s:Shop {name: 'north'}) SET s.name = 'polar' REMOVE s.since RETURN s.name AS name",
    "MATCH (s:Shop)-[e:SELLS]->(t) WHERE e.price = 7 SET e.price = 8 RETURN e.price AS price",
    "INSERT (:Shop {name: 'north'}), (:Thing {name: 'mat'}), (:Thing {name: 'jar'})",
    "MATCH (s:Shop {name: 'north'}), (t:Thing) INSERT (s)-[:SELLS {price: 1}]->(t)",
    "MATCH (s:Shop {name: 'south'})-[e:SELLS]->(t) DELETE e RETURN t.name AS name",
    "MATCH (t:Thing {name: 'cup'}) DETACH DELETE t",
    "MATCH (s:Known) REMOVE s:Known RETURN s.name AS name ORDER BY name",
    "INSERT (s:Shop {name: 'gone'})-[:NEAR]->(:Shop {name: 'last'}) DETACH DELETE s",
];

/// What tells how the graph is after some of [`EDITS`].
const LOOKS: [&str; 4] = [
    "MATCH (s:Shop) RETURN s.name AS name, s.since AS since, s.open AS open ORDER BY name",
    "MATCH (s)-[e:SELLS]->(t) RETURN s.name AS name, e.price AS price, t.name AS thing \
     ORDER BY name, price, thing",
    "MATCH (s:Shop) WHERE s.name >= 'n' RETURN s.name AS name ORDER BY name",
    "MATCH (s:Known) RETURN s.name AS name ORDER BY name",
];

/// Has names of shops told apart by an index.
async fn index(cluster: &Cluster) {
    let queries = Queries::new(cluster);
    let none = BTreeMap::new();
    for text in [
        "INSERT (:Shop {name: 'first'})",
        "CREATE CONSTRAINT shops FOR (s:Shop) REQUIRE s.name IS UNIQUE",
    ] {
        let _made = queries.gql(HERE, text, &none).await.unwrap();
    }
}

/// What [`LOOKS`] show.
async fn look(cluster: &Cluster) -> Vec<Vec<u8>> {
    let queries = Queries::new(cluster);
    let mut shown = Vec::new();
    for text in LOOKS {
        let seen = queries
            .read(HERE, Text::gql(text), &BTreeMap::new())
            .await
            .unwrap();
        shown.push(frame::answer(&seen).unwrap());
    }
    shown
}

/// What each of [`EDITS`] answers, and [`look`] after it, when the namespace
/// itself makes them.
async fn edited(seed: u64) -> Vec<(Vec<u8>, Vec<Vec<u8>>)> {
    let cluster = cluster(seed, "write-graph").await;
    index(&cluster).await;
    let queries = Queries::new(&cluster);
    let mut after = Vec::new();
    for text in EDITS {
        let made = queries.gql(HERE, text, &BTreeMap::new()).await.unwrap();
        after.push((frame::answer(&made).unwrap(), look(&cluster).await));
    }
    after
}

/// That the calls of `procedure` make [`EDITS`] as the namespace does: each in
/// a call of its own, and all in one.
fn makes_the_same(procedure: &str) {
    let wanted = SimRuntime::with_seed(84).block_on(edited(84));
    SimRuntime::with_seed(84).block_on(async {
        let cluster = cluster(84, "write-graph").await;
        index(&cluster).await;
        for (text, (answer, shown)) in EDITS.into_iter().zip(&wanted) {
            let made = edit(&cluster, procedure, &[text]).await;
            assert_eq!(made, Ok(Interpreted::Replied(answer.clone())), "{text}");
            assert_eq!(&look(&cluster).await, shown, "{text}");
        }
    });
    let (answer, shown) = wanted.last().unwrap();
    SimRuntime::with_seed(85).block_on(async {
        for is_split in [false, true] {
            let mut cluster = if is_split {
                cluster(85, "write-graph").await
            } else {
                whole(85, "write-graph").await
            };
            index(&cluster).await;
            let made = edit(&cluster, procedure, &EDITS).await;
            assert_eq!(
                made,
                Ok(Interpreted::Replied(answer.clone())),
                "split: {is_split}"
            );
            assert_eq!(&look(&cluster).await, shown, "split: {is_split}");
            cluster.settle().await.unwrap();
            let states = cluster.states().unwrap();
            let mut states = states.values();
            let first = states.next().unwrap();
            assert!(states.all(|state| state == first), "replicas agree");
        }
    });
}

#[test]
fn an_app_changes_the_graph_as_the_namespace_does() {
    makes_the_same("linked");
}

#[test]
fn an_app_changes_the_graph_by_the_engine_it_carries() {
    makes_the_same("carried");
}

/// The first value of the first row that `text` answers.
async fn first(cluster: &Cluster, text: &str) -> Value {
    let queries = Queries::new(cluster);
    let answer = queries
        .read(HERE, Text::gql(text), &BTreeMap::new())
        .await
        .unwrap();
    answer.rows()[0][0].clone()
}

#[test]
fn a_change_that_is_refused_leaves_nothing() {
    SimRuntime::with_seed(86).block_on(async {
        let cluster = cluster(86, "write-graph").await;
        index(&cluster).await;
        let insert = "INSERT (:Shop {name: 'other'}), (:Shop {name: 'first'})";
        for queries in [vec![insert], vec!["INSERT (:Shop {name: 'more'})", insert]] {
            let said = refused(edit(&cluster, "linked", &queries).await);
            assert!(said.contains("only one may"), "{said}");
        }
        let given = edit(&cluster, "linked", &[insert, "RETURN 1 AS one"]).await;
        assert!(matches!(given, Ok(Interpreted::Replied(_))), "{given:?}");
        let many = "MATCH (s:Shop) RETURN count(*) AS many";
        assert_eq!(
            first(&cluster, many).await,
            Value::Int64(1),
            "none was added"
        );
        let instead = ["MATCH (s:Shop {name: 'first'}) DELETE s", insert];
        let replaced = edit(&cluster, "linked", &instead).await;
        assert!(
            matches!(replaced, Ok(Interpreted::Replied(_))),
            "{replaced:?}"
        );
        assert_eq!(
            first(&cluster, many).await,
            Value::Int64(2),
            "it was let go"
        );
    });
}

#[test]
fn an_app_that_may_only_read_changes_nothing() {
    SimRuntime::with_seed(87).block_on(async {
        let cluster = cluster(87, "read-graph").await;
        let made = edit(&cluster, "linked", &["INSERT (:Shop)"]).await;
        assert!(!matches!(made, Ok(Interpreted::Replied(_))), "{made:?}");
        let many = "MATCH (s) RETURN count(*) AS many";
        assert_eq!(first(&cluster, many).await, Value::Int64(0));
    });
}

/// Calls alike at one moment draw alike, and yet no edge of a node goes by
/// the number of another; and none of them misses what another did.
#[test]
fn calls_alike_at_once_each_add_their_own() {
    SimRuntime::with_seed(88).block_on(async {
        for is_split in [false, true] {
            let cluster = if is_split {
                cluster(88, "write-graph").await
            } else {
                whole(88, "write-graph").await
            };
            let made = "INSERT (:Count {n: 0}), (:Shop)";
            let made = edit(&cluster, "linked", &[made]).await;
            assert!(matches!(made, Ok(Interpreted::Replied(_))), "{made:?}");
            let more = [
                "MATCH (c:Count) SET c.n = c.n + 1",
                "MATCH (c:Count), (s:Shop) INSERT (c)-[:OF {n: c.n}]->(s)",
            ];
            let each = join_all((0..4).map(|_| edit(&cluster, "linked", &more))).await;
            for one in each {
                assert!(matches!(one, Ok(Interpreted::Replied(_))), "{one:?}");
            }
            for (text, wanted) in [
                ("MATCH (c:Count) RETURN c.n AS n", 4),
                ("MATCH ()-[e:OF]->() RETURN count(*) AS many", 4),
                ("MATCH ()-[e:OF]->() RETURN sum(e.n) AS all", 10),
                ("MATCH ()-[e:OF]->() RETURN count(DISTINCT e.n) AS many", 4),
            ] {
                assert_eq!(first(&cluster, text).await, Value::Int64(wanted), "{text}");
            }
        }
    });
}

#[test]
fn an_app_keeps_to_the_tables() {
    SimRuntime::with_seed(87).block_on(async {
        let cluster = cluster(87, "write-graph").await;
        let queries = Queries::new(&cluster);
        for text in [
            "CREATE TABLE shop (name TEXT NOT NULL UNIQUE, since INT) STRICT",
            "CREATE EDGE TABLE near (FROM shop TO shop, metres INT NOT NULL)",
        ] {
            let _made = queries.sql(HERE, text, &[]).await.unwrap();
        }
        for engine in ENGINES {
            let made = format!(
                "INSERT (:shop {{name: '{engine}', since: 1}})\
                 -[:near {{metres: 5}}]->(:shop {{name: '{engine} 2'}})"
            );
            let made = edit(&cluster, engine, &[&made]).await;
            assert!(matches!(made, Ok(Interpreted::Replied(_))), "{made:?}");
            for (text, why) in [
                (
                    "INSERT (:shop {since: 1})",
                    "name of the table shop may not be null",
                ),
                (
                    "INSERT (:shop {name: 'x', since: 'old'})",
                    "a value for since of the table shop",
                ),
                (
                    "INSERT (:shop {name: 'x', until: 1})",
                    "the table shop has no column until",
                ),
                (
                    "MATCH (s:shop) INSERT (s)-[:near {metres: 1}]->(:Thing)",
                    "an edge of the table near may not go between these nodes",
                ),
            ] {
                let said = refused(edit(&cluster, engine, &[text]).await);
                assert!(said.contains(why), "{engine}: {text}: {said}");
            }
        }
        let rows = queries.sql(HERE, "SELECT count(*) FROM shop", &[]);
        assert_eq!(rows.await.unwrap().rows(), [[Value::Int64(4)]]);
    });
}

#[test]
fn an_app_is_told_what_time_it_is() {
    SimRuntime::with_seed(88).block_on(async {
        let cluster = cluster(88, "write-graph").await;
        let queries = Queries::new(&cluster);
        let made = "CREATE TABLE log (note TEXT, at TIMESTAMPTZ NOT NULL DEFAULT now())";
        let _made = queries.sql(HERE, made, &[]).await.unwrap();
        for engine in ENGINES {
            let noted = format!("INSERT (:log {{note: '{engine}'}})");
            let noted = edit(&cluster, engine, &[&noted]).await;
            assert!(matches!(noted, Ok(Interpreted::Replied(_))), "{noted:?}");
        }
        let query =
            "SELECT count(*) FROM log WHERE at <= now() AND at > now() - INTERVAL '1 minute'";
        let rows = queries.sql(HERE, query, &[]).await.unwrap();
        assert_eq!(rows.rows(), [[Value::Int64(2)]]);
    });
}

#[test]
fn the_rows_an_app_adds_get_numbers_and_uuids_of_their_own() {
    SimRuntime::with_seed(89).block_on(async {
        let cluster = cluster(89, "write-graph").await;
        let queries = Queries::new(&cluster);
        let made = "CREATE TABLE item (n BIGSERIAL PRIMARY KEY, u UUID DEFAULT gen_random_uuid(), v UUID DEFAULT uuidv7())";
        let _made = queries.sql(HERE, made, &[]).await.unwrap();
        let _before = queries.sql(HERE, "INSERT INTO item DEFAULT VALUES", &[]).await.unwrap();
        for engine in ENGINES {
            let two = ["INSERT (:item), (:item)", "INSERT (:item)"];
            let added = edit(&cluster, engine, &two).await;
            assert!(matches!(added, Ok(Interpreted::Replied(_))), "{added:?}");
        }
        let _after = queries.sql(HERE, "INSERT INTO item DEFAULT VALUES", &[]).await.unwrap();
        let query = "SELECT count(*), count(DISTINCT n), count(DISTINCT u), count(DISTINCT v), min(n) FROM item";
        let rows = queries.sql(HERE, query, &[]).await.unwrap();
        let [each @ .., least] = [8, 8, 8, 8, 1].map(Value::Int64);
        assert_eq!(rows.rows(), [[&each[..], &[least]].concat()]);
    });
}

#[test]
fn an_app_counts_by_a_sequence_and_has_it_go_on_from_elsewhere() {
    SimRuntime::with_seed(91).block_on(async {
        let cluster = cluster(91, "write-graph").await;
        let queries = Queries::new(&cluster);
        let made = "CREATE SEQUENCE s INCREMENT BY 5 START WITH 10";
        let _made = queries.sql(HERE, made, &[]).await.unwrap();
        for engine in ENGINES {
            for text in [
                "CALL nextval(['s']) YIELD value INSERT (:got {n: value})",
                "CALL setval(['s'], 40, TRUE) YIELD value INSERT (:got {n: value})",
                "CALL nextval(['s']) YIELD value INSERT (:got {n: value})",
                "CALL setval(['s'], 10, FALSE) YIELD value INSERT (:got {n: value})",
            ] {
                let done = edit(&cluster, engine, &[text]).await;
                assert!(matches!(done, Ok(Interpreted::Replied(_))), "{done:?}");
            }
            let got = queries
                .gql(
                    HERE,
                    "MATCH (g:got) RETURN g.n ORDER BY g.n",
                    &BTreeMap::new(),
                )
                .await;
            let wanted = [10, 10, 40, 45].map(|number| [Value::Int64(number)]);
            assert_eq!(got.unwrap().rows(), wanted);
            let none = "MATCH (g:got) DELETE g";
            let _none = queries.gql(HERE, none, &BTreeMap::new()).await.unwrap();
        }
    });
}

#[test]
fn an_app_adds_edges_that_carry_their_properties() {
    SimRuntime::with_seed(90).block_on(async {
        let cluster = cluster(90, "write-graph").await;
        let queries = Queries::new(&cluster);
        for text in [
            "CREATE TABLE stop (no INTEGER PRIMARY KEY)",
            "CREATE EDGE TABLE line (FROM stop TO stop, fare INTEGER STORAGE INLINE)",
            "INSERT INTO stop (no) VALUES (1), (2)",
        ] {
            let _done = queries.sql(HERE, text, &[]).await.unwrap();
        }
        let add = "MATCH (a:stop {no: 1}), (b:stop {no: 2}) INSERT (a)-[:line {fare: 3}]->(b)";
        let fares = "SELECT fare FROM line ORDER BY fare";
        let mut all = Vec::new();
        for engine in ENGINES {
            // Alike in one call and in another.
            for texts in [&[add, add][..], &[add]] {
                let added = edit(&cluster, engine, texts).await;
                assert!(matches!(added, Ok(Interpreted::Replied(_))), "{added:?}");
                all.extend(texts.iter().map(|_| vec![Value::Int32(3)]));
                assert_eq!(queries.sql(HERE, fares, &[]).await.unwrap().rows(), all);
            }
            let raise = "MATCH ()-[e:line]->() SET e.fare = 4";
            let gone = "MATCH ()-[e:line]->() DELETE e";
            let raised = edit(&cluster, engine, &[raise]).await;
            assert!(matches!(raised, Ok(Interpreted::Replied(_))), "{raised:?}");
            let four = vec![vec![Value::Int32(4)]; all.len()];
            assert_eq!(queries.sql(HERE, fares, &[]).await.unwrap().rows(), four);
            let taken = edit(&cluster, engine, &[gone]).await;
            assert!(matches!(taken, Ok(Interpreted::Replied(_))), "{taken:?}");
            all.clear();
            assert_eq!(queries.sql(HERE, fares, &[]).await.unwrap().rows(), all);
        }
    });
}
