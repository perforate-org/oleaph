//! What vertices and edges have, as far as it is known, and how that is read:
//! some of it lies in their records, and some with them in the graph itself.

use std::collections::{BTreeMap, BTreeSet};

use futures_util::future::try_join3;
use lara_graph::{EdgeLabel, NodeLabel};
use oleaph_data::{Malformed, PropertyId, Record, Value as _};
use oleaph_graph::{
    AnyProperty, AnyRead, Ask as _, EdgeValue, Finding, Found, GlobalVertexId, GraphRead, Refusal,
    Vgp, is_named,
};

use crate::catalog::bond::Bond;
use crate::catalog::columns::{Cell, Laying};
use crate::catalog::layout::Layouts;
use crate::catalog::mark::Mark;
use crate::plan::Taken;
use crate::row::element::{Edge, Owner};
use crate::run::Broken;
use crate::run::fault::Fault;
use crate::run::graph::{Distance, Graph, Page, Paged, RecordOf};

/// Something to know of a vertex or an edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Want {
    /// Whether it is there.
    Vertex(GlobalVertexId),
    /// Its labels.
    Labels(GlobalVertexId),
    /// Its properties, or those of an edge.
    Record(Owner),
    /// What it has under a property.
    Property(GlobalVertexId, PropertyId),
}

impl Want {
    /// The partition that has it.
    pub(crate) const fn vgp(self) -> Vgp {
        match self {
            Self::Vertex(vertex)
            | Self::Labels(vertex)
            | Self::Record(Owner::Node(vertex))
            | Self::Property(vertex, _) => vertex.vgp(),
            Self::Record(Owner::Edge(edge)) => edge.from().vgp(),
        }
    }
}

/// What is known of what vertices and edges have, and where the graph has it.
#[derive(Debug, Clone, Default)]
pub(crate) struct Properties {
    layouts: Layouts,
    /// All that each has of which that is known.
    records: BTreeMap<Owner, Record>,
    /// What vertices have of a property in the columns for it, where not all
    /// that they have is known.
    apart: BTreeMap<(GlobalVertexId, PropertyId), Option<Vec<u8>>>,
    /// The records of vertices of which it is not known what is in columns.
    rests: BTreeMap<GlobalVertexId, Record>,
    /// The records of vertices that have something in them, or had before it
    /// was written, that is to be in a column.
    loose: BTreeMap<GlobalVertexId, Record>,
    /// The partitions whose vertices have nothing in columns that `layouts` do
    /// not say.
    marked: BTreeSet<Vgp>,
    /// The record of an edge that the graph keeps no properties of.
    bare: Record,
}

impl Properties {
    /// Nothing, of a graph that has them as `layouts` say.
    pub(crate) fn laid(layouts: Layouts) -> Self {
        Self {
            layouts,
            ..Self::default()
        }
    }

    /// Nothing, of a graph that has them as this one does.
    pub(super) fn apart(&self) -> Self {
        Self::laid(self.layouts.clone())
    }

    /// These, to be written as `layouts` say from here on, where the graph has
    /// what `had` says of each that was written since it was read.
    pub(super) fn laid_anew<'r>(
        mut self,
        layouts: Layouts,
        had: impl Fn(Owner) -> Option<&'r Record>,
    ) -> Self {
        for (owner, record) in &self.records {
            let Owner::Node(vertex) = *owner else {
                continue;
            };
            // It has nothing in the columns that are new.
            let laid = self.layouts.laying(had(*owner).unwrap_or(record));
            let rest = laid.record().filter(|rest| layouts.have_columns_for(rest));
            if let Some(rest) = rest {
                let _known = self.loose.entry(vertex).or_insert_with(|| rest.clone());
            }
        }
        Self { layouts, ..self }
    }

    /// Whether some of the edges `taken` may be there by another number than
    /// the catalog says, once none are by that one: a table that stores
    /// columns inline and is dropped takes its number with it.
    pub(super) fn may_lie_elsewhere(&self, taken: &Taken) -> bool {
        match taken {
            Taken::Of(label) => self.layouts.get(*label).is_some(),
            Taken::Fitting(_) => !self.layouts.are_of_no_edge(),
            Taken::None => false,
        }
    }

    /// What `owner` has under `property`, or what is to be read to know it.
    pub(super) fn get(&self, owner: Owner, property: PropertyId) -> Result<Option<&[u8]>, Want> {
        if let Some(record) = self.record(owner) {
            return Ok(record.get(property));
        }
        let Owner::Node(vertex) = owner else {
            return Err(Want::Record(owner));
        };
        let unknown = Want::Property(vertex, property);
        let is_apart = self.columns_of(property).next().is_some();
        let apart = self.apart.get(&(vertex, property));
        if let Some(value) = apart.and_then(Option::as_ref) {
            return Ok(Some(value));
        }
        if is_apart && apart.is_none() {
            return Err(unknown);
        }
        match self.rests.get(&vertex).ok_or(unknown)?.get(property) {
            // It may lie where only a newer catalog says.
            None if !self.is_marked(vertex.vgp()) => Err(unknown),
            value => Ok(value),
        }
    }

    /// All that `owner` has, if that is known.
    pub(super) fn record(&self, owner: Owner) -> Option<&Record> {
        let is_bare = match owner {
            Owner::Node(_) => false,
            Owner::Edge(edge) => edge.told().is_none(),
        };
        let bare = || is_bare.then_some(&self.bare);
        self.records.get(&owner).or_else(bare)
    }

    /// `owner` has `record` now.
    pub(super) fn write(&mut self, owner: Owner, record: Record) {
        let _before = self.records.insert(owner, record);
    }

    /// `record` as an edge of `label` carries it.
    pub(super) fn packed(&self, label: EdgeLabel, record: &Record) -> Option<EdgeValue> {
        let layout = self.layouts.get(label)?;
        layout.value(layout.pack(record)?)
    }

    /// `edge` as the graph has it.
    pub(super) fn bond(&self, edge: Edge) -> Option<Bond> {
        edge.bond(&self.layouts)
    }

    /// What is to be written for a new vertex to have `record`.
    pub(super) fn laying(&self, record: &Record) -> Laying {
        self.layouts.laying(record)
    }

    /// What is to be written for `vertex` to have `after` that has `before`.
    pub(super) fn relaying(
        &self,
        vertex: GlobalVertexId,
        before: &Record,
        after: &Record,
    ) -> Laying {
        let before = (before, self.loose.get(&vertex));
        self.layouts.relaying(before, after)
    }

    /// Whether the graph has something of vertices in columns.
    const fn have_columns(&self) -> bool {
        self.layouts.have_columns()
    }

    /// The columns that a value of `property` may be in.
    fn columns_of(&self, property: PropertyId) -> impl Iterator<Item = AnyProperty> {
        self.layouts.columns_of(property)
    }

    /// The property that `cell` is of, and its value, if there is such a
    /// column.
    fn read(&self, cell: &Cell) -> Option<(PropertyId, Vec<u8>)> {
        self.layouts.read(cell)
    }

    /// Whether a partition that is marked `mark` may have something in others.
    fn are_older(&self, mark: Mark) -> bool {
        self.layouts.are_older(mark)
    }

    /// The record of `vertex`, whatever it has in columns, if it is known.
    fn rest(&self, vertex: GlobalVertexId) -> Option<&Record> {
        self.rests.get(&vertex)
    }

    /// Whether it is known that the vertices of `partition` have nothing in
    /// columns that there are none of here.
    fn is_marked(&self, partition: Vgp) -> bool {
        self.marked.contains(&partition)
    }

    /// `partition` is marked `mark`.
    fn mark(&mut self, partition: Vgp, mark: Mark) -> Result<(), Fault> {
        if self.are_older(mark) {
            return Err(Fault::Unlaid);
        }
        let _new = self.marked.insert(partition);
        Ok(())
    }

    /// `owner` has what is in the record that the graph keeps as `bytes`, and
    /// in `cells`.
    fn add<E>(
        &mut self,
        owner: Owner,
        bytes: Option<Vec<u8>>,
        cells: &[Cell],
    ) -> Result<(), Broken<E>> {
        let whole = match owner {
            Owner::Node(vertex) => {
                let record = kept(bytes)?;
                let whole = self.layouts.whole(record.clone(), cells);
                if self.layouts.have_columns_for(&record) {
                    let _none = self.loose.insert(vertex, record);
                }
                whole.ok_or(Fault::Unlaid)?
            }
            Owner::Edge(edge) => match edge.packed() {
                Some(number) => {
                    let layout = self.layouts.get(edge.label());
                    let record = layout.and_then(|layout| layout.unpack(number));
                    record.ok_or(Fault::Unlaid)?
                }
                None => kept(bytes)?,
            },
        };
        self.write(owner, whole);
        Ok(())
    }

    /// The columns for `property` have nothing of `vertex`, unless
    /// [`Self::add_cell`] says so.
    fn add_none(&mut self, vertex: GlobalVertexId, property: PropertyId) {
        let _none = self.apart.insert((vertex, property), None);
    }

    /// `vertex` has `cell`.
    fn add_cell(&mut self, vertex: GlobalVertexId, cell: &Cell) -> Result<(), Fault> {
        let (property, value) = self.read(cell).ok_or(Fault::Unlaid)?;
        let _none = self.apart.insert((vertex, property), Some(value));
        Ok(())
    }

    /// `vertex` has what is in `record`, whatever it has in columns.
    fn add_rest(&mut self, vertex: GlobalVertexId, record: Record) {
        let _none = self.rests.insert(vertex, record);
    }

    /// What `owner` has, as [`Self::add`] says, for whoever has them in the
    /// same places; `None` if that is not sure, or if something in the record
    /// is to be in a column, as who writes it is to know that.
    fn plain(
        &self,
        owner: Owner,
        bytes: Option<Vec<u8>>,
        cells: &[Cell],
    ) -> Option<(Owner, Option<Vec<u8>>)> {
        if matches!(owner, Owner::Edge(_)) || !self.have_columns() {
            return Some((owner, bytes));
        }
        let record = kept(bytes).ok()?;
        if self.layouts.have_columns_for(&record) {
            return None;
        }
        let whole = self.layouts.whole(record, cells)?;
        Some((owner, (!whole.is_empty()).then(|| whole.to_bytes())))
    }
}

/// The labels of vertices, and the records of vertices and edges.
pub(crate) type Labels = BTreeMap<GlobalVertexId, Vec<NodeLabel>>;
pub(crate) type Records = BTreeMap<Owner, Option<Vec<u8>>>;

/// The labels of vertices, or that one is not there.
pub(super) type Carried = Vec<(GlobalVertexId, Option<Vec<NodeLabel>>)>;

/// What was read of some vertices and edges.
#[derive(Debug, Default)]
pub(crate) struct Read {
    labels: Vec<(GlobalVertexId, Result<Vec<NodeLabel>, Refusal>)>,
    /// The vertices that need not be there.
    doubted: BTreeSet<GlobalVertexId>,
    /// The records of vertices and edges of which all is told.
    wholes: Vec<(Owner, Option<Vec<u8>>)>,
    /// Properties, each of a vertex, of which it is told what is in columns.
    apart: BTreeSet<(GlobalVertexId, PropertyId)>,
    /// The records of vertices, whatever they have in columns.
    rests: BTreeMap<GlobalVertexId, Record>,
    /// What vertices have in columns, of those of which all is told or that.
    cells: BTreeMap<GlobalVertexId, Vec<Cell>>,
    /// What partitions are marked with that properties were read in.
    marks: Vec<(Vgp, Mark)>,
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
    /// Reads `missing`, some of which is not `known`, from `graph`: all at once,
    /// unless it is so near that one look is worth waiting for if it may save
    /// another. What is found anywhere is what there is, so that marks are only
    /// looked at for what is not.
    pub(crate) async fn of<G: Graph>(
        graph: &G,
        missing: BTreeSet<Want>,
        known: &Properties,
    ) -> Result<Self, Broken<G::Error>> {
        let mut read = Self::default();
        let asked = read.sorted(missing);
        let asks: Vec<_> = read.looks(&asked, known).map(AnyRead::new).collect();
        let (rests, absent) = match G::DISTANCE {
            Distance::Far => (read.unread(known), read.absent(known)),
            Distance::Near => Default::default(),
        };
        let unsure = asked.vertices.iter().chain(&absent).copied();
        let pages = unmarked(unsure, known);
        let vertices = asked.vertices.iter().chain(&rests).copied();
        let edges = asked.edges.iter().map(|(_, record)| *record);
        let records: Vec<_> = vertices.map(RecordOf::vertex).chain(edges).collect();
        let (found, records, marks) = try_join3(
            graph.read(&asks),
            graph.records(&records),
            graph.paged(&pages),
        )
        .await
        .map_err(Broken::Unread)?;

        read.marked(&pages, marks);
        for (ask, finding) in asks.into_iter().zip(found) {
            read.found(ask.read(), finding)?;
        }
        let mut records = records.into_iter();
        let nodes = asked.vertices.into_iter().map(Owner::Node);
        read.wholes.extend(nodes.zip(records.by_ref()));
        read.add_rests(rests, records.by_ref())?;
        let linked = asked.edges.into_iter().map(|(edge, _)| Owner::Edge(edge));
        read.wholes.extend(linked.zip(records));

        if matches!(G::DISTANCE, Distance::Near) {
            read.rest(graph, known).await?;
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

    /// What is asked of the graph itself, which has properties where
    /// it is `known`.
    fn looks(&self, asked: &Asked, known: &Properties) -> impl Iterator<Item = GraphRead> {
        let labels = asked.labels.iter().copied().map(GraphRead::Labels);
        let vertices = asked.vertices.iter().filter(|_| known.have_columns());
        let vertices = vertices.copied().map(GraphRead::Properties);
        let apart = self.apart.iter().flat_map(|(vertex, property)| {
            let columns = known.columns_of(*property);
            columns.map(|column| GraphRead::Property(*vertex, column))
        });
        labels.chain(vertices).chain(apart)
    }

    /// The vertices that have nothing under a property that is wanted, as far
    /// as it was told so far or is `known`.
    fn absent(&self, known: &Properties) -> BTreeSet<GlobalVertexId> {
        let absent = self.apart.iter().filter(|(vertex, property)| {
            let cells = self.cells.get(vertex).into_iter().flatten();
            let mut told = cells.filter_map(|cell| known.read(cell));
            let rest = self.rests.get(vertex).or_else(|| known.rest(*vertex));
            !told.any(|(of, _)| of == *property)
                && rest.is_none_or(|rest| rest.get(*property).is_none())
        });
        absent.map(|(vertex, _)| *vertex).collect()
    }

    /// Those of them whose records may say it, as these are not `known`.
    fn unread(&self, known: &Properties) -> BTreeSet<GlobalVertexId> {
        let mut unread = self.absent(known);
        unread.retain(|vertex| known.rest(*vertex).is_none());
        unread
    }

    /// Reads the records of vertices whose columns do not say all, and the
    /// marks where those do not either, one look after the other.
    async fn rest<G: Graph>(
        &mut self,
        graph: &G,
        known: &Properties,
    ) -> Result<(), Broken<G::Error>> {
        let rests = self.unread(known);
        if !rests.is_empty() {
            let records: Vec<_> = rests.iter().copied().map(RecordOf::vertex).collect();
            let held = graph.records(&records).await.map_err(Broken::Unread)?;
            self.add_rests(rests, held)?;
        }
        let pages = unmarked(self.absent(known).into_iter(), known);
        if !pages.is_empty() {
            let marks = graph.paged(&pages).await.map_err(Broken::Unread)?;
            self.marked(&pages, marks);
        }
        Ok(())
    }

    /// The records of `vertices`, whatever they have in columns, are `held`.
    fn add_rests(
        &mut self,
        vertices: BTreeSet<GlobalVertexId>,
        held: impl IntoIterator<Item = Option<Vec<u8>>>,
    ) -> Result<(), Malformed> {
        for (vertex, bytes) in vertices.into_iter().zip(held) {
            let _none = self.rests.insert(vertex, kept(bytes)?);
        }
        Ok(())
    }

    /// `pages` were `found`, with the marks of their partitions.
    fn marked(&mut self, pages: &[Page], found: Vec<Paged>) {
        let marks = found.into_iter().map(|page| page.mark);
        let partitions = pages.iter().map(|page| page.partition);
        self.marks.extend(partitions.zip(marks));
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

    /// Has `known` know the properties that were read: what is left are the
    /// labels, or that a vertex that need not be there is none.
    pub(super) fn teach<E>(self, known: &mut Properties) -> Result<Carried, Broken<E>> {
        for (partition, mark) in self.marks {
            known.mark(partition, mark)?;
        }
        let mut cells = self.cells;
        for (owner, bytes) in self.wholes {
            let cells = match owner {
                Owner::Node(vertex) => cells.remove(&vertex).unwrap_or_default(),
                Owner::Edge(_) => Vec::new(),
            };
            known.add(owner, bytes, &cells)?;
        }
        for (vertex, property) in self.apart {
            known.add_none(vertex, property);
        }
        for (vertex, own) in &cells {
            for cell in own {
                known.add_cell(*vertex, cell)?;
            }
        }
        for (vertex, record) in self.rests {
            known.add_rest(vertex, record);
        }
        let doubted = self.doubted;
        let labels = self.labels.into_iter().map(|(vertex, labels)| {
            let labels = match labels {
                Err(refusal) if refusal.is_no_vertex() && doubted.contains(&vertex) => None,
                labels => Some(labels?),
            };
            Ok((vertex, labels))
        });
        labels.collect()
    }

    /// The labels, and all that vertices and edges have, for whoever has them
    /// in the same places as is `known`: nothing but what is sure.
    pub(crate) fn plain(self, known: &Properties) -> (Labels, Records) {
        let mut marks = self.marks.iter();
        if marks.any(|(_, mark)| known.are_older(*mark)) {
            return Default::default();
        }
        let mut cells = self.cells;
        let labels = self.labels.into_iter();
        let wholes = self.wholes.into_iter();
        let wholes = wholes.filter(|(owner, _)| place(*owner).is_some());
        let records = wholes.filter_map(|(owner, bytes)| {
            let cells = match owner {
                Owner::Node(vertex) => cells.remove(&vertex).unwrap_or_default(),
                Owner::Edge(_) => Vec::new(),
            };
            known.plain(owner, bytes, &cells)
        });
        (
            labels
                .filter_map(|(vertex, labels)| Some((vertex, labels.ok()?)))
                .collect(),
            records.collect(),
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

/// What reads the marks of the partitions of `vertices`, but for those that are
/// `known`.
fn unmarked(vertices: impl Iterator<Item = GlobalVertexId>, known: &Properties) -> Vec<Page> {
    let partitions = vertices.map(GlobalVertexId::vgp);
    let unmarked: BTreeSet<_> = partitions.filter(|one| !known.is_marked(*one)).collect();
    unmarked.into_iter().map(Page::nothing).collect()
}

/// The record that a graph keeps as `bytes`: one without properties is none.
fn kept(bytes: Option<Vec<u8>>) -> Result<Record, Malformed> {
    bytes.map_or_else(|| Ok(Record::default()), Record::from_bytes)
}
