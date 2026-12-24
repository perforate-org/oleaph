//! An app that finds nodes and edges by indexes.

use std::collections::BTreeMap;

use oleaph_client::Direct;
use oleaph_query::{Queries, Value, frame};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_sim::Cluster;
use oleaph_storage::{Call, End, Interpreted, Span, WriteBatch};
use openraft_rt_sim::SimRuntime;

use super::{ENGINES, app, asked, call, cluster, market};
use crate::graph::HERE;

/// Queries that indexes answer.
const SOUGHT: [&str; 4] = [
    "MATCH (p:Person) WHERE p.name = 'bob' RETURN p.name AS name, p.age AS age",
    "MATCH (i:Item) WHERE i.price >= 12 AND i.price < 41 RETURN i.name AS name ORDER BY name",
    "MATCH (a)-[f:FOLLOWS]->(b) WHERE f.since = 'ann' RETURN b.name AS name ORDER BY name",
    "FOR name IN ['ann', 'cho', 'eve'] MATCH (p:Person) WHERE p.name = name \
     RETURN p.name AS name ORDER BY name",
];

async fn change(cluster: &Cluster, text: &str) {
    let queries = Queries::new(cluster);
    let _made = queries.gql(HERE, text, &BTreeMap::new()).await.unwrap();
}

/// [`market`], with indexes for [`SOUGHT`].
async fn indexed(cluster: &Cluster) {
    market(cluster).await;
    for text in [
        "CREATE CONSTRAINT names FOR (p:Person) REQUIRE p.name IS UNIQUE",
        "CREATE INDEX prices FOR (i:Item) ON (i.price)",
        "CREATE INDEX since FOR ()-[f:FOLLOWS]->() ON (f.since)",
    ] {
        change(cluster, text).await;
    }
}

/// Takes all entries out of the indexes, which none does but this.
async fn emptied(cluster: &Cluster) {
    let client = Direct::new(cluster);
    let span = Span::new(b"\xFF\xFFX", End::Before(b"\xFF\xFFY".to_vec())).unwrap();
    let entries = client.range(HERE, &span).await.unwrap();
    assert!(!entries.is_empty(), "there were some");
    let keys = entries.into_iter().map(|(key, _)| key);
    let batch = keys.fold(WriteBatch::new(), WriteBatch::delete);
    let _at = client.write(HERE, batch).await.unwrap();
}

#[test]
fn an_app_finds_by_indexes_what_the_namespace_does() {
    SimRuntime::with_seed(88).block_on(async {
        let cluster = cluster(88, "read-graph").await;
        indexed(&cluster).await;
        let queries = Queries::new(&cluster);
        let none = BTreeMap::new();
        for text in SOUGHT {
            let wanted = queries.read(HERE, text, &none).await.unwrap();
            assert!(!wanted.rows().is_empty(), "{text}");
            let wanted = Interpreted::Replied(frame::answer(&wanted).unwrap());
            for engine in ENGINES {
                let answered = call(&cluster, engine, vec![asked(text, &none)]).await;
                assert_eq!(answered.as_ref(), Ok(&wanted), "{engine}: {text}");
            }
        }
        emptied(&cluster).await;
        for text in SOUGHT {
            let gone = queries.read(HERE, text, &none).await.unwrap();
            assert!(gone.rows().is_empty(), "{text}: by an index");
            let gone = Interpreted::Replied(frame::answer(&gone).unwrap());
            for engine in ENGINES {
                let answered = call(&cluster, engine, vec![asked(text, &none)]).await;
                assert_eq!(answered.as_ref(), Ok(&gone), "{engine}: {text}");
            }
        }
    });
}

#[test]
fn an_app_finds_by_an_index_what_its_call_wrote() {
    SimRuntime::with_seed(89).block_on(async {
        let cluster = cluster(89, "write-graph").await;
        indexed(&cluster).await;
        for engine in ENGINES {
            let name = Value::Text(engine.into());
            let name = BTreeMap::from([("name".to_owned(), name)]);
            let queries = [
                "INSERT (:Person {name: $name, age: 9})",
                "MATCH (p:Person) WHERE p.name = $name SET p.age = 10",
                "MATCH (p:Person) WHERE p.name = $name RETURN p.age AS age",
            ];
            let queries = queries.map(|text| asked(text, &name)).to_vec();
            let call = Call::app(app(), engine.into(), Vec::new(), queries);
            let answered = Direct::new(&cluster).run_call(HERE, &call).await;
            let text = "MATCH (p:Person) WHERE p.name = $name RETURN p.age AS age";
            let wanted = Queries::new(&cluster)
                .read(HERE, text, &name)
                .await
                .unwrap();
            assert_eq!(wanted.rows(), [vec![Value::Int64(10)]], "{engine}");
            let wanted = Interpreted::Replied(frame::answer(&wanted).unwrap());
            assert_eq!(answered, Ok(wanted), "{engine}");
        }
    });
}
