//! What vertices and edges have, as far as it is known, and how that is read:
//! some of it lies in their records, and some with them in the graph itself.

use std::collections::{BTreeMap, BTreeSet};

use futures_util::future::try_join3;
use lara_graph::{EdgeLabel, NodeLabel};
use leaph_gql::Value;
use leaph_gql::ast::CmpOp;
use oleaph_data::{Malformed, PropertyId, Record, Value as _};
use oleaph_graph::{
    AnyProperty, AnyRead, Ask as _, Bounds, EdgeValue, Finding, Found, GlobalVertexId, GraphRead,
    Refusal, Vgp, is_named,
};

use crate::catalog::columns::{Cell, Laying};
use crate::catalog::layout::{Bond, Layouts};
use crate::catalog::mark::Mark;
use crate::plan::Taken;
use crate::row::element::{Edge, Owner};
use crate::run::Broken;
use crate::run::fault::Fault;
use crate::run::graph::{Distance, Graph, Page, Paged, RecordOf};

/// About how many bytes it takes to know of a vertex or an edge, but for what
/// it keeps: its place in a few trees.
pub(super) const EACH: usize = 256;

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

    /// Has what `before` read, but of what was read or written here.
    pub(super) fn take_in(&mut self, before: &Self) {
        add_unknown(&mut self.records, &before.records);
        add_unknown(&mut self.apart, &before.apart);
        add_unknown(&mut self.rests, &before.rests);
        add_unknown(&mut self.loose, &before.loose);
        self.marked.extend(&before.marked);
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

    /// Forgets what `owner` has, which is gone.
    pub(super) fn forget(&mut self, owner: Owner) -> Option<Record> {
        self.records.remove(&owner)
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
    pub(super) fn columns_of(&self, property: PropertyId) -> impl Iterator<Item = AnyProperty> {
        self.layouts.columns_of(property)
    }

    /// Where the columns for `property` have what compares as `compared` says.
    pub(super) fn bounds(
        &self,
        property: PropertyId,
        compared: &[(CmpOp, Value)],
    ) -> impl Iterator<Item = Bounds> {
        self.layouts.bounds(property, compared)
    }

    /// The property that `cell` is of, and its value, if there is such a
    /// column.
    pub(super) fn read(&self, cell: &Cell) -> Option<(PropertyId, Vec<u8>)> {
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
    pub(super) fn mark(&mut self, partition: Vgp, mark: Mark) -> Result<(), Fault> {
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
            Owner::Edge(edge) => match self.unpacked(edge)? {
                Some(record) => record,
                None => kept(bytes)?,
            },
        };
        self.write(owner, whole);
        Ok(())
    }

    /// What `edge` has with it, if it has its properties there.
    pub(super) fn unpacked(&self, edge: Edge) -> Result<Option<Record>, Fault> {
        let Some(number) = edge.packed() else {
            return Ok(None);
        };
        let layout = self.layouts.get(edge.label());
        let record = layout.and_then(|layout| layout.unpack(number));
        record.map(Some).ok_or(Fault::Unlaid)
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

/// Adds what `others` has and `known` does not.
pub(super) fn add_unknown<K: Copy + Ord, V: Clone>(
    known: &mut BTreeMap<K, V>,
    others: &BTreeMap<K, V>,
) {
    for (key, value) in others {
        let _known = known.entry(*key).or_insert_with(|| value.clone());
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
    ///
    /// It is `None` when it comes to more than about `most` bytes, all of which are
    /// not read then.
    pub(crate) async fn within<G: Graph>(
        graph: &G,
        missing: BTreeSet<Want>,
        known: &Properties,
        most: usize,
    ) -> Result<Option<Self>, Broken<G::Error>> {
        let mut read = Self::default();
        let asked = read.sorted(missing);
        let asks: Vec<_> = read.looks(&asked, known).map(AnyRead::new).collect();
        let (rests, absent) = match G::DISTANCE {
            Distance::Far => (read.unread(known), read.absent(known)),
            Distance::Near => Default::default(),
        };
        let unsure = asked.vertices.iter().chain(&absent).copied();
        let pages = unmarked(unsure.map(GlobalVertexId::vgp), known);
        let vertices = asked.vertices.iter().chain(&rests).copied();
        let edges = asked.edges.iter().map(|(_, record)| *record);
        let records: Vec<_> = vertices.map(RecordOf::vertex).chain(edges).collect();
        let (found, records, marks) = try_join3(
            graph.read(&asks),
            graph.records_within(&records, most),
            graph.paged(&pages),
        )
        .await
        .map_err(Broken::Unread)?;
        let Some(records) = records else {
            return Ok(None);
        };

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

        let rest = match G::DISTANCE {
            Distance::Near => read.rest(graph, known, most).await?,
            Distance::Far => Some(()),
        };
        Ok(rest.map(|()| read))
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
        most: usize,
    ) -> Result<Option<()>, Broken<G::Error>> {
        let rests = self.unread(known);
        if !rests.is_empty() {
            let records: Vec<_> = rests.iter().copied().map(RecordOf::vertex).collect();
            let held = graph.records_within(&records, most).await;
            let Some(held) = held.map_err(Broken::Unread)? else {
                return Ok(None);
            };
            self.add_rests(rests, held)?;
        }
        let absent = self.absent(known).into_iter();
        let pages = unmarked(absent.map(GlobalVertexId::vgp), known);
        if !pages.is_empty() {
            let marks = graph.paged(&pages).await.map_err(Broken::Unread)?;
            self.marked(&pages, marks);
        }
        Ok(Some(()))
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

    /// About how many bytes it takes.
    pub(super) fn weight(&self) -> usize {
        let whole = |bytes: &Option<Vec<u8>>| bytes.as_ref().map_or(0, Vec::len);
        let wholes = self.wholes.iter().map(|(_, bytes)| whole(bytes));
        let rests = self.rests.values().map(|record| record.as_bytes().len());
        let cells = self.cells.values().flatten().map(size_of_val);
        let held = wholes.chain(rests).chain(cells);
        let each = [self.labels.len(), self.wholes.len(), self.apart.len()];
        let each = each.into_iter().chain([self.rests.len(), self.cells.len()]);
        let each = each.map(|many| many.saturating_mul(EACH));
        held.chain(each).fold(0, usize::saturating_add)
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
        Owner::Edge(edge) => Some(RecordOf::edge(edge.ends(), edge.number()?)),
    }
}

/// What reads the marks of `partitions`, but for those that are `known`.
pub(super) fn unmarked(partitions: impl Iterator<Item = Vgp>, known: &Properties) -> Vec<Page> {
    let unmarked: BTreeSet<_> = partitions.filter(|one| !known.is_marked(*one)).collect();
    unmarked.into_iter().map(Page::nothing).collect()
}

/// The record that a graph keeps as `bytes`: one without properties is none.
fn kept(bytes: Option<Vec<u8>>) -> Result<Record, Malformed> {
    bytes.map_or_else(|| Ok(Record::default()), Record::from_bytes)
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::convert::Infallible;

    use lara_graph::{EdgeLabel, NodeId};
    use leaph_gql::Value;
    use oleaph_data::{PropertyId, Record, Value as _};
    use oleaph_graph::{Change, Ends, Failure, GlobalVertexId, GraphRead, Refusal, Vgp};

    use super::{Cell, Properties, Read, Want};
    use crate::catalog::Catalog;
    use crate::catalog::name::Name;
    use crate::catalog::numbers::Form;
    use crate::catalog::table::alteration::tests::done;
    use crate::row::element::{Edge, Owner};
    use crate::run::Broken;
    use crate::run::fault::Fault;

    /// People, whose age lies in a column and whose name in their records.
    struct People {
        catalog: Catalog,
        name: PropertyId,
        age: PropertyId,
    }

    impl People {
        fn new() -> Self {
            let sql = "CREATE TABLE person (name TEXT, age INTEGER STORAGE INLINE)";
            let (catalog, _) = done(&Catalog::default(), sql);
            let of = |name| catalog.property(&Name::new(name).unwrap()).unwrap();
            let (name, age) = (of("name"), of("age"));
            Self { catalog, name, age }
        }

        /// Nothing about them.
        fn unknown(&self) -> Properties {
            Properties::laid(self.catalog.layouts())
        }

        /// What someone of the age 7 has in the column.
        fn seven(&self) -> Cell {
            let laying = self
                .unknown()
                .laying(&Record::of([(self.age, seven())]).unwrap());
            let change = laying.changes(vertex(1)).next().unwrap();
            let Change::SetProperty {
                property, value, ..
            } = change
            else {
                panic!("{change:?} sets nothing");
            };
            Cell::new(property, value)
        }
    }

    fn seven() -> Vec<u8> {
        Value::Int32(7).to_binary_bytes().unwrap()
    }

    fn ada() -> Vec<u8> {
        Value::Text("Ada".to_owned()).to_binary_bytes().unwrap()
    }

    fn vertex(number: u32) -> GlobalVertexId {
        GlobalVertexId::new(Vgp::new(3), NodeId::new(number))
    }

    fn refusal(failure: Failure) -> Refusal {
        let vgp = vertex(1).vgp();
        Refusal::Failed { vgp, failure }
    }

    #[test]
    fn nothing_is_absent_until_the_mark_of_the_partition_says_so() {
        let people = People::new();
        let (one, node) = (vertex(1), Owner::Node(vertex(1)));
        let mut known = people.unknown();
        let wanted = |property| Err(Want::Property(one, property));
        known.add_rest(one, Record::default());
        assert_eq!(known.get(node, people.name), wanted(people.name));
        known.add_none(one, people.age);
        assert_eq!(known.get(node, people.age), wanted(people.age));

        let mark = people.catalog.mark();
        assert_eq!(known.mark(one.vgp(), mark.next()), Err(Fault::Unlaid));
        assert_eq!(known.get(node, people.name), wanted(people.name));
        assert_eq!(known.mark(one.vgp(), mark), Ok(()));
        assert_eq!(known.get(node, people.name), Ok(None));
        assert_eq!(known.get(node, people.age), Ok(None));
        known.add_cell(one, &people.seven()).unwrap();
        assert_eq!(known.get(node, people.age), Ok(Some(seven().as_slice())));
    }

    #[test]
    fn a_property_is_absent_whatever_was_told_of_others() {
        let people = People::new();
        let one = vertex(1);
        let mut known = people.unknown();
        let is_absent = |property, cells: &[Cell], beside: &Properties| {
            let read = Read {
                apart: BTreeSet::from([(one, property)]),
                cells: BTreeMap::from([(one, cells.to_vec())]),
                ..Read::default()
            };
            read.absent(beside).contains(&one)
        };
        let cells = [people.seven()];
        assert!(!is_absent(people.age, &cells, &known));
        assert!(is_absent(people.age, &[], &known));
        assert!(is_absent(people.name, &cells, &known));
        // Its record may be known from before.
        known.add_rest(one, Record::of([(people.name, ada())]).unwrap());
        assert!(!is_absent(people.name, &[], &known));
        assert!(is_absent(people.age, &[], &known));
    }

    #[test]
    fn a_vertex_that_is_not_there_has_nothing_and_any_other_refusal_is_told() {
        let mut read = Read::default();
        let mut found = |failure| {
            let all = GraphRead::Properties(vertex(1));
            read.found::<Infallible>(all, Err(refusal(failure)))
        };
        assert!(found(Failure::Missing).is_ok());
        let declined = found(Failure::Declined);
        assert!(matches!(declined, Err(Broken::Graph(_))), "{declined:?}");
        assert!(read.cells.is_empty());
    }

    #[test]
    fn only_a_vertex_that_need_not_be_there_may_be_missing() {
        let one = vertex(1);
        let taught = |failure, doubted: Option<GlobalVertexId>| {
            let read = Read {
                labels: vec![(one, Err(refusal(failure)))],
                doubted: doubted.into_iter().collect(),
                ..Read::default()
            };
            let taught = read.teach::<Infallible>(&mut Properties::default());
            taught.ok()
        };
        let none = Some(vec![(one, None)]);
        assert_eq!(taught(Failure::Missing, Some(one)), none);
        assert_eq!(taught(Failure::Missing, None), None);
        assert_eq!(taught(Failure::Declined, Some(one)), None);
    }

    #[test]
    fn what_is_told_whole_has_nothing_that_belongs_in_a_column() {
        let people = People::new();
        let known = people.unknown();
        let named = Record::of([(people.name, ada())]).unwrap();
        let loose = Record::of([(people.age, seven())]).unwrap();
        let both = Record::of([(people.name, ada()), (people.age, seven())]).unwrap();
        let node = Owner::Node(vertex(1));
        let cells = [people.seven()];
        let whole = known.plain(node, Some(named.to_bytes()), &cells);
        assert_eq!(whole, Some((node, Some(both.to_bytes()))));
        assert_eq!(known.plain(node, Some(loose.to_bytes()), &[]), None);
        assert_eq!(known.plain(node, None, &[]), Some((node, None)));

        // An edge has nothing in those.
        let label = Form::Numbered.label(EdgeLabel::new(0x8000)).unwrap();
        let edge = Edge::new(Ends::new(vertex(1), label, vertex(2)), 1);
        let bytes = Some(loose.to_bytes());
        let told = known.plain(Owner::Edge(edge), bytes.clone(), &[]);
        assert_eq!(told, Some((Owner::Edge(edge), bytes)));
    }
}
