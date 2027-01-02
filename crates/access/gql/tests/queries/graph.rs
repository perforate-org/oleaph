//! Graphs held in memory.

pub(crate) mod asked;
mod crowded;
mod defined;
mod edited;
mod gathered;
mod less;
mod scored;
mod within;

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use futures_util::FutureExt as _;
use lara_graph::{Direction, EdgeLabel, NodeLabel};
use leaph_gql::value::uuid::Uuid;
use oleaph_codec::Order;
use oleaph_data::{Record, Value as _};
use oleaph_gql::{
    Allowed, Answer, Answered, Apart, BadName, Beginning, Bond, Broken, By, Carried, Carriers,
    Catalog, Changes, Counted, Distance, End, Fault, Fragment, Going, Graph, IndexId, Listing,
    Mark, Name, Named, Numbered, Outline, Page, Paged, Pages, Parsed, Parted, Phase, Query,
    RecordOf, Scored, Scoring, Seen, Sequence, Sharing, Sorted, Stretch, Tallied, Text, Undeclared,
    Unfit, Unindexed, Unkept, Uuids, Value, View, Viewed, places,
};
use oleaph_graph::{
    AnyProperty, Applied, Ask, Bounds, Change, EdgesDirected, Ends, Found, GlobalVertexId,
    GraphRead, Neighbors, NodeLabels, Partitions, Past, PropertiesOf, PropertyValue, Refusal,
    SharedMemory, Vgp,
};
use oleaph_shares::Room;

pub(crate) use self::gathered::Gathered;

/// The partitions of the nodes, one after another.
const PARTITIONS: [u32; 4] = [1, 9, 2, 10];

/// How many fragments no query of these tests comes near to sending.
const MOST_TRIPS: usize = 100_000;

/// How many steps a shard takes rows, and how many rows it makes of them,
/// before it pauses.
const MOST_STEPS: usize = 5;
/// How often it goes on with a fragment.
const TURNS: usize = 2;
/// How many rows go to a shard together: fewer than there are.
const MOST_TOGETHER: NonZeroUsize = NonZeroUsize::new(3).unwrap();
/// How many fragments are as small as that. Those after them are larger and
/// larger, so that a query of very many rows comes to its end.
const PATIENCE: usize = 256;
/// How many pages an answer comes in at most.
const MOST_PAGES: usize = 10_000;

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
    #[error(transparent)]
    Fault(#[from] Fault),
    #[error(transparent)]
    Undeclared(#[from] Undeclared),
    #[error(transparent)]
    Unindexed(#[from] Unindexed),
    #[error(transparent)]
    Unkept(#[from] Unkept),
    #[error(transparent)]
    BadName(#[from] BadName),
    #[error("this defines no table")]
    Undefined,
    #[error("the answer lacks a name")]
    Nameless,
}

/// A graph, what lies beside its nodes, and the names in it.
#[derive(Debug)]
pub(crate) struct Held {
    partitions: Partitions<SharedMemory>,
    records: BTreeMap<RecordOf, Vec<u8>>,
    /// How many edits were made.
    edits: u64,
    nodes: Vec<GlobalVertexId>,
    catalog: Catalog,
    /// The entries of the indexes in the catalog.
    entries: BTreeMap<Vec<u8>, Vec<u8>>,
    /// How many fragments were sent to a shard.
    trips: AtomicUsize,
    /// How often it was read where edges of any label lead.
    spreads: AtomicUsize,
    /// How many rows were in them.
    sent: AtomicUsize,
    /// How often a shard goes on with a fragment.
    turns: usize,
    /// How many vertices and records were read from outside of their shard.
    fetched: AtomicUsize,
    /// How many bytes of records were read at once, at most.
    largest: AtomicUsize,
    /// What it says of its indexes.
    mark: Mark,
    /// How many stretches of indexes were looked at.
    looks: AtomicUsize,
    /// How many entries were found there.
    found: AtomicUsize,
    /// How often all vertices were looked at.
    scans: AtomicUsize,
    /// How often something random was asked for.
    draws: AtomicUsize,
    /// How often edges of a vertex were, whatever they lead to.
    sides: AtomicUsize,
    /// How many ends of edges it told of, one by one.
    ends: AtomicUsize,
    /// Why it tells of no edge between two vertices.
    refusal: Option<Refusal>,
    /// The indexes that do not have all texts yet.
    unbuilt: BTreeSet<IndexId>,
    /// How often an index was asked for the best of its texts.
    best: AtomicUsize,
    /// How often one was asked of some texts that it was told.
    these: AtomicUsize,
    /// How often one was to say by itself which texts there are.
    told_apart: AtomicUsize,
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
            records: BTreeMap::new(),
            edits: 0,
            nodes: Vec::new(),
            catalog: Catalog::default().learn(names).unwrap(),
            entries: BTreeMap::new(),
            trips: AtomicUsize::new(0),
            spreads: AtomicUsize::new(0),
            sent: AtomicUsize::new(0),
            turns: TURNS,
            fetched: AtomicUsize::new(0),
            largest: AtomicUsize::new(0),
            mark: Mark::default(),
            looks: AtomicUsize::new(0),
            found: AtomicUsize::new(0),
            scans: AtomicUsize::new(0),
            draws: AtomicUsize::new(0),
            sides: AtomicUsize::new(0),
            ends: AtomicUsize::new(0),
            refusal: None,
            unbuilt: BTreeSet::new(),
            best: AtomicUsize::new(0),
            these: AtomicUsize::new(0),
            told_apart: AtomicUsize::new(0),
        };
        for vgp in PARTITIONS {
            held.partitions.hold(Vgp::new(vgp)).unwrap();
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
        let _none = self
            .records
            .insert(RecordOf::vertex(vertex), record.to_bytes());
    }

    /// Calls the `number` that a program gave a label or a property what
    /// `named` says.
    pub(crate) fn call(&mut self, number: u16, named: &Named) {
        self.catalog = self.catalog.call(number, named).unwrap();
    }

    /// Makes `change`, which a program does that numbers what it names itself.
    pub(crate) fn number(&mut self, change: &Change) {
        let _applied = self.partitions.apply(change).unwrap();
    }

    /// What there is where `ask` asks.
    pub(crate) fn numbered<A: Ask>(&self, ask: A) -> A::Found {
        A::found(self.partitions.read(&ask.read()).unwrap()).unwrap()
    }

    /// Adds an edge that goes by the number of those of `label` that have
    /// properties, and carries nothing.
    pub(crate) fn link_unnumbered(&mut self, label: &str) {
        let label: EdgeLabel = self.catalog.edge_label(&name(label)).unwrap();
        let with = EdgeLabel::new(label.id() + 1);
        let ends = Ends::new(self.nodes[0], with, self.nodes[1]);
        let _applied = self.partitions.apply(&Change::AddEdge(ends)).unwrap();
    }

    /// The graph when it tells of no edge between two vertices, for `refusal`.
    pub(crate) fn refusing(self, refusal: Refusal) -> Self {
        let refusal = Some(refusal);
        Self { refusal, ..self }
    }

    /// Has the index called `index` lack texts.
    pub(crate) fn unbuild(&mut self, index: &str) {
        let (id, _) = self.catalog.index_named(&name(index)).unwrap();
        let _new = self.unbuilt.insert(id);
    }

    /// The graph on shards that take no row on.
    pub(crate) fn idle(self) -> Self {
        Self { turns: 0, ..self }
    }

    /// The graph on shards that take every row as far as they can.
    pub(crate) fn patient(self) -> Self {
        Self { turns: 100, ..self }
    }

    /// How often it was read where edges of any label lead, of many vertices together.
    pub(crate) fn spreads(&self) -> usize {
        self.spreads.load(Ordering::Relaxed)
    }

    /// How many fragments were sent to a shard.
    pub(crate) fn trips(&self) -> usize {
        self.trips.load(Ordering::Relaxed)
    }

    /// How many rows were in them, all together.
    pub(crate) fn sent(&self) -> usize {
        self.sent.load(Ordering::Relaxed)
    }

    /// How many vertices and records were read from outside of their shard.
    pub(crate) fn fetched(&self) -> usize {
        self.fetched.load(Ordering::Relaxed)
    }

    /// How often all vertices were looked at.
    pub(crate) fn scans(&self) -> usize {
        self.scans.load(Ordering::Relaxed)
    }

    /// How often an index was to say by itself which texts there are.
    pub(crate) fn told_apart(&self) -> usize {
        self.told_apart.load(Ordering::Relaxed)
    }

    /// How often an index was asked for the best of its texts.
    pub(crate) fn best(&self) -> usize {
        self.best.load(Ordering::Relaxed)
    }

    /// How often an index was asked of some texts that it was told.
    pub(crate) fn these(&self) -> usize {
        self.these.load(Ordering::Relaxed)
    }

    /// This, with indexes that heard of what is only in `newer`.
    pub(crate) fn with_indexes_of(self, newer: &Self) -> Self {
        Self {
            entries: newer.entries.clone(),
            ..self
        }
    }

    /// How often edges of a vertex were looked at, whatever they lead to.
    pub(crate) fn sides(&self) -> usize {
        self.sides.load(Ordering::Relaxed)
    }

    /// How many ends of edges were told of, one by one.
    pub(crate) fn ends(&self) -> usize {
        self.ends.load(Ordering::Relaxed)
    }

    /// The vertices that carry `label`, or all of them without one, in order.
    fn carrying(&self, label: Option<NodeLabel>) -> Vec<GlobalVertexId> {
        let carries = |vertex: &GlobalVertexId| {
            label.is_none_or(|label| {
                let labels = self.partitions.node_labels(*vertex).unwrap();
                labels.contains(&label)
            })
        };
        let mut listed: Vec<_> = self.nodes.iter().copied().filter(carries).collect();
        listed.sort_unstable();
        listed
    }

    /// Those that carry `label`, but for those that `bounds` rule out.
    fn left_by(&self, label: NodeLabel, bounds: &[Bounds]) -> Vec<GlobalVertexId> {
        Past::since(0).sifted(&self.partitions, (label, bounds), (0, |_| true))
    }

    /// What there is of each of `asks`.
    fn found<A: Ask>(&self, asks: &[A]) -> Vec<Result<A::Found, Refusal>> {
        let found = asks.iter().map(|ask| {
            let read = ask.read();
            let is_side = !matches!(read, GraphRead::Between(_) | GraphRead::Labels(_));
            let _before = self
                .sides
                .fetch_add(usize::from(is_side), Ordering::Relaxed);
            assert_ne!(read.vgp(), Vgp::NOWHERE, "a node with no place yet");
            if let (GraphRead::Between(_), Some(refusal)) = (&read, self.refusal) {
                return Err(refusal);
            }
            let found = self.partitions.read(&read)?;
            let ends = if let Found::Neighbors(ends) = &found {
                ends.len()
            } else if let Found::Edges(edges) = &found {
                edges.len()
            } else {
                0
            };
            let _told = self.ends.fetch_add(ends, Ordering::Relaxed);
            Ok(A::found(found).unwrap())
        });
        found.collect()
    }

    /// What each of `records` holds.
    fn kept(&self, records: &[RecordOf]) -> Vec<Option<Vec<u8>>> {
        let held = |record: &RecordOf| self.records.get(record).cloned();
        records.iter().map(held).collect()
    }

    /// The same, where they come to no more than `most` bytes.
    fn kept_within(&self, records: &[RecordOf], most: usize) -> Option<Vec<Option<Vec<u8>>>> {
        let kept = self.kept(records);
        let bytes = kept.iter().flatten().map(Vec::len).sum();
        let _before = (bytes <= most).then(|| self.largest.fetch_max(bytes, Ordering::Relaxed))?;
        Some(kept)
    }

    /// How many bytes of records were read at once, at most.
    pub(crate) fn largest(&self) -> usize {
        self.largest.load(Ordering::Relaxed)
    }

    /// How many records there are of edges.
    pub(crate) fn revisions(&self) -> usize {
        let nodes: BTreeSet<_> = self.nodes.iter().copied().map(RecordOf::vertex).collect();
        let records = self.records.keys();
        records.filter(|record| !nodes.contains(record)).count()
    }

    /// The names that the graph goes by.
    pub(crate) const fn catalog(&self) -> &Catalog {
        &self.catalog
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
        let query = Query::new(&Parsed::gql(text)?, &self.catalog, parameters)?;
        named(self.shown_by(&self.catalog, &query)?)
    }

    /// The answer to the GQL `text`, and how much of the graph was read for it.
    pub(crate) fn tallied(&self, text: &str) -> (Answer, u64) {
        let query = Query::new(&Parsed::gql(text).unwrap(), &self.catalog, &BTreeMap::new());
        let (query, graph) = (query.unwrap(), Tallied::new(self));
        let answered = async { query.run(&graph).await?.answer(&self.catalog).await };
        let answer = named(answered.now_or_never().unwrap().unwrap()).unwrap();
        (answer, graph.rows())
    }

    /// The answer to the SQL `text`, and that of two shards.
    pub(crate) fn sql(
        &self,
        text: &str,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<[Answer; 2], Failed> {
        let query = Query::new(&Parsed::sql(text)?, &self.catalog, parameters)?;
        let answer = named(self.shown_by(&self.catalog, &query)?)?;
        Ok([answer, self.asked_apart(&query)?])
    }

    /// Carries out the SQL `text`. When it fails, the graph is as it was.
    pub(crate) fn sql_edit(&mut self, text: &str) -> Result<Changes, Failed> {
        Ok(edited::edit(self, &[Text::sql(text)], &BTreeMap::new())?.1)
    }

    /// Declares, changes or drops the table that the SQL `text` says. When it
    /// comes to nothing, the graph is as it was.
    pub(crate) fn define(&mut self, text: &str) -> Result<(), Failed> {
        defined::define(self, text)
    }

    /// Makes the indexes, or has them gone, that the GQL `text` says.
    pub(crate) fn index(&mut self, text: &str) -> Result<(), Failed> {
        defined::index_as(self, text)
    }

    /// Asks again what fills the table that the SQL `text` says: how many statements
    /// that took.
    pub(crate) fn refresh(&mut self, text: &str) -> Result<usize, Failed> {
        defined::refresh(self, text)
    }

    /// Carries out `texts` at once, some of which say what there may
    /// be: what each query answers. When one fails, the graph is as it was.
    pub(crate) fn within(&mut self, texts: &[&str]) -> Result<Vec<Answer>, Failed> {
        within::within(self, texts)
    }

    /// The nodes that carry `label`.
    fn with_label(&self, label: NodeLabel) -> Vec<GlobalVertexId> {
        let carries = |vertex: &&GlobalVertexId| {
            let labels = self.partitions.read(&NodeLabels::new(**vertex).read());
            NodeLabels::found(labels.unwrap()).unwrap().contains(&label)
        };
        self.nodes.iter().filter(carries).copied().collect()
    }

    /// Carries out the edit `text`, and says what it answers and what it
    /// changed. When it fails, the graph is as it was.
    pub(crate) fn edit(
        &mut self,
        text: &str,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<(Answer, Changes), Failed> {
        let (mut answers, changes) = edited::edit(self, &[Text::gql(text)], parameters)?;
        Ok((answers.remove(0), changes))
    }

    /// Carries out the edits `texts` at once: what each answers. When one
    /// fails, the graph is as it was.
    pub(crate) fn edits(&mut self, texts: &[&str]) -> Result<Vec<Answer>, Failed> {
        let texts: Vec<_> = texts.iter().copied().map(Text::gql).collect();
        self.edits_of(&texts)
    }

    /// As [`Self::edits`], each in its own language.
    pub(crate) fn edits_of(&mut self, texts: &[Text]) -> Result<Vec<Answer>, Failed> {
        Ok(edited::edit(self, texts, &BTreeMap::new())?.0)
    }

    /// Carries out the edits `texts` at once, as someone who may do what is
    /// `allowed`.
    pub(crate) fn edits_as(
        &mut self,
        allowed: &Allowed,
        texts: &[Text],
        parameters: &BTreeMap<String, Value>,
    ) -> Result<(Vec<Answer>, Changes), Failed> {
        edited::edit_as(self, allowed, texts, parameters)
    }

    /// Carries out the edits `texts` at once in the part of the graph where all
    /// is `allowed`.
    pub(crate) fn edits_in(&mut self, allowed: &Allowed, texts: &[Text]) -> Result<(), Failed> {
        edited::edit_openly(self, allowed, texts).map(|_done| ())
    }

    /// What `outline` comes to over this graph.
    pub(crate) fn told(&self, outline: &Outline) -> Result<Changes, Broken<Infallible>> {
        self.told_by(self, outline)
    }

    /// As [`Self::told`], to one who has the names that `other` has.
    pub(crate) fn told_by(
        &self,
        other: &Self,
        outline: &Outline,
    ) -> Result<Changes, Broken<Infallible>> {
        let changes = outline.changes(self, &other.catalog);
        changes.now_or_never().unwrap()
    }

    /// This graph with an index of the vertices of `label` by all of `properties`,
    /// in turn.
    pub(crate) fn indexed_by(self, label: &str, properties: &[&str]) -> Self {
        let of = Carriers::Nodes(self.catalog.node_label(&name(label)).unwrap());
        let by = properties.iter().map(|property| {
            let property = self.catalog.property(&name(property)).unwrap();
            Sorted::from(property)
        });
        let by: By = By::new(by).unwrap();
        let called = [&[label], properties].concat().join("_");
        self.indexing(&called, (of, by), Sharing::Many)
    }

    /// This graph with an index of the edges of `label`, or else of the
    /// vertices, by `property`.
    pub(crate) fn indexed(self, [label, property]: [&str; 2], sharing: Sharing) -> Self {
        let called = name(label);
        let edges = self.catalog.edge_label(&called).map(Carriers::Edges);
        let nodes = || self.catalog.node_label(&called).map(Carriers::Nodes);
        let of = edges.or_else(nodes).unwrap();
        let by = self.catalog.property(&name(property)).unwrap().into();
        self.indexing(&format!("{label}_{property}"), (of, by), sharing)
    }

    /// This graph with an index of the edges of `label` by `property`, of each
    /// vertex that is this `end` of them.
    pub(crate) fn indexed_at(self, end: End, [label, property]: [&str; 2]) -> Self {
        let edges = self.catalog.edge_label(&name(label)).unwrap();
        let called = format!("{label}_{property}_{end:?}");
        let by = self.catalog.property(&name(property)).unwrap().into();
        self.indexing(&called, (Carriers::EdgesAt(end, edges), by), Sharing::Many)
    }

    fn indexing(mut self, called: &str, of: (Carriers, By), sharing: Sharing) -> Self {
        let named = called.parse().unwrap();
        (self.catalog, _) = self.catalog.index(&named, of, sharing).unwrap();
        self.entries = self.wanted_entries();
        self
    }

    /// This graph with its indexes ready for queries, all of whose
    /// partitions say so.
    pub(crate) fn ready(mut self) -> Self {
        let made: Vec<_> = self.catalog.indexes().iter().map(|(id, _)| id).collect();
        for id in made {
            self.catalog = self.catalog.advance(id, Phase::Ready).unwrap();
        }
        self.mark = self.catalog.mark();
        self
    }

    /// This graph as it says `mark` of its indexes.
    pub(crate) fn marked(self, mark: Mark) -> Self {
        Self { mark, ..self }
    }

    /// This graph as whoever goes by `catalog` asks it.
    pub(crate) fn by(&self, catalog: Catalog) -> Self {
        Self {
            catalog,
            ..self.clone()
        }
    }

    /// How many properties vertices have in their records, and how many in
    /// columns of the graph.
    pub(crate) fn lying(&self) -> [usize; 2] {
        let records = self.nodes.iter().filter_map(|vertex| {
            let record = self.records.get(&RecordOf::vertex(*vertex))?;
            assert!(!record.is_empty(), "one without properties is none");
            Some(Record::from_bytes(record.clone()).unwrap().iter().count())
        });
        let columns = self.nodes.iter().map(|vertex| self.columns(*vertex).len());
        [records.sum(), columns.sum()]
    }

    /// What `vertex` has in columns.
    fn columns(&self, vertex: GlobalVertexId) -> Vec<(AnyProperty, PropertyValue)> {
        let found = self.partitions.read(&PropertiesOf::new(vertex).read());
        PropertiesOf::found(found.unwrap()).unwrap()
    }

    /// How many stretches of indexes were looked at.
    pub(crate) fn looks(&self) -> usize {
        self.looks.load(Ordering::Relaxed)
    }

    /// How many entries were found where indexes were looked at.
    pub(crate) fn looked_at(&self) -> usize {
        self.found.load(Ordering::Relaxed)
    }

    fn count_found<T>(&self, entries: &[Vec<T>]) {
        let more = entries.iter().map(Vec::len).sum();
        let _before = self.found.fetch_add(more, Ordering::Relaxed);
    }

    /// How many entries its indexes have.
    pub(crate) fn entries(&self) -> usize {
        self.entries.len()
    }

    /// Whether all of `entries` are in its indexes.
    pub(crate) fn has_entries(&self, entries: &BTreeMap<Vec<u8>, Vec<u8>>) -> bool {
        let mut entries = entries.iter();
        entries.all(|(key, value)| self.entries.get(key) == Some(value))
    }

    /// Whether the entries of its indexes are those of its nodes and edges.
    pub(crate) fn is_indexed_right(&self) -> bool {
        self.entries == self.wanted_entries()
    }

    fn wanted_entries(&self) -> BTreeMap<Vec<u8>, Vec<u8>> {
        let mut entries = BTreeMap::new();
        for vertex in &self.nodes {
            let labels = self.partitions.read(&NodeLabels::new(*vertex).read());
            let labels = NodeLabels::found(labels.unwrap()).unwrap();
            let record = self.records.get(&RecordOf::vertex(*vertex));
            let record = record.map(|bytes| Record::from_bytes(bytes.clone()).unwrap());
            let record = self
                .catalog
                .whole(record.unwrap_or_default(), self.columns(*vertex));
            let seen = Seen::Node(&labels, record.as_ref().unwrap());
            let places = places(self.catalog.indexes(), seen).unwrap();
            entries.extend(places.iter().map(|place| place.entry(*vertex)));
            entries.extend(self.wanted_edges(*vertex));
        }
        entries
    }

    /// The edges under `label` that leave `vertex` and have properties.
    pub(crate) fn told_edges(
        &self,
        vertex: GlobalVertexId,
        label: EdgeLabel,
    ) -> Vec<(Bond, Record)> {
        let read = |with| {
            let edges = EdgesDirected::new(Neighbors::new(vertex, with, Direction::Outgoing));
            let edges = self.partitions.read(&edges.read()).unwrap();
            let edges = EdgesDirected::found(edges).unwrap().into_iter();
            edges.map(move |(to, carried)| (Ends::new(vertex, with, to), carried.unwrap()))
        };
        let [numbered, packed] = [1, 2].map(|more| read(EdgeLabel::new(label.id() + more)));
        let numbered = numbered.map(|(ends, carried)| {
            let number = carried.read::<u64>().unwrap();
            // One left without properties has no record.
            let record = self.records.get(&RecordOf::edge(ends, number));
            let record = record.map(|bytes| Record::from_bytes(bytes.clone()).unwrap());
            let edge = Bond::Numbered(Numbered { ends, number });
            (edge, record.unwrap_or_default())
        });
        let packed = packed.map(|(ends, carried)| {
            let record = self.catalog.carried(ends.label(), &carried).unwrap();
            (Bond::Packed(ends, carried), record)
        });
        numbered.chain(packed).collect()
    }

    /// The entries of the edges that leave `vertex`.
    fn wanted_edges(&self, vertex: GlobalVertexId) -> Vec<(Vec<u8>, Vec<u8>)> {
        let mut entries = Vec::new();
        let indexes = self.catalog.indexes().iter();
        let labels = indexes.filter_map(|(_, index)| match index.carriers() {
            Carriers::Edges(label) | Carriers::EdgesAt(_, label) => Some(label),
            Carriers::Nodes(_) => None,
        });
        for label in labels {
            let edges = self.told_edges(vertex, label).into_iter();
            entries.extend(edges.flat_map(|(edge, record)| {
                let seen = Seen::Edge(label, &record);
                let places = places(self.catalog.indexes(), seen).unwrap();
                let edge = edge.numbered().unwrap();
                let gained = places.iter().map(|place| place.edge_entry(edge));
                gained.collect::<Vec<_>>()
            }));
        }
        entries
    }

    /// The answer to `text` for whoever is `allowed` so.
    pub(crate) fn seen(
        &self,
        allowed: &Allowed,
        text: &Text,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Failed> {
        let view = View::new(allowed, &self.catalog);
        let query = Query::new(&Parsed::of(text)?, view.catalog(), parameters)?;
        let viewed = Viewed::new(&view, self);
        let answered = async { query.run(&viewed).await?.answer(view.catalog()).await };
        let answered = answered.now_or_never().unwrap();
        viewed.sure()?;
        named(answered?)
    }

    /// As [`Self::seen`], made by two shards.
    pub(crate) fn seen_apart(
        &self,
        allowed: &Allowed,
        text: &Text,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Failed> {
        let view = View::new(allowed, &self.catalog);
        let query = Query::new(&Parsed::of(text)?, view.catalog(), parameters)?;
        let viewed = Viewed::new(&view, self);
        let answered = async { query.spread(&viewed).await?.answer(view.catalog()).await };
        let answered = answered.now_or_never().unwrap();
        let sure = viewed.sure();
        let all = Gathered::new(self);
        let seen = Viewed::new(&view, &all);
        let together = async { query.spread(&seen).await?.answer(view.catalog()).await };
        let together = self.uncounted(|| together.now_or_never().unwrap());
        // What one shard is not sure of, neither are two.
        sure.and_then(|()| seen.sure())?;
        alike(&query, &answered, &together);
        named(answered?)
    }

    /// The answer to `text`, made by two shards.
    pub(crate) fn spread(
        &self,
        text: &str,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Failed> {
        self.asked_apart(&Query::new(&Parsed::gql(text)?, &self.catalog, parameters)?)
    }

    /// The answer to `text`, made by one shard that holds all.
    pub(crate) fn gathered(
        &self,
        text: &str,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Failed> {
        let query = Query::new(&Parsed::gql(text)?, &self.catalog, parameters)?;
        let all = Gathered::new(self);
        let answered = async { query.spread(&all).await?.answer(&self.catalog).await };
        named(answered.now_or_never().unwrap()?)
    }

    /// The rows that one shard which holds all answers `text` with, and how
    /// often that took more than a little effort.
    pub(crate) fn effort(&self, text: &str) -> (Vec<Vec<Value>>, usize) {
        let (answer, strained) = self.at_one_shard(text);
        (answer.unwrap().rows().to_vec(), strained)
    }

    /// What one shard which holds all answers `text` with, and how often that
    /// took more than a little effort.
    pub(crate) fn at_one_shard(&self, text: &str) -> (Result<Answer, Failed>, usize) {
        let parsed = Parsed::gql(text).unwrap();
        let query = Query::new(&parsed, &self.catalog, &BTreeMap::new()).unwrap();
        let all = Gathered::new(self);
        let answered = async { query.spread(&all).await?.answer(&self.catalog).await };
        let answered = answered.now_or_never().unwrap();
        let answer = answered.map(|answer| named(answer).unwrap());
        (answer.map_err(Failed::Broken), all.strained())
    }

    /// What `work` comes to, which nothing here counts.
    fn uncounted<T>(&self, work: impl FnOnce() -> T) -> T {
        let counts = [
            &self.trips,
            &self.spreads,
            &self.sent,
            &self.fetched,
            &self.looks,
            &self.found,
            &self.scans,
            &self.sides,
            &self.ends,
            &self.best,
        ];
        let were = counts.map(|count| count.load(Ordering::Relaxed));
        let done = work();
        for (count, before) in counts.into_iter().zip(were) {
            count.store(before, Ordering::Relaxed);
        }
        done
    }

    /// The answer to `query`, made by two shards: one that holds all makes the
    /// same.
    fn asked_apart(&self, query: &Query) -> Result<Answer, Failed> {
        let apart = async { query.spread(self).await?.answer(&self.catalog).await };
        let apart = apart.now_or_never().unwrap();
        let all = Gathered::new(self);
        let together = async { query.spread(&all).await?.answer(&self.catalog).await };
        let together = self.uncounted(|| together.now_or_never().unwrap());
        if self.turns > 0 {
            alike(query, &apart, &together);
            let paged = self.uncounted(|| self.by_pages(query).now_or_never().unwrap());
            alike(query, &paged, &together);
        }
        named(apart?)
    }

    /// What `text` answers at once, and by pages, where `room` is all there is
    /// for it.
    pub(crate) fn in_room(
        &self,
        text: &str,
        parameters: &BTreeMap<String, Value>,
        room: &Room,
    ) -> [Result<Vec<Vec<Value>>, Failed>; 2] {
        let query = Query::new(&Parsed::gql(text).unwrap(), &self.catalog, parameters);
        let query = query.unwrap().in_room(room.clone());
        let whole = async { query.spread(self).await?.answer(&self.catalog).await };
        let whole = whole.now_or_never().unwrap();
        let whole = whole.map_err(Failed::Broken).and_then(named);
        let paged = async {
            let mut all = Vec::new();
            let mut pages = Pages::of(&query, self, NonZeroUsize::new(16).unwrap()).await?;
            let mut told = 0;
            while !pages.is_done() {
                told = further(told);
                let page = pages
                    .next(&query, self)
                    .await?
                    .answer(&self.catalog)
                    .await?;
                let page = named(page).unwrap();
                pages.told(&page);
                all.extend_from_slice(page.rows());
            }
            Ok(all)
        };
        let paged = paged.now_or_never().unwrap().map_err(Failed::Broken);
        [whole.map(|answer| answer.rows().to_vec()), paged]
    }

    /// What `query` answers, two rows on their way to it at a time.
    async fn by_pages(&self, query: &Query) -> Result<Answered, Broken<Infallible>> {
        let mut pages = Pages::of(query, self, NonZeroUsize::new(2).unwrap()).await?;
        let mut answer = pages.next(query, self).await?.answer(&self.catalog).await?;
        let mut told = 1;
        while !pages.is_done() {
            told = further(told);
            let next = pages.next(query, self).await?.answer(&self.catalog).await?;
            let (Answered::Named(one) | Answered::Numbered(one)) = &answer;
            let (Answered::Named(more) | Answered::Numbered(more)) = &next;
            let rows = [one.rows(), more.rows()].concat();
            let both = Answer::new(one.columns().to_vec(), rows);
            answer = match (answer, next) {
                (Answered::Named(_), Answered::Named(_)) => Answered::Named(both),
                _ => Answered::Numbered(both),
            };
        }
        Ok(answer)
    }
}

/// One page more than `told`: fails when there is no end to them.
fn further(told: usize) -> usize {
    assert!(told < MOST_PAGES, "pages without end");
    told.saturating_add(1)
}

/// Fails unless `one` and `other` answer `query` alike, but for the order
/// of rows that may come in any.
fn alike(
    query: &Query,
    one: &Result<Answered, Broken<Infallible>>,
    other: &Result<Answered, Broken<Infallible>>,
) {
    let rows = |answered: &Result<Answered, Broken<Infallible>>| match answered {
        Ok(Answered::Named(answer) | Answered::Numbered(answer)) => {
            let shown = answer.rows().iter().map(|row| format!("{row:?}"));
            let mut shown: Vec<_> = shown.collect();
            shown.sort();
            Ok(shown)
        }
        Err(broken) => Err(broken.to_string()),
    };
    let (one, other) = (rows(one), rows(other));
    // Which rows are the first may be told by no order, and which of the paths that
    // are as long as each other a search chooses by nothing at all.
    let is_cut = ["LIMIT", "OFFSET", "FETCH", "chosen: Paths("];
    if is_cut.iter().any(|cut| format!("{query:?}").contains(cut)) {
        let many = |shown: Result<Vec<_>, _>| shown.map(|all| all.len());
        assert_eq!(many(one), many(other), "{query:?}");
    } else {
        assert_eq!(one, other, "{query:?}");
    }
}

/// `answered`, which lacks no name.
fn named(answered: Answered) -> Result<Answer, Failed> {
    match answered {
        Answered::Named(answer) => Ok(answer),
        Answered::Numbered(_) => Err(Failed::Nameless),
    }
}

/// The partitions of a [`Held`] on one of two shards.
struct Half<'h> {
    held: &'h Held,
    shard: u32,
}

/// The shard that holds `vgp`: any two nodes in a row are on two.
fn shard(vgp: Vgp) -> u32 {
    u32::from(vgp.get() >= 8)
}

impl Half<'_> {
    /// Whether it holds all of `wanted`, or the first that it does not.
    fn holds(&self, wanted: impl Iterator<Item = Vgp>) -> Result<(), Apart<Infallible>> {
        let mut others = wanted.filter(|vgp| shard(*vgp) != self.shard);
        others
            .next()
            .map_or(Ok(()), |vgp| Err(Apart::Elsewhere(vgp)))
    }
}

impl Graph for Half<'_> {
    type Error = Apart<Infallible>;

    const DISTANCE: Distance = Distance::Near;

    fn has(&self, vgp: Vgp) -> bool {
        shard(vgp) == self.shard
    }

    async fn read<A: Ask + Send + Sync>(
        &self,
        asks: &[A],
    ) -> Result<Vec<Result<A::Found, Refusal>>, Apart<Infallible>> {
        self.holds(asks.iter().map(|ask| ask.read().vgp()))?;
        Ok(self.held.found(asks))
    }

    async fn records(
        &self,
        records: &[RecordOf],
    ) -> Result<Vec<Option<Vec<u8>>>, Apart<Infallible>> {
        self.holds(records.iter().map(RecordOf::vgp))?;
        Ok(self.held.kept(records))
    }

    async fn records_within(
        &self,
        records: &[RecordOf],
        most: usize,
    ) -> Result<Option<Vec<Option<Vec<u8>>>>, Apart<Infallible>> {
        self.holds(records.iter().map(RecordOf::vgp))?;
        Ok(self.held.kept_within(records, most))
    }

    async fn vertices(
        &self,
        _label: Option<NodeLabel>,
    ) -> Result<Vec<GlobalVertexId>, Apart<Infallible>> {
        Err(Apart::Everywhere)
    }

    async fn listing(&self, _stretches: &[Stretch]) -> Result<Listing, Apart<Infallible>> {
        Err(Apart::Everywhere)
    }

    async fn scored(&self, _scorings: &[Scoring]) -> Result<Vec<Scored>, Apart<Infallible>> {
        Err(Apart::Everywhere)
    }

    async fn paged(&self, pages: &[Page]) -> Result<Vec<Paged>, Apart<Infallible>> {
        self.holds(pages.iter().map(|page| page.partition))?;
        let Ok(found) = self.held.paged(pages).await;
        Ok(found)
    }
}

impl Parted for Held {
    /// Has each half take its rows, a few steps at a time, all of it over
    /// the wire.
    async fn carry(&self, fragment: Fragment) -> Result<Carried, Infallible> {
        let sooner = self.trips().div_ceil(PATIENCE).pow(2).max(1);
        let together = MOST_TOGETHER.saturating_mul(NonZeroUsize::new(sooner).unwrap());
        let Ok(parts) = fragment.divided(together, |vgp| Ok::<_, Infallible>(shard(vgp)));
        let mut carried = Vec::new();
        for (shard, part) in parts {
            let wanted: BTreeSet<_> = part.partitions().map(self::shard).collect();
            assert_eq!(wanted, BTreeSet::from([shard]), "only what it has");
            let rows = part.partitions().count();
            let _before = self.sent.fetch_add(rows, Ordering::Relaxed);
            let sent = part.encode().unwrap();
            let trips = self.trips.fetch_add(1, Ordering::Relaxed);
            assert!(trips < MOST_TRIPS, "rows are sent for good");
            let half = Half { held: self, shard };
            let mut going = Going::begin(Fragment::decode(&sent).unwrap()).unwrap();
            for _ in 0..self.turns {
                let Ok(_stage) = going.go(&half, MOST_STEPS * sooner).await;
            }
            let came = going.finish();
            carried.push(Carried::decode(&came.encode().unwrap()).unwrap());
        }
        Ok(carried.into_iter().collect())
    }
}

impl Graph for Held {
    type Error = Infallible;

    async fn read<A: Ask + Send + Sync>(
        &self,
        asks: &[A],
    ) -> Result<Vec<Result<A::Found, Refusal>>, Infallible> {
        let _before = self.fetched.fetch_add(asks.len(), Ordering::Relaxed);
        let leads = |ask: &A| matches!(ask.read(), GraphRead::Incident(..));
        if asks.iter().any(leads) {
            let _spreads = self.spreads.fetch_add(1, Ordering::Relaxed);
        }
        Ok(self.found(asks))
    }

    async fn records(&self, records: &[RecordOf]) -> Result<Vec<Option<Vec<u8>>>, Infallible> {
        let _before = self.fetched.fetch_add(records.len(), Ordering::Relaxed);
        Ok(self.kept(records))
    }

    async fn records_within(
        &self,
        records: &[RecordOf],
        most: usize,
    ) -> Result<Option<Vec<Option<Vec<u8>>>>, Infallible> {
        let kept = self.kept_within(records, most);
        let read = kept.as_ref().map_or(0, Vec::len);
        let _before = self.fetched.fetch_add(read, Ordering::Relaxed);
        Ok(kept)
    }

    async fn vertices(&self, label: Option<NodeLabel>) -> Result<Vec<GlobalVertexId>, Infallible> {
        let _before = self.scans.fetch_add(1, Ordering::Relaxed);
        Ok(self.carrying(label))
    }

    async fn count(&self, label: Option<NodeLabel>) -> Result<u64, Infallible> {
        Ok(u64::try_from(self.carrying(label).len()).unwrap())
    }

    async fn listing(&self, stretches: &[Stretch]) -> Result<Listing, Infallible> {
        let whole = stretches.iter().cloned();
        let whole = whole.map(|stretch| Beginning {
            stretch,
            most: u32::MAX,
        });
        self.beginnings(&whole.collect::<Vec<_>>()).await
    }

    async fn beginnings(&self, beginnings: &[Beginning]) -> Result<Listing, Infallible> {
        let _before = self.looks.fetch_add(beginnings.len(), Ordering::Relaxed);
        let entries = beginnings.iter().map(|one| {
            let Stretch { start, end, .. } = one.stretch.clone();
            let held = self.entries.range(start..end);
            let held = held.take(usize::try_from(one.most).unwrap());
            held.map(|(key, value)| (key.clone(), value.clone()))
                .collect::<Vec<_>>()
        });
        let entries: Vec<_> = entries.collect();
        self.count_found(&entries);
        Ok(Listing {
            mark: self.mark,
            entries,
        })
    }

    async fn scored(&self, scorings: &[Scoring]) -> Result<Vec<Scored>, Infallible> {
        Ok(scored::scored(self, scorings))
    }

    async fn paged(&self, pages: &[Page]) -> Result<Vec<Paged>, Infallible> {
        // One that wants no entry asks for the mark alone.
        let looks = pages.iter().filter(|page| page.most > 0).count();
        let _before = self.looks.fetch_add(looks, Ordering::Relaxed);
        let found = pages.iter().map(|page| {
            let Stretch { start, end, .. } = page.stretch.clone();
            let held = self.entries.range(start..end);
            let held = held.map(|(key, value)| (key.clone(), value.clone()));
            let most = usize::try_from(page.most).unwrap();
            let entries = match page.order {
                Order::Ascending => held.take(most).collect(),
                Order::Descending => held.rev().take(most).collect(),
            };
            self.count_found(std::slice::from_ref(&entries));
            Paged {
                mark: self.mark,
                entries,
            }
        });
        Ok(found.collect())
    }

    /// The first `count`, as it keeps none; those that are idle give none.
    async fn numbers(
        &self,
        sequence: Sequence,
        count: usize,
    ) -> Result<Counted<Vec<i64>>, Infallible> {
        let given = if self.turns == 0 { 0 } else { count };
        let next = sequence.after(0, count);
        let next = next.map(|next| Counted::Done(sequence.given(next, given)));
        Ok(next.unwrap_or(Counted::Spent))
    }

    fn uuids(&self, uuids: Uuids, count: usize) -> Result<Vec<Uuid>, Infallible> {
        let draw = self.draws.fetch_add(1, Ordering::Relaxed);
        let seed = *blake3::hash(&draw.to_le_bytes()).as_bytes();
        Ok(uuids.drawn(&seed, Duration::ZERO, count))
    }
}
