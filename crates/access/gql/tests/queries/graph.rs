//! Graphs held in memory.

use std::collections::BTreeMap;
use std::convert::Infallible;

use futures_util::FutureExt as _;
use lara_graph::{EdgeLabel, NodeLabel};
use oleaph_data::{Beside, NodeId, Record, Value as _};
use oleaph_gql::{
    Answer, Answered, Broken, Catalog, Graph, Name, Named, Parsed, Query, Unfit, Value,
};
use oleaph_graph::{
    Applied, Ask, Change, Ends, GlobalVertexId, Partitions, Refusal, SharedMemory, Vgp,
};

/// The partitions of the nodes, one after another.
const PARTITIONS: [u16; 4] = [1, 9, 2, 10];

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

/// Why there is no answer.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Failed {
    #[error(transparent)]
    Unfit(#[from] Unfit),
    #[error(transparent)]
    Broken(#[from] Broken<Infallible>),
    #[error("the answer lacks a name")]
    Nameless,
}

/// A graph, what lies beside its nodes, and the names in it.
pub(crate) struct Held {
    partitions: Partitions<SharedMemory>,
    keys: BTreeMap<Vec<u8>, Vec<u8>>,
    nodes: Vec<GlobalVertexId>,
    catalog: Catalog,
}

pub(crate) fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}

impl Held {
    /// The graph of `nodes` and `links`, all of whose names are in
    /// `names`.
    pub(crate) fn new(names: &[Named], nodes: &[Node], links: &[Link]) -> Self {
        let mut held = Self {
            partitions: Partitions::default(),
            keys: BTreeMap::new(),
            nodes: Vec::new(),
            catalog: Catalog::default().learn(names).unwrap(),
        };
        for vgp in PARTITIONS {
            held.partitions.hold_new(Vgp::new(vgp)).unwrap();
        }
        for (node, vgp) in nodes.iter().zip(PARTITIONS.iter().cycle()) {
            held.add(node, Vgp::new(*vgp));
        }
        for link in links {
            let label: EdgeLabel = held.catalog.edge_label(&name(link.label)).unwrap();
            let ends = Ends::new(held.nodes[link.from], label, held.nodes[link.to]);
            let _applied = held.partitions.apply(&Change::AddEdge(ends)).unwrap();
        }
        held
    }

    fn add(&mut self, node: &Node, vgp: Vgp) {
        let labels = node.labels.iter();
        let labels = labels.map(|label| self.catalog.node_label(&name(label)).unwrap());
        let labels = labels.collect();
        let added = self.partitions.apply(&Change::AddNode { vgp, labels });
        let Applied::Added(vertex) = added.unwrap() else {
            panic!("a node is added")
        };
        self.nodes.push(vertex);
        let fields = node.properties.iter().map(|(property, value)| {
            let property = self.catalog.property(&name(property)).unwrap();
            (property, value.to_binary_bytes().unwrap())
        });
        let record = Record::of(fields).unwrap();
        let number = u32::try_from(vertex.to_bits() & u64::from(u32::MAX)).unwrap();
        let key = Beside::records().key(NodeId::new(vgp.get(), number));
        let _none = self.keys.insert(key, record.to_bytes());
    }

    /// The nodes, in the order they were given.
    pub(crate) fn nodes(&self) -> &[GlobalVertexId] {
        &self.nodes
    }

    /// What `text` finds, shown by the names in `catalog`. It never waits,
    /// for neither does the graph.
    pub(crate) fn shown_by(
        &self,
        catalog: &Catalog,
        query: &Query,
    ) -> Result<Answered, Broken<Infallible>> {
        let answered = async { query.run(self).await?.answer(catalog).await };
        answered.now_or_never().unwrap()
    }

    /// The answer to `text`.
    pub(crate) fn gql(
        &self,
        text: &str,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Failed> {
        let query = Parsed::of(text)?.resolve(&self.catalog, parameters)?;
        match self.shown_by(&self.catalog, &query)? {
            Answered::Named(answer) => Ok(answer),
            Answered::Numbered(_) => Err(Failed::Nameless),
        }
    }
}

impl Graph for Held {
    type Error = Infallible;

    async fn read<A: Ask + Send + Sync>(
        &self,
        asks: &[A],
    ) -> Result<Vec<Result<A::Found, Refusal>>, Infallible> {
        let found = asks.iter().map(|ask| {
            let found = self.partitions.read(&ask.read())?;
            Ok(A::found(found).unwrap())
        });
        Ok(found.collect())
    }

    async fn values(&self, keys: Vec<Vec<u8>>) -> Result<Vec<Option<Vec<u8>>>, Infallible> {
        Ok(keys.iter().map(|key| self.keys.get(key).cloned()).collect())
    }

    async fn vertices(&self, label: Option<NodeLabel>) -> Result<Vec<GlobalVertexId>, Infallible> {
        let carries = |vertex: &GlobalVertexId| {
            label.is_none_or(|label| {
                let labels = self.partitions.node_labels(*vertex).unwrap();
                labels.contains(&label)
            })
        };
        let mut listed: Vec<_> = self.nodes.iter().copied().filter(carries).collect();
        listed.sort_unstable();
        Ok(listed)
    }
}
