//! Graphs written to a simulated cluster, over two shards.

use std::collections::BTreeMap;
use std::time::Duration;

use lara_graph::{EdgeLabel, NodeLabel};
use oleaph_client::Direct;
use oleaph_data::{Beside, NodeId, Record, Value as _};
use oleaph_graph::{Answer as Told, Applied, Change, Ends, GlobalVertexId, Vgp};
use oleaph_query::{Answer, Catalog, Catalogs, Name, Named, Queries, Unanswered, Value};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_shard::NamespaceId;
use oleaph_sim::{Cluster, Faults, Outcome};
use oleaph_storage::WriteBatch;
use oleaph_storage::group::Slot;
use openraft_rt_sim::SimRuntime;

pub(crate) const HERE: NamespaceId = NamespaceId::DEFAULT;
/// The partitions of the nodes, one after another: two on each shard.
const PARTITIONS: [u16; 4] = [1, 9, 2, 10];
/// The slot the second shard starts at.
const MIDDLE: u16 = 8;

/// A node: its labels, and its properties by name.
#[derive(Debug, Clone, Default)]
pub(crate) struct Node {
    pub labels: Vec<&'static str>,
    pub properties: BTreeMap<&'static str, Value>,
}

/// An edge from one node to another, by their places.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Link {
    pub from: usize,
    pub label: &'static str,
    pub to: usize,
}

pub(crate) fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}

/// Where a partition's keys begin.
pub(crate) fn slot(vgp: u16) -> Vec<u8> {
    Slot::new(vgp).unwrap().start().to_vec()
}

/// The key that keeps the properties of `vertex`.
pub(crate) fn beside(vertex: GlobalVertexId) -> Vec<u8> {
    let number = u32::try_from(vertex.to_bits() & u64::from(u32::MAX)).unwrap();
    Beside::records().key(NodeId::new(vertex.vgp().get(), number))
}

/// A cluster whose namespace is on two shards.
pub(crate) async fn cluster(seed: u64) -> Cluster {
    let mut cluster = Cluster::start(seed, 3, Faults::default()).unwrap();
    cluster.settle().await.unwrap();
    assert_eq!(cluster.split(&slot(MIDDLE)).await, Outcome::Acked, "split");
    cluster
}

/// Numbers for `names`.
pub(crate) async fn learn(cluster: &Cluster, names: &[Named]) -> Catalog {
    Catalogs::new(cluster).learn(HERE, names).await.unwrap()
}

/// Adds the graph of `nodes` and `links`, and says which node each became.
pub(crate) async fn add(
    cluster: &Cluster,
    catalog: &Catalog,
    nodes: &[Node],
    links: &[Link],
) -> Vec<GlobalVertexId> {
    let direct = Direct::new(cluster);
    let mut added = Vec::new();
    for (node, partition) in nodes.iter().zip(PARTITIONS.iter().cycle()) {
        let labels = node.labels.iter();
        let labels = labels.map(|label| catalog.node_label(&name(label)).unwrap());
        let labels: Vec<NodeLabel> = labels.collect();
        let vgp = Vgp::new(*partition);
        let change = Change::AddNode { vgp, labels };
        let told = direct.change_graph(HERE, change).await.unwrap();
        let Told::Applied(Applied::Added(vertex)) = told else {
            panic!("{told:?}")
        };
        added.push(vertex);
        let fields = node.properties.iter().map(|(property, value)| {
            let property = catalog.property(&name(property)).unwrap();
            (property, value.to_binary_bytes().unwrap())
        });
        let record = Record::of(fields).unwrap();
        let key = beside(vertex);
        let batch = WriteBatch::new().put(key, record.to_bytes());
        direct.store(HERE, batch).await.unwrap();
    }
    for link in links {
        let label: EdgeLabel = catalog.edge_label(&name(link.label)).unwrap();
        let ends = Ends::new(added[link.from], label, added[link.to]);
        let told = direct
            .change_graph(HERE, Change::AddEdge(ends))
            .await
            .unwrap();
        assert!(matches!(told, Told::Applied(_)), "{told:?}");
    }
    added
}

/// The answer to `text`, which must come in a time that is long for any
/// query of these: one that waits for good would hold up its test alike.
pub(crate) async fn ask(
    queries: &Queries<'_, Cluster>,
    text: &str,
    parameters: &BTreeMap<String, Value>,
) -> Result<Answer, Unanswered> {
    let answer = queries.gql(HERE, text, parameters);
    let answer = SimRuntime::timeout(Duration::from_secs(60), answer).await;
    answer.unwrap_or_else(|_| panic!("{text}: no answer"))
}
