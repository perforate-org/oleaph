//! A prototype: loads a code graph, as `tools/extract.py` writes one, into
//! a namespace of a running cluster, for `tools/impact.py` to ask in GQL.
//!
//! ```text
//! code-graph --dir <client dir> --peer <n>=<addr>,<key> [--namespace <name>] < graph.jsonl
//! ```
//!
//! It adds to what the namespace holds: load into an empty one.

use std::collections::BTreeMap;
use std::io::{BufRead as _, Write as _};
use std::process::ExitCode;
use std::time::Instant;

use futures_util::stream::{self, StreamExt as _, TryStreamExt as _};
use lara_graph::NodeLabel;
use oleaph_client::{Direct, Shards};
use oleaph_data::{Beside, NodeId, Record, Value as _};
use oleaph_graph::{Answer, Applied, Change, Ends, GlobalVertexId, Vgp};
use oleaph_node::args::{self, Invocation};
use oleaph_query::{Catalog, Catalogs, Name, Named, Value};
use oleaph_shard::NamespaceId;
use oleaph_storage::WriteBatch;
use serde::Deserialize;

/// How many changes are under way at once.
const AT_ONCE: usize = 256;
/// How many partitions the files are spread over.
const PARTITIONS: usize = 64;

const NODE_LABELS: [&str; 6] = ["Function", "Test", "Type", "Trait", "Constant", "Macro"];
const EDGE_LABELS: [&str; 3] = ["CALLS", "USES", "MAY_RUN"];
const PROPERTIES: [&str; 6] = ["name", "path", "crate", "file", "line", "last"];

/// Whatever went wrong, to be shown.
type Failure = Box<dyn std::error::Error + Send + Sync>;

/// An item of the code.
#[derive(Debug, Deserialize)]
struct Item {
    labels: Vec<String>,
    name: String,
    path: String,
    #[serde(rename = "crate")]
    package: String,
    file: String,
    line: i64,
    last: i64,
}

/// A line of the graph's file.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Line {
    /// The next node.
    Node(Item),
    /// An edge between two nodes, by their places in the file.
    Edge(usize, String, usize),
}

#[tokio::main]
async fn main() -> ExitCode {
    let shown = match load().await {
        Ok(()) => return ExitCode::SUCCESS,
        Err(error) => writeln!(std::io::stderr(), "code-graph: {error}"),
    };
    drop(shown);
    ExitCode::FAILURE
}

async fn load() -> Result<(), Failure> {
    let (mut items, mut links) = (Vec::new(), Vec::new());
    for line in std::io::stdin().lock().lines() {
        match serde_json::from_str(&line?)? {
            Line::Node(item) => items.push(item),
            Line::Edge(from, label, to) => links.push((from, label, to)),
        }
    }

    // It joins a cluster as `oleaph mcp` does, with the same options.
    let options = std::iter::once("mcp".to_owned()).chain(std::env::args().skip(1));
    let Invocation::Mcp(joining) = args::parse(options)? else {
        return Err("not the options of a client".into());
    };
    let (_endpoint, client) = oleaph_node::client::join(&joining).await?;
    let namespace = client.resolve(joining.namespace()).await?;
    let catalog = learn(&client, namespace).await?;

    let began = Instant::now();
    let vertices = add_items(&client, namespace, &catalog, &items).await?;
    let nodes_took = began.elapsed();
    let linking = Instant::now();
    add_links(&client, namespace, &catalog, &vertices, &links).await?;
    writeln!(
        std::io::stdout(),
        "{} nodes in {nodes_took:.1?}, {} edges in {:.1?}",
        items.len(),
        links.len(),
        linking.elapsed(),
    )?;
    Ok(())
}

/// Gives the names of a code graph their numbers in `namespace`.
async fn learn<S: Shards>(shards: &S, namespace: NamespaceId) -> Result<Catalog, Failure> {
    let mut names = Vec::new();
    for label in NODE_LABELS {
        names.push(Named::NodeLabel(Name::new(label)?));
    }
    for label in EDGE_LABELS {
        names.push(Named::EdgeLabel(Name::new(label)?));
    }
    for property in PROPERTIES {
        names.push(Named::Property(Name::new(property)?));
    }
    Ok(Catalogs::new(shards).learn(namespace, &names).await?)
}

/// Adds a vertex for each of `items`, those of a file in one partition,
/// with what is known of it beside it.
async fn add_items<S: Shards>(
    shards: &S,
    namespace: NamespaceId,
    catalog: &Catalog,
    items: &[Item],
) -> Result<Vec<GlobalVertexId>, Failure> {
    let mut files = BTreeMap::new();
    let mut adding = Vec::new();
    for item in items {
        let next = files.len();
        let file = *files.entry(item.file.as_str()).or_insert(next);
        let vgp = Vgp::new(u16::try_from(file.checked_rem(PARTITIONS).unwrap_or(0))?);
        adding.push(add_item(shards, namespace, catalog, vgp, item));
    }
    stream::iter(adding).buffered(AT_ONCE).try_collect().await
}

async fn add_item<S: Shards>(
    shards: &S,
    namespace: NamespaceId,
    catalog: &Catalog,
    vgp: Vgp,
    item: &Item,
) -> Result<GlobalVertexId, Failure> {
    let direct = Direct::new(shards);
    let mut labels: Vec<NodeLabel> = Vec::new();
    for label in &item.labels {
        let label = catalog.node_label(&Name::new(label)?);
        labels.push(label.ok_or("a label the graph has no number for")?);
    }
    let change = Change::AddNode { vgp, labels };
    let added = direct.change_graph(namespace, change).await?;
    let Answer::Applied(Applied::Added(vertex)) = added else {
        return Err(format!("no vertex: {added:?}").into());
    };
    let text = |text: &str| Value::Text(text.to_owned());
    let values = [
        ("name", text(&item.name)),
        ("path", text(&item.path)),
        ("crate", text(&item.package)),
        ("file", text(&item.file)),
        ("line", Value::Int64(item.line)),
        ("last", Value::Int64(item.last)),
    ];
    let mut fields = Vec::new();
    for (property, value) in values {
        let property = catalog.property(&Name::new(property)?);
        let property = property.ok_or("a property the graph has no number for")?;
        fields.push((property, value.to_binary_bytes()?));
    }
    let number = u32::try_from(vertex.to_bits() & u64::from(u32::MAX))?;
    let key = Beside::records().key(NodeId::new(vertex.vgp().get(), number));
    let batch = WriteBatch::new().put(key, Record::of(fields)?.to_bytes());
    direct.store(namespace, batch).await?;
    Ok(vertex)
}

/// Adds an edge for each of `links`.
async fn add_links<S: Shards>(
    shards: &S,
    namespace: NamespaceId,
    catalog: &Catalog,
    vertices: &[GlobalVertexId],
    links: &[(usize, String, usize)],
) -> Result<(), Failure> {
    let adding = links.iter().map(async |(source, label, target)| {
        let label = catalog.edge_label(&Name::new(label)?);
        let label = label.ok_or("a label the graph has no number for")?;
        let ends = (vertices.get(*source), vertices.get(*target));
        let (Some(from), Some(to)) = ends else {
            return Err("an edge of no node".into());
        };
        let change = Change::AddEdge(Ends::new(*from, label, *to));
        let changed = Direct::new(shards).change_graph(namespace, change).await?;
        if matches!(changed, Answer::Applied(_)) {
            Ok::<(), Failure>(())
        } else {
            Err(format!("no edge: {changed:?}").into())
        }
    });
    stream::iter(adding)
        .buffer_unordered(AT_ONCE)
        .try_collect()
        .await
}
