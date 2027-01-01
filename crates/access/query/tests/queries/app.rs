//! An app that asks GQL and SQL within its calls, of the engine it links and of the
//! one it carries: `gql-guest/build.sh` in the tests of oleaph-wasm builds
//! both.

mod edits;
mod granted;
mod named;
mod sought;
mod tables;

use std::collections::BTreeMap;
use std::sync::Arc;

use oleaph_client::{Direct, Error};
use oleaph_query::{Queries, Text, Value, frame};
use oleaph_shard::ShardId;
use oleaph_sim::{Cluster, Faults, Outcome};
use oleaph_storage::{
    Access, AppName, Call, Command, Install, Interpreted, Language, Outcome as Applied,
};
use oleaph_wasm::{Limits, Wasm};
use openraft_rt_sim::SimRuntime;
use wasm_encoder::{ComponentSection as _, CustomSection};

use oleaph_raft::rt::AsyncRuntime as _;

use crate::graph::{HERE, MIDDLE, slot};

/// What asks each engine: the app's procedures.
const ENGINES: [&str; 2] = ["linked", "carried"];

/// What `gql-guest/build.sh` built as `file`.
fn built(file: &str) -> Vec<u8> {
    let tests = concat!(env!("CARGO_MANIFEST_DIR"), "/../../procedures/wasm/tests");
    std::fs::read(format!("{tests}/{file}")).unwrap()
}

/// `app`, carrying `engine` in its custom section.
fn carrying(mut app: Vec<u8>, engine: &[u8]) -> Vec<u8> {
    let section = CustomSection {
        name: "oleaph:gql".into(),
        data: engine.into(),
    };
    section.append_to_component(&mut app);
    app
}

fn app() -> AppName {
    "asking".parse().unwrap()
}

/// A cluster whose space is on two shards and has the app, granted
/// `grants`.
async fn cluster(seed: u64, grants: &str) -> Cluster {
    let cluster = whole(seed, grants).await;
    assert_eq!(cluster.split(&slot(MIDDLE)).await, Outcome::Acked, "split");
    cluster
}

/// As [`cluster`], on one shard.
async fn whole(seed: u64, grants: &str) -> Cluster {
    let wasm = Wasm::new(Limits::default()).unwrap();
    // Compiling the engine takes most of a minute, so the tests share what one
    // of them compiled: each runs in a process of its own.
    wasm.keep_compiled_in(concat!(env!("CARGO_TARGET_TMPDIR"), "/compiled"));
    let _given = oleaph_storage::interpret_with(Language::Wasm, Arc::new(wasm));
    let mut cluster = Cluster::start(seed, 3, Faults::default()).unwrap();
    cluster.settle().await.unwrap();
    let body = carrying(built("gql-guest.wasm"), &built("engine.wasm"));
    let installed = cluster.install(app(), body).await;
    assert!(
        matches!(installed, Some(Applied::Committed(_))),
        "{installed:?}"
    );
    let grants = Command::Install(Install::Grants {
        app: app(),
        grants: grants.parse().unwrap(),
    });
    let granted = cluster.propose_in(ShardId::FIRST, grants).await;
    assert!(
        matches!(granted, Some(Applied::Committed(_))),
        "{granted:?}"
    );
    cluster
}

/// The frame of the query `text`.
fn asked(text: &str, parameters: &BTreeMap<String, Value>) -> Vec<u8> {
    let mut frame = vec![0];
    frame.extend(u32::try_from(text.len()).unwrap().to_le_bytes());
    frame.extend_from_slice(text.as_bytes());
    let parameters = parameters.clone().into_iter().collect();
    frame.extend(Value::Record(parameters).to_binary_bytes().unwrap());
    frame
}

/// What a call of the app's `procedure` that asks `queries`, and only reads,
/// comes to.
async fn call(
    cluster: &Cluster,
    procedure: &str,
    queries: Vec<Vec<u8>>,
) -> Result<Interpreted, Error> {
    let call = Call::app(app(), procedure.into(), Vec::new(), queries).with_access(Access::Read);
    Direct::new(cluster).run_call(HERE, &call).await
}

/// Why a call that failed said that it did.
fn refused(answered: Result<Interpreted, Error>) -> String {
    let Ok(Interpreted::Failed(said)) = answered else {
        panic!("{answered:?}")
    };
    String::from_utf8(said).unwrap()
}

/// People and what they like, on both shards, with indexes of them and of the
/// edges of each.
async fn market(cluster: &Cluster) {
    let queries = Queries::new(cluster);
    let none = BTreeMap::new();
    for text in [
        "INSERT (:Person {name: 'ann', age: 31}), (:Person {name: 'bob', age: 24}), \
         (:Person&Curator {name: 'cho'}), (:Item {name: 'cup', price: 12.5}), \
         (:Item {name: 'mat', price: 40}), (:Item {name: 'jar'})",
        "MATCH (a:Person), (b:Person) WHERE a.name < b.name \
         INSERT (a)-[:FOLLOWS {since: a.name}]->(b)",
        "MATCH (a:Person), (i:Item) WHERE a.name <> 'ann' OR i.name = 'cup' \
         INSERT (a)-[:LIKES]->(i)",
        "CREATE INDEX people FOR (p:Person) ON (p.name)",
        "CREATE INDEX followed FOR (a)-[f:FOLLOWS]->() ON (a, f.since)",
    ] {
        let _made = queries.gql(HERE, text, &none).await.unwrap();
    }
}

#[test]
fn an_app_answers_as_the_space_does() {
    SimRuntime::with_seed(81).block_on(async {
        let cluster = cluster(81, "read-graph").await;
        let queries = Queries::new(&cluster);
        market(&cluster).await;
        let parameters = BTreeMap::from([("name".to_owned(), Value::Text("ann".into()))]);
        for text in [
            "RETURN 1 AS one",
            "MATCH (p:Person) RETURN p.name AS name, p.age AS age ORDER BY name",
            "MATCH (a:Person)-[f:FOLLOWS]->(b)-[:LIKES]->(i) WHERE a.name = $name \
             RETURN i.name AS item, count(*) AS many, min(f.since) AS since ORDER BY item",
            "MATCH (a)-[:LIKES]->(i:Item) RETURN i AS item, a.name AS name \
             ORDER BY i.name, name",
            "MATCH p = (a:Person)-[:FOLLOWS]->{1,3}(b) RETURN p, a.name AS name, b.name AS at \
             ORDER BY name, at, PATH_LENGTH(p) LIMIT 3",
            "MATCH (a:Person {name: $name})-[f:FOLLOWS]->(b) RETURN f.since AS since, b.name AS at \
             ORDER BY since DESC, at LIMIT 1",
            "MATCH (a:Person)-[f:FOLLOWS {since: $name}]->(b) RETURN b.name AS name ORDER BY name",
        ] {
            let wanted = queries
                .read(HERE, Text::gql(text), &parameters)
                .await
                .unwrap();
            let wanted = Interpreted::Replied(frame::answer(&wanted).unwrap());
            for engine in ENGINES.into_iter().chain(["kept"]) {
                let asked = asked(text, &parameters);
                let answered = call(&cluster, engine, vec![asked.clone(), asked]).await;
                assert_eq!(answered.as_ref(), Ok(&wanted), "{engine}: {text}");
            }
        }
    });
}

#[test]
fn an_app_is_told_why_a_query_has_no_answer() {
    SimRuntime::with_seed(82).block_on(async {
        let cluster = cluster(82, "read-graph").await;
        market(&cluster).await;
        for (text, why) in [
            ("MATCH (a", "expected"),
            ("INSERT (:Person)", "may not write"),
            ("MATCH (a:Person) RETURN 1 / 0 AS none", "zero"),
        ] {
            for engine in ENGINES {
                let answered = call(&cluster, engine, vec![asked(text, &BTreeMap::new())]).await;
                let said = refused(answered);
                assert!(said.contains(why), "{engine}: {said}");
            }
        }
    });
}

#[test]
fn an_app_reads_no_graph_it_is_not_granted() {
    SimRuntime::with_seed(83).block_on(async {
        let cluster = cluster(83, "read:users/").await;
        market(&cluster).await;
        let asked = asked("MATCH (a:Person) RETURN a.name", &BTreeMap::new());
        for engine in ENGINES.into_iter().chain(["kept"]) {
            let answered = call(&cluster, engine, vec![asked.clone()]).await;
            assert!(
                matches!(answered, Ok(Interpreted::Failed(_)) | Err(_)),
                "{engine}: {answered:?}"
            );
        }
    });
}
