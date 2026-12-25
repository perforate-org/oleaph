//! An app that asks of the graph without GQL.

use std::collections::BTreeMap;

use oleaph_client::{Direct, Error};
use oleaph_gql::Statement;
use oleaph_graph::GlobalVertexId;
use oleaph_query::{Queries, Text, Value, frame};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_sim::Cluster;
use oleaph_storage::{Call, Interpreted};
use openraft_rt_sim::SimRuntime;

use super::{ENGINES, app, cluster, refused};
use crate::graph::HERE;

/// What a call of the app's `procedure` that asks `frames`, and may write,
/// comes to.
async fn edit(
    cluster: &Cluster,
    procedure: &str,
    frames: Vec<Vec<u8>>,
) -> Result<Interpreted, Error> {
    let call = Call::app(app(), procedure.into(), Vec::new(), frames);
    Direct::new(cluster).run_call(HERE, &call).await
}

/// A frame of the kind `kind` about `nodes`, with `rest` after them.
fn of(kind: u8, nodes: &[GlobalVertexId], rest: &[u8]) -> Vec<u8> {
    let ids = nodes.iter().flat_map(|node| node.to_bits().to_le_bytes());
    let mut frame = vec![kind];
    frame.extend(ids);
    frame.extend_from_slice(rest);
    frame
}

fn text(text: &str) -> Vec<u8> {
    let mut laid = u32::try_from(text.len()).unwrap().to_le_bytes().to_vec();
    laid.extend_from_slice(text.as_bytes());
    laid
}

fn record(name: &str, value: Value) -> Vec<u8> {
    let fields = vec![(name.to_owned(), value)];
    Value::Record(fields).to_binary_bytes().unwrap()
}

/// What the namespace itself answers to the statement of `frame`.
async fn answered(cluster: &Cluster, frame: &[u8]) -> Interpreted {
    let statement = Statement::decode(frame).unwrap();
    let (text, parameters) = statement.query();
    let answer = Queries::new(cluster).ask(HERE, text, parameters).await;
    Interpreted::Replied(frame::answer(&answer.unwrap()).unwrap())
}

/// Two nodes, on two shards.
async fn apart(cluster: &Cluster) -> [GlobalVertexId; 2] {
    let mut nodes = Vec::new();
    for _ in 0..2 {
        let add = Statement::add_node(&[], &BTreeMap::new(), &[]);
        let (text, parameters) = add.query();
        let added = Queries::new(cluster).ask(HERE, text, parameters).await;
        let added = added.unwrap();
        let [Value::Uint64(bits)] = added.rows()[0].as_slice() else {
            panic!("{added:?}")
        };
        nodes.push(GlobalVertexId::from_bits(*bits).unwrap());
    }
    let nodes: [_; 2] = nodes.try_into().unwrap();
    assert_ne!(nodes[0].vgp(), nodes[1].vgp(), "on two shards");
    nodes
}

#[test]
fn an_app_changes_nodes_and_edges_across_shards_by_their_names() {
    SimRuntime::with_seed(96).block_on(async {
        let cluster = cluster(96, "write-graph").await;
        for engine in ENGINES {
            let [a, b] = apart(&cluster).await;
            let knows = text("KNOWS");
            let one = 1_u32.to_le_bytes();
            let along: Vec<_> = [&[0][..], &one, &knows].concat();
            let since = [knows.clone(), record("since", Value::Int64(2020))].concat();
            let edges = [&[10][..], &one, &a.to_bits().to_le_bytes(), &along].concat();
            let linked = of(12, &[a, b], &knows);
            let shown = [&[8][..], &one, &b.to_bits().to_le_bytes()].concat();
            let changes = [
                of(3, &[a, b], &since),
                of(5, &[b], &record("name", Value::Text("bob".into()))),
                of(6, &[b], &[&one[..], &text("Person")].concat()),
            ];
            // Within the call, each sees what those before it changed.
            for look in [&edges, &linked, &shown] {
                let asked = changes.iter().chain([look]).cloned().collect();
                let within = edit(&cluster, engine, asked).await;
                let after = answered(&cluster, look).await;
                assert_eq!(within, Ok(after), "{engine}: {look:?}");
                let removed = edit(&cluster, engine, vec![of(4, &[a, b], &knows)]).await;
                assert!(
                    matches!(removed, Ok(Interpreted::Replied(_))),
                    "{removed:?}"
                );
            }
            let there = Queries::new(&cluster)
                .read(
                    HERE,
                    Text::gql("MATCH (p:Person {name: 'bob'}) RETURN count(*) AS many"),
                    &BTreeMap::new(),
                )
                .await
                .unwrap();
            assert_eq!(there.rows(), [[Value::Int64(1)]], "{engine}");
            let gone = edit(&cluster, engine, vec![of(2, &[b], &[])]).await;
            assert!(matches!(gone, Ok(Interpreted::Replied(_))), "{gone:?}");
        }
    });
}

#[test]
fn an_app_that_changes_a_node_that_is_not_there_changes_nothing() {
    SimRuntime::with_seed(97).block_on(async {
        let cluster = cluster(97, "write-graph").await;
        let [here, gone] = apart(&cluster).await;
        for engine in ENGINES {
            let _removed = edit(&cluster, engine, vec![of(2, &[gone], &[])]).await;
            let name = record("name", Value::Text("ann".into()));
            let asked = vec![of(5, &[here], &name), of(5, &[gone], &name)];
            let failed = refused(edit(&cluster, engine, asked).await);
            let statement = Statement::decode(&of(5, &[gone], &name)).unwrap();
            let (text, parameters) = statement.query();
            let none = Queries::new(&cluster).ask(HERE, text, parameters).await;
            assert_eq!(none.unwrap().rows(), [[Value::Int64(0)]]);
            assert!(failed.contains("node"), "{engine}: {failed}");
            let named = "MATCH (n) WHERE n.name = 'ann' RETURN count(*) AS many";
            let named = Queries::new(&cluster)
                .read(HERE, Text::gql(named), &BTreeMap::new())
                .await;
            assert_eq!(named.unwrap().rows(), [[Value::Int64(0)]], "{engine}");
        }
    });
}
