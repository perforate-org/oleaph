//! An app that finds nodes and edges by indexes.

use std::collections::BTreeMap;

use oleaph_client::Direct;
use oleaph_query::{Queries, Text, Value, frame};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_sim::Cluster;
use oleaph_storage::{Call, End, Interpreted, Span, WriteBatch};
use openraft_rt_sim::SimRuntime;

use super::{ENGINES, app, asked, call, cluster, market};
use crate::graph::{HERE, MIDDLE, slot};

/// Queries that indexes answer.
const SOUGHT: [&str; 4] = [
    "MATCH (p:Person) WHERE p.name = 'bob' RETURN p.name AS name, p.age AS age",
    "MATCH (i:Item) WHERE i.price >= 12 AND i.price < 41 RETURN i.name AS name ORDER BY name",
    "MATCH (a)-[f:FOLLOWS]->(b) WHERE f.since = 'ann' RETURN b.name AS name ORDER BY name",
    "FOR name IN ['ann', 'cho', 'eve'] MATCH (p:Person) WHERE p.name = name \
     RETURN p.name AS name ORDER BY name",
];

/// That every engine answers each of `texts` as the space does, which finds
/// so many rows as is `right`.
async fn same<const N: usize>(cluster: &Cluster, texts: [&str; N], right: fn(usize) -> bool) {
    let queries = Queries::new(cluster);
    let none = BTreeMap::new();
    for text in texts {
        let wanted = queries.read(HERE, Text::gql(text), &none).await.unwrap();
        assert!(right(wanted.rows().len()), "{text}: {wanted:?}");
        let wanted = Interpreted::Replied(frame::answer(&wanted).unwrap());
        for engine in ENGINES {
            let answered = call(cluster, engine, vec![asked(text, &none)]).await;
            assert_eq!(answered.as_ref(), Ok(&wanted), "{engine}: {text}");
        }
    }
}

async fn change(cluster: &Cluster, text: &str) {
    let queries = Queries::new(cluster);
    let _made = queries.gql(HERE, text, &BTreeMap::new()).await.unwrap();
}

/// [`market`], with the other indexes for [`SOUGHT`].
async fn indexed(cluster: &Cluster) {
    market(cluster).await;
    for text in [
        "CREATE INDEX prices FOR (i:Item) ON (i.price)",
        "CREATE INDEX since FOR ()-[f:FOLLOWS]->() ON (f.since)",
    ] {
        change(cluster, text).await;
    }
}

/// Queries that the indexes of the edges of each node answer.
const BESIDE: [&str; 4] = [
    "MATCH (a:Person {name: 'ann'})-[f:FOLLOWS]->(b) \
     RETURN b.name AS name, f.at AS at ORDER BY f.at DESC LIMIT 2",
    "MATCH (a:Person {name: 'ann'})-[f:FOLLOWS]->(b) \
     RETURN b.name AS name ORDER BY f.at LIMIT 1",
    "MATCH (a:Person {name: 'ann'})-[f:FOLLOWS]->(b) WHERE f.at >= 2 AND f.at < 4 \
     RETURN b.name AS name ORDER BY name",
    "MATCH (b:Person {name: 'eve'})<-[f:FOLLOWS]-(a) \
     RETURN a.name AS name ORDER BY f.at DESC LIMIT 1",
];

/// People who follow others since a number, with an index of the edges at
/// either end of each.
async fn followed(cluster: &Cluster) {
    for text in [
        "INSERT (:Person {name: 'ann'}), (:Person {name: 'bob'}), (:Person {name: 'cho'}), \
         (:Person {name: 'dan'}), (:Person {name: 'eve'})",
        "FOR one IN [{to: 'bob', at: 3}, {to: 'cho', at: 1}, {to: 'dan', at: 4}, \
         {to: 'eve', at: 2}] MATCH (a:Person {name: 'ann'}), (b:Person) WHERE b.name = one.to \
         INSERT (a)-[:FOLLOWS {at: one.at}]->(b)",
        "MATCH (a:Person {name: 'bob'}), (b:Person {name: 'eve'}) \
         INSERT (a)-[:FOLLOWS {at: 9}]->(b)",
        "CREATE INDEX people FOR (p:Person) ON (p.name)",
        "CREATE INDEX following FOR (a)-[f:FOLLOWS]->() ON (a, f.at)",
        "CREATE INDEX followers FOR (b)<-[f:FOLLOWS]-() ON (b, f.at)",
    ] {
        change(cluster, text).await;
    }
}

/// Takes all entries out of the indexes that `lie` so, which none does but
/// this.
async fn emptied(cluster: &Cluster, lie: impl Fn(&[u8]) -> bool) {
    let client = Direct::new(cluster);
    let mut keys = Vec::new();
    // Each is of one of the two shards.
    let middle = slot(MIDDLE);
    for (from, to) in [(&b"\xFF"[..], middle.as_slice()), (&middle, b"\xFF\xFFY")] {
        let span = Span::new(from, End::Before(to.to_vec())).unwrap();
        let entries = client.range(HERE, &span).await.unwrap();
        keys.extend(entries.into_iter().map(|(key, _)| key));
    }
    keys.retain(|key| lie(key));
    assert!(!keys.is_empty(), "there were some");
    let keys = keys.into_iter();
    let batch = keys.fold(WriteBatch::new(), WriteBatch::delete);
    let _at = client.write(HERE, batch).await.unwrap();
}

#[test]
fn an_app_finds_by_indexes_what_the_space_does() {
    SimRuntime::with_seed(88).block_on(async {
        let cluster = cluster(88, "read-graph").await;
        indexed(&cluster).await;
        same(&cluster, SOUGHT, |found| found > 0).await;
        emptied(&cluster, |key| key.starts_with(b"\xFF\xFFX")).await;
        same(&cluster, SOUGHT, |found| found == 0).await;
    });
}

/// Apps find beside a node what the space does, and nothing where the
/// indexes there have none: they read those, and walk no edge.
#[test]
fn an_app_finds_the_newest_edges_of_a_node_by_the_index_beside_it() {
    SimRuntime::with_seed(90).block_on(async {
        let cluster = cluster(90, "read-graph").await;
        followed(&cluster).await;
        same(&cluster, BESIDE, |found| found > 0).await;
        emptied(&cluster, |key| {
            key.starts_with(b"\xFF\xFE") && key.get(6) == Some(&b'X')
        })
        .await;
        same(&cluster, BESIDE, |found| found == 0).await;
    });
}

#[test]
fn an_app_finds_the_newest_edges_as_its_call_left_them() {
    SimRuntime::with_seed(91).block_on(async {
        let cluster = cluster(91, "write-graph").await;
        followed(&cluster).await;
        let none = BTreeMap::new();
        for engine in ENGINES {
            let queries = [
                "MATCH (a:Person {name: 'ann'})-[f:FOLLOWS]->(b) WHERE f.at = 4 DELETE f",
                "MATCH (a:Person {name: 'ann'}), (b:Person {name: 'dan'}) \
                 INSERT (a)-[:FOLLOWS {at: 2.5}]->(b)",
                BESIDE[0],
            ];
            let asks = queries.map(|text| asked(text, &none)).to_vec();
            let call = Call::app(app(), engine.into(), Vec::new(), asks);
            let answered = Direct::new(&cluster).run_call(HERE, &call).await;
            assert!(
                matches!(answered, Ok(Interpreted::Replied(_))),
                "{engine}: {answered:?}"
            );
            let reader = Queries::new(&cluster);
            let wanted = reader
                .read(HERE, Text::gql(BESIDE[0]), &none)
                .await
                .unwrap();
            let names = wanted.rows().iter().map(|row| row[0].clone());
            let two = ["bob", "dan"].map(|name| Value::Text(name.into()));
            assert_eq!(names.collect::<Vec<_>>(), two, "{engine}");
            let wanted = Interpreted::Replied(frame::answer(&wanted).unwrap());
            assert_eq!(answered, Ok(wanted), "{engine}");
            change(
                &cluster,
                "MATCH (a:Person {name: 'ann'})-[f:FOLLOWS]->(b:Person {name: 'dan'}) \
                 SET f.at = 4",
            )
            .await;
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
                .read(HERE, Text::gql(text), &name)
                .await
                .unwrap();
            assert_eq!(wanted.rows(), [vec![Value::Int64(10)]], "{engine}");
            let wanted = Interpreted::Replied(frame::answer(&wanted).unwrap());
            assert_eq!(answered, Ok(wanted), "{engine}");
        }
    });
}
