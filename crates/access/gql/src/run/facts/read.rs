//! What is read of vertices and edges at a time, to be known from then on.

use std::collections::{BTreeMap, BTreeSet};

use futures_util::future::try_join3;
use lara_graph::NodeLabel;
use oleaph_data::{PropertyId, Value as _};
use oleaph_graph::{
    AnyRead, Ask as _, Finding, Found, GlobalVertexId, GraphRead, Refusal, Vgp, is_named,
};

use super::{Facts, Want};
use crate::catalog::layout::{Cell, Columns, Layouts};
use crate::catalog::mark::Mark;
use crate::row::element::{Edge, Owner};
use crate::run::Broken;
use crate::run::graph::{Distance, Graph, Page, RecordOf};

/// The labels of vertices, and the records of vertices and edges.
pub(crate) type Labels = BTreeMap<GlobalVertexId, Vec<NodeLabel>>;
pub(crate) type Records = BTreeMap<Owner, Option<Vec<u8>>>;

/// What was read of some vertices and edges.
#[derive(Debug, Default)]
pub(crate) struct Read {
    pub(super) labels: Vec<(GlobalVertexId, Result<Vec<NodeLabel>, Refusal>)>,
    /// The vertices that need not be there.
    pub(super) doubted: BTreeSet<GlobalVertexId>,
    /// The records of vertices and edges of which all is told.
    pub(super) wholes: Vec<(Owner, Option<Vec<u8>>)>,
    /// Properties, each of a vertex, of which it is told what is in columns.
    pub(super) apart: BTreeSet<(GlobalVertexId, PropertyId)>,
    /// The records of vertices, whatever they have in columns.
    pub(super) rests: Vec<(GlobalVertexId, Option<Vec<u8>>)>,
    /// What vertices have in columns, of those of which all is told or that.
    pub(super) cells: BTreeMap<GlobalVertexId, Vec<Cell>>,
    /// What partitions are marked with that properties were read in.
    pub(super) marks: Vec<(Vgp, Mark)>,
}

/// What a query wants to know of a graph, by how it is read.
#[derive(Debug, Default)]
struct Asked {
    labels: BTreeSet<GlobalVertexId>,
    /// The vertices of which all properties are wanted.
    vertices: BTreeSet<GlobalVertexId>,
    /// The edges, which have theirs in records.
    edges: Vec<(Edge, RecordOf)>,
}

impl Read {
    /// Reads `missing`, which `facts` do not know, from `graph`: all at once,
    /// unless it is so near that one look is worth waiting for if it may save
    /// another.
    pub(crate) async fn of<G: Graph>(
        graph: &G,
        missing: BTreeSet<Want>,
        facts: &Facts,
    ) -> Result<Self, Broken<G::Error>> {
        let mut read = Self::default();
        let asked = read.sorted(missing);
        let columns = facts.columns();
        let asks: Vec<_> = read.looks(&asked, columns).map(AnyRead::new).collect();
        let pages: Vec<_> = read.unmarked(&asked, facts).map(Page::nothing).collect();
        let rests = match G::DISTANCE {
            Distance::Far => read.unread(facts),
            Distance::Near => BTreeSet::new(),
        };
        let vertices = asked.vertices.iter().chain(&rests).copied();
        let edges = asked.edges.iter().map(|(_, record)| *record);
        let records: Vec<_> = vertices.map(RecordOf::vertex).chain(edges).collect();
        let (found, held, paged) = try_join3(
            graph.read(&asks),
            graph.records(&records),
            graph.paged(&pages),
        )
        .await
        .map_err(Broken::Unread)?;

        let marks = paged.into_iter().map(|page| page.mark);
        let partitions = pages.iter().map(|page| page.partition);
        read.marks = partitions.zip(marks).collect();
        for (ask, finding) in asks.into_iter().zip(found) {
            read.found(ask.read(), finding)?;
        }
        let mut held = held.into_iter();
        let vertices = asked.vertices.into_iter().map(Owner::Node);
        read.wholes.extend(vertices.zip(held.by_ref()));
        read.rests.extend(rests.into_iter().zip(held.by_ref()));
        let edges = asked.edges.into_iter().map(|(edge, _)| Owner::Edge(edge));
        read.wholes.extend(edges.zip(held));

        if matches!(G::DISTANCE, Distance::Near) {
            read.rest(graph, facts).await?;
        }
        Ok(read)
    }

    /// `missing` by how it is read, but for what this is to say apart.
    fn sorted(&mut self, missing: BTreeSet<Want>) -> Asked {
        let mut asked = Asked::default();
        for want in missing {
            match want {
                Want::Vertex(vertex) => {
                    asked.labels.extend([vertex]);
                    self.doubted.extend([vertex]);
                }
                Want::Labels(vertex) => asked.labels.extend([vertex]),
                Want::Record(Owner::Node(vertex)) => asked.vertices.extend([vertex]),
                Want::Record(owner @ Owner::Edge(edge)) => match place(owner) {
                    Some(record) => asked.edges.push((edge, record)),
                    // What an edge has with it is known with the edge.
                    None => self.wholes.push((owner, None)),
                },
                Want::Property(vertex, property) => self.apart.extend([(vertex, property)]),
            }
        }
        self.apart
            .retain(|(vertex, _)| !asked.vertices.contains(vertex));
        asked
    }

    /// What is asked of the graph itself, where vertices have `columns`.
    fn looks(&self, asked: &Asked, columns: &Columns) -> impl Iterator<Item = GraphRead> {
        let labels = asked.labels.iter().copied().map(GraphRead::Labels);
        let vertices = asked.vertices.iter().filter(|_| !columns.is_empty());
        let vertices = vertices.copied().map(GraphRead::Properties);
        let apart = self.apart.iter().flat_map(|(vertex, property)| {
            let columns = columns.of(*property);
            columns.map(|column| GraphRead::Property(*vertex, column))
        });
        labels.chain(vertices).chain(apart)
    }

    /// The partitions that properties are read in and whose marks `facts` do
    /// not know.
    fn unmarked(&self, asked: &Asked, facts: &Facts) -> impl Iterator<Item = Vgp> + use<> {
        let of = self.apart.iter().map(|(vertex, _)| vertex);
        let partitions = asked.vertices.iter().chain(of).map(|vertex| vertex.vgp());
        let unmarked: BTreeSet<_> = partitions.filter(|vgp| !facts.is_marked(*vgp)).collect();
        unmarked.into_iter()
    }

    /// The vertices whose records may say what no column does, as far as it was
    /// told so far, and that `facts` do not know.
    fn unread(&self, facts: &Facts) -> BTreeSet<GlobalVertexId> {
        let columns = facts.columns();
        let unread = self.apart.iter().filter(|(vertex, property)| {
            let cells = self.cells.get(vertex).into_iter().flatten();
            let mut told = cells.filter_map(|cell| columns.read(cell));
            !facts.knows_rest(*vertex) && !told.any(|(of, _)| of == *property)
        });
        unread.map(|(vertex, _)| *vertex).collect()
    }

    /// Reads the records of vertices whose columns do not say all, one look
    /// after the other.
    async fn rest<G: Graph>(&mut self, graph: &G, facts: &Facts) -> Result<(), Broken<G::Error>> {
        let rests = self.unread(facts);
        if !rests.is_empty() {
            let records: Vec<_> = rests.iter().copied().map(RecordOf::vertex).collect();
            let held = graph.records(&records).await.map_err(Broken::Unread)?;
            self.rests.extend(rests.into_iter().zip(held));
        }
        Ok(())
    }

    /// Takes in what `read` found.
    fn found<E>(&mut self, read: GraphRead, finding: Finding) -> Result<(), Broken<E>> {
        let (vertex, cells) = match (read, finding) {
            (GraphRead::Labels(vertex), Ok(Found::Labels(labels))) => {
                self.labels.push((vertex, Ok(labels)));
                return Ok(());
            }
            (GraphRead::Labels(vertex), Err(refusal)) => {
                self.labels.push((vertex, Err(refusal)));
                return Ok(());
            }
            (GraphRead::Properties(vertex), Ok(Found::Properties(values))) => {
                // The others are a program's own.
                let named = values
                    .into_iter()
                    .filter(|(property, _)| is_named(property.id()));
                (
                    vertex,
                    named.map(|(of, value)| Cell::new(of, value)).collect(),
                )
            }
            (GraphRead::Property(vertex, of), Ok(Found::Property(value))) => {
                let cell = value.map(|value| Cell::new(of, value));
                (vertex, cell.into_iter().collect::<Vec<_>>())
            }
            // One that is not there has no properties.
            (_, Err(refusal)) if refusal.is_no_vertex() => return Ok(()),
            (_, Err(refusal)) => return Err(refusal.into()),
            (_, Ok(_)) => return Err(Broken::Lost),
        };
        self.cells.entry(vertex).or_default().extend(cells);
        Ok(())
    }

    /// The labels, and all that vertices and edges have, for whoever goes by the
    /// same `layouts`: nothing but what is sure, and of no vertex that keeps
    /// in its record what a column is for, as who writes it is to know that.
    pub(crate) fn plain(self, layouts: &Layouts) -> (Labels, Records) {
        if self.marks.iter().any(|(_, mark)| layouts.are_older(*mark)) {
            return Default::default();
        }
        let Self {
            labels,
            wholes,
            mut cells,
            ..
        } = self;
        let columns = layouts.columns();
        let mut whole = |owner: Owner, kept: Option<Vec<u8>>| {
            let cells = owner.vertex().and_then(|vertex| cells.remove(&vertex));
            if columns.is_empty() || owner.vertex().is_none() {
                return Some(kept);
            }
            let record = super::kept(kept).ok()?;
            if columns.are_for_any(&record) {
                return None;
            }
            let whole = columns.whole(record, &cells.unwrap_or_default())?;
            Some((!whole.is_empty()).then(|| whole.to_bytes()))
        };
        let labels = labels.into_iter();
        let wholes = wholes
            .into_iter()
            .filter(|(owner, _)| place(*owner).is_some());
        (
            labels
                .filter_map(|(vertex, labels)| Some((vertex, labels.ok()?)))
                .collect(),
            wholes
                .filter_map(|(owner, kept)| Some((owner, whole(owner, kept)?)))
                .collect(),
        )
    }

    /// What was read elsewhere: the `labels` of vertices that are there, and
    /// all that is in `records`, whatever the graph has it in.
    pub(in crate::run) fn told(
        labels: impl IntoIterator<Item = (GlobalVertexId, Vec<NodeLabel>)>,
        records: impl IntoIterator<Item = (Owner, Option<Vec<u8>>)>,
    ) -> Self {
        let labels = labels.into_iter();
        Self {
            labels: labels
                .map(|(vertex, labels)| (vertex, Ok(labels)))
                .collect(),
            wholes: records.into_iter().collect(),
            ..Self::default()
        }
    }
}

/// Where the graph keeps the properties of `owner`, but for those in columns;
/// `None` for an edge that has none or has them with it.
pub(crate) fn place(owner: Owner) -> Option<RecordOf> {
    match owner {
        Owner::Node(vertex) => Some(RecordOf::vertex(vertex)),
        Owner::Edge(edge) => Some(RecordOf::edge(edge.from(), edge.number()?)),
    }
}
