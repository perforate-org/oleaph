//! Changes that look for nodes by their ids.

use std::collections::BTreeMap;

use lara_graph::NodeId;
use oleaph_client::{Basis, Direct, Error, Tries, Unmade};
use oleaph_gql::{Draft, Edit, Parsed};
use oleaph_graph::{Answer, Applied, Change, GlobalVertexId, Vgp};
use oleaph_query::{Named, Queries, Value};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_sim::Cluster;
use openraft_rt_sim::SimRuntime;

use crate::graph::{HERE, cluster, learn, name};

/// Adds a node on the first shard.
async fn add(cluster: &Cluster) -> GlobalVertexId {
    let vgp = Vgp::new(1);
    let labels = Vec::new();
    let add = Change::AddNode { vgp, labels };
    let told = Direct::new(cluster).change_graph(HERE, add).await.unwrap();
    let Answer::Applied(Applied::Added(vertex)) = told else {
        panic!("{told:?}")
    };
    vertex
}

/// The id after that of `vertex`.
fn next(vertex: GlobalVertexId) -> GlobalVertexId {
    let node = u32::try_from(vertex.to_bits() & u64::from(u32::MAX)).unwrap();
    GlobalVertexId::new(vertex.vgp(), NodeId::new(node + 1))
}

#[test]
fn nodes_are_changed_by_their_ids() {
    SimRuntime::with_seed(61).block_on(async {
        let cluster = cluster(61).await;
        let known = add(&cluster).await;
        let queries = Queries::new(&cluster);
        // The new ones come to be next to the one that is there.
        let after = GlobalVertexId::new(known.vgp(), NodeId::new(1000));
        let elsewhere = GlobalVertexId::new(Vgp::new(12), NodeId::new(0));
        let text = "OPTIONAL MATCH (a) WHERE ELEMENT_ID(a) = $id \
                    INSERT (:Seen {found: a IS NOT NULL}) \
                    RETURN a IS NOT NULL AS found";
        for (id, found) in [(known, true), (after, false), (elsewhere, false)] {
            let id = BTreeMap::from([("id".to_owned(), Value::Uint64(id.to_bits()))]);
            let answer = queries.gql(HERE, text, &id).await.unwrap();
            assert_eq!(answer.rows(), [vec![Value::Bool(found)]]);
        }
    });
}

#[test]
fn a_change_that_missed_a_node_is_not_made_once_there_is_one() {
    SimRuntime::with_seed(62).block_on(async {
        let cluster = cluster(62).await;
        let missing = next(add(&cluster).await);
        let catalog = learn(&cluster, &[Named::NodeLabel(name("Seen"))]).await;
        let id = BTreeMap::from([("id".to_owned(), Value::Uint64(missing.to_bits()))]);
        let text = "OPTIONAL MATCH (a) WHERE ELEMENT_ID(a) = $id \
                    FILTER a IS NULL INSERT (:Seen)";
        let edit = Edit::new(&Parsed::gql(text).unwrap(), &catalog, &id).unwrap();
        let basis = Basis::now(&cluster, HERE);
        let edited = Draft::of(&basis, &catalog).run(&edit).await.unwrap();
        let changes = edited.into_draft().conclude().await.unwrap();
        assert_eq!(changes.added.len(), 1);
        assert_eq!(add(&cluster).await, missing);
        let made = basis.commit(&changes, &Tries::default()).await;
        assert_eq!(made, Err(Unmade::Outrun(Error::Contended)));
    });
}
