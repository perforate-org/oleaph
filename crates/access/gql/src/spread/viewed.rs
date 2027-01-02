//! What someone sees of a graph, and the graph as it is to them.
//!
//! Whoever may not see all of a graph is answered as if the rest were not
//! there: what is hidden has no count, no place on a path and no property.
//! That is kept where the graph is read ([`Viewed`]), under every query and
//! whatever its plan, so no step has to know of it.

mod glimpse;
mod rules;

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, OnceLock, PoisonError};

use futures_util::future::{join, try_join, try_join_all};
use lara_graph::{Direction, EdgeLabel, NodeLabel};
use leaph_gql::value::uuid::Uuid;
use oleaph_data::{PropertyId, Record, Value as _};
use oleaph_graph::{
    AnyProperty, AnyRead, Ask, Bounds, EdgeValue, EdgesDirected, Ends, Failure, Finding, Found,
    GlobalVertexId, GraphRead, Neighbors, NodeLabels, Refusal, Vgp, is_named,
};

pub(crate) use self::rules::{Held, Judge};
use crate::catalog::Catalog;
use crate::catalog::index::entry::Stretch;
use crate::catalog::index::fence::{Fences, Made};
use crate::catalog::index::scoring::{Population, Scored, Scoring};
use crate::catalog::index::{Carriers, Index, IndexId, Indexes};
use crate::catalog::layout::Layouts;
use crate::catalog::mark::Mark;
use crate::catalog::numbers::Form;
use crate::catalog::permit::Allowed;
use crate::catalog::permit::rule::RuleId;
use crate::catalog::permit::visible::{Node, Visible};
use crate::catalog::permit::writable::{Act, Writable};
use crate::catalog::table::preset::Uuids;
use crate::catalog::table::sequence::{Resume, Sequence};
use crate::row::element::{Edge, Owner};
use crate::run::Broken;
use crate::run::facts::Facts;
use crate::run::facts::changed::is_new;
use crate::run::facts::edges::number;
use crate::run::fault::Fault;
use crate::run::graph::{
    Beginning, Counted, Distance, Graph, Heeded, Listing, Notice, Page, Paged, RecordOf, counted,
};
use crate::spread::apart::Apart;

/// The texts of the vertices with a label, those under a property of theirs.
type Texts = (NodeLabel, PropertyId);

/// What someone sees of a graph.
///
/// A [`Query`](crate::Query) for them goes by [`View::catalog`], which lacks
/// the names of what they do not see, and runs over a [`Viewed`] graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    visible: Visible,
    catalog: Catalog,
    /// All that the graph has, to look by them for what is seen; `None` where
    /// labels alone say what that is.
    indexes: Option<Indexes>,
    /// Of what the indexes are made that only they have.
    fences: Fences,
    /// The sequences whose numbers are for whoever sees it to give.
    sequences: BTreeSet<Sequence>,
}

impl View {
    /// What `allowed` lets see of a graph whose names are those in `catalog`.
    /// A name that it lacks is of nothing yet.
    #[must_use]
    pub fn new(allowed: &Allowed, catalog: &Catalog) -> Self {
        Self::of(allowed, catalog, None)
    }

    /// As [`Self::new`], for someone who may change what is `writable` and
    /// knows the names of that as well.
    pub(crate) fn of(allowed: &Allowed, catalog: &Catalog, writable: Option<&Writable>) -> Self {
        let visible = catalog.visible(allowed);
        let has_rules = visible.each_rule().next().is_some();
        let seen = catalog.seen(&visible, writable);
        let (seen, fences) = seen.fenced(catalog, &visible);
        Self {
            catalog: seen,
            fences,
            indexes: has_rules.then(|| catalog.indexes().clone()),
            sequences: writable.map_or_else(BTreeSet::new, |by| catalog.countable(by)),
            visible,
        }
    }

    /// The names of what is seen.
    #[must_use]
    pub const fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    /// What that is.
    pub(crate) const fn visible(&self) -> &Visible {
        &self.visible
    }
}

/// What is to be read of a graph for `read`, where that is `visible`: `None`
/// when that finds nothing, whatever there is.
fn wanted(visible: &Visible, read: GraphRead) -> Option<GraphRead> {
    let (label, wanted) = match read {
        // Which edges are seen is for what they carry to say.
        GraphRead::Neighbors(of) | GraphRead::Degree(of) if ruled(visible, of.label()) => {
            (Some(of.label()), GraphRead::Edges(of))
        }
        // Which of them are seen is for the vertices to say.
        GraphRead::Degree(of) if !visible.has_all_nodes() => {
            (Some(of.label()), GraphRead::Neighbors(of))
        }
        GraphRead::Neighbors(of) | GraphRead::Edges(of) | GraphRead::Degree(of) => {
            (Some(of.label()), read)
        }
        GraphRead::Between(ends) => (Some(ends.label()), read),
        GraphRead::Property(..) | GraphRead::Properties(_) | GraphRead::Labels(_) => (None, read),
        GraphRead::Incident(vertex, _) => (None, GraphRead::Incident(vertex, u32::MAX)),
        // Whatever else there is to read, nobody said who may.
        GraphRead::Room(_) | _ => return None,
    };
    let is_seen = |edges| {
        // Nothing is so of an edge without properties.
        let is_bare = Form::of(edges) == Some(Form::Bare);
        visible.has_edges(edges) && !(is_bare && ruled(visible, edges))
    };
    label.is_none_or(is_seen).then_some(wanted)
}

/// Whether some of the edges that the graph keeps by `label` may be hidden from
/// whoever sees what is `visible`, though others are not.
fn ruled(visible: &Visible, label: EdgeLabel) -> bool {
    visible.edge_rules(label).is_some()
}

/// The edge of which it was found, along `of`, that it leads to `other` and
/// carries `value`; `None` when that tells of no properties.
fn found_edge(of: &Neighbors, other: GlobalVertexId, value: Option<&EdgeValue>) -> Option<Edge> {
    let ends = match of.direction() {
        Direction::Outgoing => Ends::new(of.vertex(), of.label(), other),
        Direction::Incoming => Ends::new(other, of.label(), of.vertex()),
        // The graph has none.
        Direction::Undirected => return None,
    };
    carrying(ends, value)
}

/// Those of `all`, which were found along `of`, likewise.
fn found_edges<'a>(
    of: &'a Neighbors,
    all: &'a [(GlobalVertexId, Option<EdgeValue>)],
) -> impl Iterator<Item = Edge> + Clone + 'a {
    let all = all.iter();
    all.filter_map(|(to, value)| found_edge(of, *to, value.as_ref()))
}

/// The edge `ends` that carries `value`, likewise.
fn carrying(ends: Ends, value: Option<&EdgeValue>) -> Option<Edge> {
    Some(Edge::new(ends, number(ends.label(), value?)?))
}

/// What a query goes by in a part of a graph.
#[derive(Debug)]
pub(super) struct Known {
    /// The mark of the indexes. A part has none of them whole, so whoever asks
    /// there does without.
    mark: Mark,
    /// Which properties lie with their vertices and edges.
    layouts: Layouts,
}

impl Known {
    pub(super) const fn new(mark: Mark, layouts: Layouts) -> Self {
        Self { mark, layouts }
    }
}

/// What is known of a graph that is seen in part.
#[derive(Debug, Clone, Copy)]
enum Names<'v> {
    /// The names of what is seen, of all of the graph.
    Seen(&'v View),
    /// What a query goes by, in a part of the graph.
    Part(&'v Known),
}

impl<'v> Names<'v> {
    /// A mark of indexes that nobody knows who goes by these names.
    fn unknown(self) -> Mark {
        match self {
            Self::Seen(view) => view.catalog.mark(),
            Self::Part(known) => known.mark,
        }
        .next()
    }

    /// The property that the values in `column` are of.
    fn property(self, column: AnyProperty) -> Option<PropertyId> {
        match self {
            Self::Seen(view) => view.catalog.layouts().property(column),
            Self::Part(known) => known.layouts.property(column),
        }
    }

    /// The index that each of `stretches` is of, if all are of some that is
    /// seen, and of what it is made where the graph has none such.
    fn indexes(self, stretches: &[Stretch]) -> Option<Vec<(&'v Index, Option<Made<'v>>)>> {
        let Self::Seen(view) = self else {
            return None;
        };
        let indexes = stretches.iter().map(|at| {
            let of = view.catalog.index_at(at)?;
            Some((of.1, Made::of(&view.fences, of)))
        });
        indexes.collect()
    }

    /// Whether the numbers of `sequence` are to be given.
    fn count(self, sequence: Sequence) -> bool {
        match self {
            Self::Seen(view) => view.sequences.contains(&sequence),
            Self::Part(_) => false,
        }
    }

    /// The label of the vertices whose texts index `id` has the words of, and the
    /// property that they are under, if that is seen, and what else the
    /// index keeps.
    fn text_of(self, id: IndexId) -> Option<(Texts, &'v [PropertyId])> {
        let Self::Seen(view) = self else {
            return None;
        };
        let index = view.catalog.index_of(id)?;
        let Carriers::Nodes(label) = index.carriers() else {
            return None;
        };
        let whole = view.indexes.as_ref().and_then(|whole| whole.get(id));
        let by = whole.map_or_else(|| index.by(), Index::by);
        Some(((label, index.text()?), by.beside()))
    }

    /// All the indexes of the graph, where they are to find what is seen by.
    const fn whole(self) -> Option<&'v Indexes> {
        match self {
            Self::Seen(view) => view.indexes.as_ref(),
            Self::Part(_) => None,
        }
    }
}

/// How it is said to an index of words of which texts it is to tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Telling {
    /// By what is so of their vertices, where the index has that.
    Shortest,
    /// By each of these.
    Each,
}

/// How a graph says that it is not all there is.
#[derive(Debug)]
struct Lacking<E> {
    /// Whether it read nothing because that lies elsewhere.
    is_elsewhere: fn(&E) -> bool,
    /// Why whoever reads all of it is to read something; `None` for one that
    /// lacks nothing.
    everywhere: Option<fn() -> E>,
}

/// What `graph` is to someone who sees `view` of it: what they do not see is
/// not there.
///
/// It finds what a graph would that has nothing else. How long it takes
/// may still tell something: a vertex is looked at before it is known to
/// be hidden. A label that is hidden is not looked for at all. And edges
/// alike that have a column stored inline are found in the order of what is
/// in it, also where that is hidden.
///
/// Where a permit has a condition, whether something is hidden is for its rule
/// to say (`Rules`), which is looked at
/// in the graph as it is. When that cannot be, what it is of is hidden, and
/// [`Self::sure`] says so.
///
/// A part of a graph does not say whether the vertices at the other ends of
/// its edges are hidden, where they lie elsewhere. They are taken for seen
/// there, and it is told which those were.
#[derive(Debug)]
pub struct Viewed<'v, G: Graph> {
    visible: &'v Visible,
    names: Names<'v>,
    graph: &'v G,
    /// What was changed of the graph since, all of it, where that is told. Whoever
    /// reads what is seen here is to know what they see of that
    /// ([`Self::glimpse`]).
    since: Option<&'v Facts>,
    lacking: Lacking<G::Error>,
    /// What is visible, where it is known to which vertices the first edges of
    /// the rules may lead.
    approached: OnceLock<Visible>,
    met: Mutex<Met>,
    /// Why it could not be known what is hidden.
    broken: Mutex<Option<Broken<G::Error>>>,
}

/// What was read of the graph as it is, to know what is hidden. All of it is
/// of one moment, so it stays so.
#[derive(Debug, Default)]
struct Met {
    /// The vertices as they are seen, or why there are none.
    nodes: BTreeMap<GlobalVertexId, Result<Node, Refusal>>,
    /// The edges that are seen for what they have.
    edges: BTreeSet<Edge>,
    /// The partitions that lie elsewhere.
    elsewhere: BTreeSet<Vgp>,
    /// The vertices there that were taken for seen since that was last asked.
    doubted: BTreeSet<GlobalVertexId>,
}

impl Met {
    /// Whether `vertex` is there, and seen where that is `visible`; or is
    /// taken for that.
    ///
    /// # Errors
    ///
    /// Why that is not known.
    fn sees(&mut self, visible: &Visible, vertex: GlobalVertexId) -> Result<bool, Refusal> {
        if visible.has_all_nodes() {
            return Ok(true);
        }
        if self.elsewhere.contains(&vertex.vgp()) {
            let _is_new = self.doubted.insert(vertex);
            return Ok(true);
        }
        match self.nodes.get(&vertex) {
            Some(Ok(node)) => Ok(visible.has_node(node)),
            Some(Err(refusal)) if !refusal.is_no_vertex() => Err(*refusal),
            // One that was not looked at is hidden.
            Some(Err(_)) | None => Ok(false),
        }
    }

    /// Those of `items` whose vertex, by `vertex`, is seen.
    fn seen<T>(
        &mut self,
        visible: &Visible,
        items: Vec<T>,
        vertex: impl Fn(&T) -> GlobalVertexId,
    ) -> Result<Vec<T>, Refusal> {
        let mut seen = Vec::with_capacity(items.len());
        for item in items {
            if self.sees(visible, vertex(&item))? {
                seen.push(item);
            }
        }
        Ok(seen)
    }

    /// `vertex` as it is seen, if it was met and is there.
    fn node(&self, vertex: GlobalVertexId) -> Option<&Node> {
        self.nodes.get(&vertex)?.as_ref().ok()
    }

    /// Whether `vertex` is seen for `label`.
    fn has_label(&self, vertex: GlobalVertexId, label: NodeLabel) -> bool {
        let node = self.node(vertex);
        node.is_some_and(|node| node.labels().contains(&label))
    }

    /// Whether `edge` is seen where its ends are.
    fn has_edge(&self, edge: Option<Edge>) -> bool {
        edge.is_some_and(|edge| self.edges.contains(&edge))
    }

    /// How many of the edges `ends` are seen for what they have.
    fn alike(&self, ends: Ends) -> usize {
        let all = Edge::new(ends, 0)..=Edge::new(ends, u64::MAX);
        self.edges.range(all).count()
    }

    /// Those of `edges`, found along `of`, that are seen.
    fn seen_edges(
        &mut self,
        visible: &Visible,
        of: &Neighbors,
        mut edges: Vec<(GlobalVertexId, Option<EdgeValue>)>,
    ) -> Result<Vec<(GlobalVertexId, Option<EdgeValue>)>, Refusal> {
        if ruled(visible, of.label()) {
            edges.retain(|(other, value)| self.has_edge(found_edge(of, *other, value.as_ref())));
        }
        self.seen(visible, edges, |(vertex, _)| *vertex)
    }

    /// What there is of `found` by `read` to whoever sees what is `visible`.
    fn shown(&mut self, visible: &Visible, read: &GraphRead, found: Found) -> Finding {
        Ok(match (read, found) {
            (GraphRead::Neighbors(_), Found::Neighbors(vertices)) => {
                Found::Neighbors(self.seen(visible, vertices, |vertex| *vertex)?)
            }
            (GraphRead::Degree(_), Found::Neighbors(vertices)) => {
                let seen = self.seen(visible, vertices, |vertex| *vertex)?;
                Found::Degree(u32::try_from(seen.len()).unwrap_or(u32::MAX))
            }
            (GraphRead::Edges(of), Found::Edges(edges)) => {
                Found::Edges(self.seen_edges(visible, of, edges)?)
            }
            (GraphRead::Neighbors(of), Found::Edges(edges)) => {
                let seen = self.seen_edges(visible, of, edges)?.into_iter();
                Found::Neighbors(seen.map(|(vertex, _)| vertex).collect())
            }
            (GraphRead::Degree(of), Found::Edges(edges)) => {
                let seen = self.seen_edges(visible, of, edges)?;
                Found::Degree(u32::try_from(seen.len()).unwrap_or(u32::MAX))
            }
            (GraphRead::Between(ends), Found::Between(mut values)) => {
                if !self.sees(visible, ends.to())? {
                    return Ok(Found::nothing(read));
                }
                if ruled(visible, ends.label()) {
                    values.retain(|value| self.has_edge(carrying(*ends, value.as_ref())));
                }
                Found::Between(values)
            }
            (GraphRead::Labels(vertex), Found::Labels(mut labels)) => {
                if !visible.has_all_nodes() {
                    labels.retain(|label| self.has_label(*vertex, *label));
                }
                Found::Labels(labels)
            }
            (GraphRead::Incident(_, most), Found::Incident(mut edges)) => {
                let mut alike = BTreeMap::new();
                let mut is_left = |ends: Ends| {
                    let left = alike.entry(ends).or_insert_with(|| self.alike(ends));
                    let after = left.checked_sub(1);
                    *left = after.unwrap_or_default();
                    after.is_some()
                };
                edges.retain(|ends| {
                    let label = ends.label();
                    visible.has_edges(label) && (!ruled(visible, label) || is_left(*ends))
                });
                let mut edges = self.seen(visible, edges, |ends| ends.from())?;
                edges = self.seen(visible, edges, |ends| ends.to())?;
                edges.truncate(usize::try_from(*most).unwrap_or(usize::MAX));
                Found::Incident(edges)
            }
            (GraphRead::Degree(_), found @ Found::Degree(_))
            | (GraphRead::Property(..), found @ Found::Property(_)) => found,
            // Whatever else there is to find, nobody said who may see it.
            (read, _) => Found::nothing(read),
        })
    }
}

/// The vertices that `records` are of.
fn of_nodes(records: &[RecordOf]) -> BTreeSet<GlobalVertexId> {
    let of_nodes = records.iter().filter(|of| of.edge_label().is_none());
    of_nodes.map(RecordOf::beside).collect()
}

/// The vertices whose labels say whether what `read` found is seen.
fn others(found: &Found) -> Vec<GlobalVertexId> {
    if let Found::Neighbors(vertices) = found {
        vertices.clone()
    } else if let Found::Edges(edges) = found {
        edges.iter().map(|(vertex, _)| *vertex).collect()
    } else if let Found::Incident(edges) = found {
        let ends = |edge: &Ends| [edge.from(), edge.to()];
        edges.iter().flat_map(ends).collect()
    } else {
        Vec::new()
    }
}

/// Where to read what those of `edges`, all of `vertex`, carry of which that
/// says whether they are seen.
fn carried_by(
    visible: &Visible,
    vertex: GlobalVertexId,
    edges: &[Ends],
) -> impl Iterator<Item = Neighbors> {
    let mut ways = [BTreeSet::new(), BTreeSet::new()];
    let [out, back] = &mut ways;
    for ends in edges.iter().filter(|ends| ruled(visible, ends.label())) {
        if ends.from() == vertex {
            let _new = out.insert(ends.label());
        }
        if ends.to() == vertex {
            let _new = back.insert(ends.label());
        }
    }
    let ways = [Direction::Outgoing, Direction::Incoming]
        .into_iter()
        .zip(ways);
    ways.flat_map(move |(direction, labels)| {
        let labels = labels.into_iter();
        labels.map(move |label| Neighbors::new(vertex, label, direction))
    })
}

/// How many rules are looked at before it is known whether they apply, at most.
const FEW_RULES: usize = 4;

/// The rules to look at for vertices whose labels are still to be read, of a
/// graph at such a `distance`: they are most likely of use, and few enough not
/// to wait for the labels.
fn likely(visible: &Visible, distance: Distance) -> BTreeSet<RuleId> {
    let labels: Vec<_> = visible.node_labels().collect();
    let mut own = visible.rules_of(&labels);
    let rule = |id: &RuleId| visible.rule(*id);
    own.retain(|id| rule(id).is_some_and(|rule| rule.lead().is_none()));
    match distance {
        Distance::Far if own.len() <= FEW_RULES => own,
        Distance::Far | Distance::Near => BTreeSet::new(),
    }
}

impl<'v, G: Graph> Viewed<'v, G> {
    /// `graph`, to whoever sees what is `visible` of it.
    #[must_use]
    pub const fn new(view: &'v View, graph: &'v G) -> Self {
        /// No part of it does.
        const fn never<E>(_: &E) -> bool {
            false
        }
        let lacking = Lacking {
            is_elsewhere: never,
            everywhere: None,
        };
        Self::judging((&view.visible, Names::Seen(view)), graph, lacking)
    }

    /// As [`Self::new`], where `since` was changed of the graph.
    pub(crate) fn changed(view: &'v View, graph: &'v G, since: &'v Facts) -> Self {
        Self {
            since: Some(since),
            ..Self::new(view, graph)
        }
    }

    const fn judging(
        (visible, names): (&'v Visible, Names<'v>),
        graph: &'v G,
        lacking: Lacking<G::Error>,
    ) -> Self {
        let met = Mutex::new(Met {
            nodes: BTreeMap::new(),
            edges: BTreeSet::new(),
            elsewhere: BTreeSet::new(),
            doubted: BTreeSet::new(),
        });
        Self {
            visible,
            names,
            graph,
            since: None,
            lacking,
            approached: OnceLock::new(),
            met,
            broken: Mutex::new(None),
        }
    }

    /// Nothing, unless it could not be known what is hidden: then all of it was,
    /// and an answer that was made meanwhile is none.
    ///
    /// # Errors
    ///
    /// Why it could not.
    pub fn sure(&self) -> Result<(), Broken<G::Error>> {
        let mut broken = self.broken.lock().unwrap_or_else(PoisonError::into_inner);
        broken.take().map_or(Ok(()), Err)
    }

    /// Goes on without what could not be known as `broken` says: whoever reads
    /// all of the graph is to look, or hears of it ([`Self::sure`]).
    ///
    /// # Errors
    ///
    /// When the graph could not be read, or lacks some of it.
    pub(super) fn unsure(&self, broken: Broken<G::Error>) -> Result<(), G::Error> {
        let is_elsewhere = self.lacking.is_elsewhere;
        let is_unread = matches!(&broken, Broken::Unread(error) if !is_elsewhere(error));
        if let Some(everywhere) = self.lacking.everywhere.filter(|_| !is_unread) {
            return Err(everywhere());
        }
        if let Broken::Unread(error) = broken {
            return Err(error);
        }
        let _first = self
            .broken
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert(broken);
        Ok(())
    }

    /// Finds the few vertices to which the first edges of the rules may lead,
    /// where that was not looked for and an index tells: what it is to be known
    /// of a vertex is then with it.
    pub(super) async fn approach(&self) -> Result<(), Broken<G::Error>> {
        let Some(indexes) = self.names.whole() else {
            return Ok(());
        };
        if self.approached.get().is_some() {
            return Ok(());
        }
        let near = self.judge_by_rules().near(indexes).await?;
        // Of two that looked at once, both found the same.
        let _set = self.approached.set(self.visible.approached(near));
        Ok(())
    }

    fn judge_by_rules(&self) -> Judge<'_, G> {
        Judge::new((self.graph, self.since), self.visible())
    }

    /// Of which of those that each rule is `asked` of it holds.
    async fn held(&self, asked: Held) -> Result<Held, Broken<G::Error>> {
        let has_lead = |rule| {
            let rule = self.visible.rule(rule);
            rule.is_some_and(|rule| rule.lead().is_some())
        };
        if asked.keys().copied().any(has_lead) {
            self.approach().await?;
        }
        self.judge_by_rules().held(asked).await
    }

    /// The vertices that lie elsewhere and were taken for seen since this was
    /// last asked.
    pub(super) fn doubted(&self) -> BTreeSet<GlobalVertexId> {
        self.met(|met| std::mem::take(&mut met.doubted))
    }

    /// The graph as it is.
    pub(super) const fn whole(&self) -> &'v G {
        self.graph
    }

    /// What is seen of it.
    pub(super) fn visible(&self) -> &Visible {
        self.approached.get().unwrap_or(self.visible)
    }

    /// What `of` says of what is met.
    fn met<T>(&self, of: impl FnOnce(&mut Met) -> T) -> T {
        of(&mut self.met.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Reads what is seen of those of `vertices` that were not looked at, and
    /// knows which partitions of them lie elsewhere.
    async fn look(&self, vertices: BTreeSet<GlobalVertexId>) -> Result<(), G::Error> {
        let likely = likely(self.visible, G::DISTANCE);
        self.look_by(vertices, &likely).await
    }

    /// As [`Self::look`], of vertices to which `likely` the rules apply that are
    /// these.
    async fn look_by(
        &self,
        vertices: BTreeSet<GlobalVertexId>,
        likely: &BTreeSet<RuleId>,
    ) -> Result<(), G::Error> {
        let is_new = |met: &mut Met| {
            let vertices = vertices.into_iter();
            let new = vertices.filter(|vertex| {
                !met.nodes.contains_key(vertex) && !met.elsewhere.contains(&vertex.vgp())
            });
            new.collect::<Vec<_>>()
        };
        let new = self.met(is_new);
        if new.is_empty() {
            return Ok(());
        }
        let is_elsewhere = self.lacking.is_elsewhere;
        match self.read_nodes(&new, likely).await {
            Err(error) if is_elsewhere(&error) => {}
            read => return read,
        }
        let mut parts: BTreeMap<Vgp, Vec<_>> = BTreeMap::new();
        for vertex in new {
            parts.entry(vertex.vgp()).or_default().push(vertex);
        }
        for (vgp, there) in parts {
            match self.read_nodes(&there, likely).await {
                Err(error) if is_elsewhere(&error) => {
                    let _is_new = self.met(|met| met.elsewhere.insert(vgp));
                }
                read => read?,
            }
        }
        Ok(())
    }

    /// Reads what is seen of `vertices`, all at once: their labels, by which of
    /// the rules that are `likely` to apply hold of them meanwhile, and then by
    /// any others that do.
    async fn read_nodes(
        &self,
        vertices: &[GlobalVertexId],
        likely: &BTreeSet<RuleId>,
    ) -> Result<(), G::Error> {
        let owners: BTreeSet<_> = vertices.iter().copied().map(Owner::Node).collect();
        let early = likely.iter().map(|rule| (*rule, owners.clone())).collect();
        let (found, early) = join(self.labels(vertices), self.held(early)).await;
        // Some may not be there, or not here: then it is asked of the others.
        let mut held = early.unwrap_or_default();
        let found = found?;

        let mut asked = Held::new();
        for (vertex, labels) in vertices.iter().zip(&found) {
            let labels = labels.as_deref().unwrap_or_default();
            let rules = self.visible.rules_of(labels).into_iter();
            for rule in rules.filter(|rule| !held.contains_key(rule)) {
                let _new = asked.entry(rule).or_default().insert(Owner::Node(*vertex));
            }
        }
        match self.held(asked).await {
            Ok(others) => held.extend(others),
            Err(broken) => return self.unsure(broken),
        }
        let nodes = vertices.iter().zip(found).map(|(vertex, labels)| {
            let owner = Owner::Node(*vertex);
            let of_it = held.iter().filter(|(_, those)| those.contains(&owner));
            let of_it = of_it.map(|(rule, _)| *rule).collect();
            let node = labels.map(|labels| self.visible.node(&labels, of_it));
            (*vertex, node)
        });
        self.met(|met| met.nodes.extend(nodes));
        Ok(())
    }

    /// The labels of each of `vertices`, all at once.
    async fn labels(
        &self,
        vertices: &[GlobalVertexId],
    ) -> Result<Vec<Result<Vec<NodeLabel>, Refusal>>, G::Error> {
        let told = |vertex: &GlobalVertexId| {
            let since = self.since?;
            let is_there = since.has(*vertex)?;
            let labels = since.labels(*vertex).filter(|_| is_there);
            Some(labels.map(<[_]>::to_vec).ok_or_else(|| Refusal::Failed {
                vgp: vertex.vgp(),
                failure: Failure::Missing,
            }))
        };
        let told: Vec<_> = vertices.iter().map(told).collect();
        let others = vertices.iter().zip(&told);
        let others = others.filter(|(_, known)| known.is_none());
        let asks: Vec<_> = others.map(|(vertex, _)| NodeLabels::new(*vertex)).collect();
        let mut read = if asks.is_empty() {
            Vec::new()
        } else {
            self.graph.read(&asks).await?
        }
        .into_iter();
        let labels = told.into_iter();
        Ok(labels
            .filter_map(|known| known.or_else(|| read.next()))
            .collect())
    }

    /// Adds to `asked` that each rule of `label` is asked of `edges`, all of
    /// that label, which are not gone through where it has none.
    fn ask_of_edges(
        &self,
        asked: &mut Held,
        label: EdgeLabel,
        edges: &(impl Iterator<Item = Edge> + Clone),
    ) {
        for rule in self.visible.edge_rules(label).into_iter().flatten() {
            let of_it = asked.entry(*rule).or_default();
            of_it.extend(edges.clone().map(Owner::Edge));
        }
    }

    /// Which of the edges that were `found` by `reads` are seen, where that is
    /// for what they have to say.
    async fn judge_edges(
        &self,
        reads: impl Iterator<Item = &GraphRead>,
        found: &[Finding],
    ) -> Result<(), G::Error> {
        let mut asked = Held::new();
        let mut sides = Vec::new();
        for sought in reads.zip(found) {
            match sought {
                (GraphRead::Edges(of), Ok(Found::Edges(all))) => {
                    self.ask_of_edges(&mut asked, of.label(), &found_edges(of, all));
                }
                (GraphRead::Between(ends), Ok(Found::Between(all))) => {
                    let edges = all
                        .iter()
                        .filter_map(|value| carrying(*ends, value.as_ref()));
                    self.ask_of_edges(&mut asked, ends.label(), &edges);
                }
                (GraphRead::Incident(vertex, _), Ok(Found::Incident(all))) => {
                    sides.extend(carried_by(self.visible, *vertex, all));
                }
                _ => {}
            }
        }
        if !sides.is_empty() {
            let asks: Vec<_> = sides.iter().copied().map(EdgesDirected::new).collect();
            let along = self.graph.read(&asks).await?;
            for (of, all) in sides.iter().zip(along) {
                let all = all.unwrap_or_default();
                self.ask_of_edges(&mut asked, of.label(), &found_edges(of, &all));
            }
        }
        match self.held(asked).await {
            Ok(held) => {
                let edge = |owner| match owner {
                    Owner::Edge(edge) => Some(edge),
                    Owner::Node(_) => None,
                };
                let held = held.into_values().flatten().filter_map(edge);
                self.met(|met| met.edges.extend(held));
                Ok(())
            }
            Err(broken) => self.unsure(broken),
        }
    }

    /// The vertices that are seen for `label`.
    async fn carrying(&self, label: NodeLabel) -> Result<Vec<GlobalVertexId>, G::Error> {
        if self.visible.always_has_nodes(label) {
            return self.graph.vertices(Some(label)).await;
        }
        let rules: BTreeSet<_> = self.visible.node_rules(label).collect();
        if rules.is_empty() {
            return Ok(Vec::new());
        }
        let listed = match self.candidates(label, &rules).await {
            // Those that are new are for whoever knows of them to add.
            Ok(Some(listed)) => listed.into_iter().filter(|one| !is_new(*one)).collect(),
            Ok(None) => self.graph.vertices(Some(label)).await?,
            Err(broken) => return self.unsure(broken).map(|()| Vec::new()),
        };
        let likely = self.visible.rules_of(&[label]);
        self.look_by(listed.iter().copied().collect(), &likely)
            .await?;
        let is_seen = |met: &mut Met| {
            let listed = listed.into_iter();
            listed
                .filter(|vertex| met.has_label(*vertex, label))
                .collect()
        };
        Ok(self.met(is_seen))
    }

    /// The vertices whose texts, under `text` of those with `label`, are seen, as
    /// `telling` says them to an index that keeps `beside`.
    async fn counted(
        &self,
        ((label, text), beside): &(Texts, Vec<PropertyId>),
        telling: Telling,
    ) -> Result<Population, G::Error> {
        let (label, text) = (*label, *text);
        let visible = self.visible;
        if visible.always_has_nodes(label) && visible.nodes_show(label, text) {
            return Ok(Population::all());
        }
        let told = visible.texts((label, text), beside);
        if let Some(told) = told.filter(|_| telling == Telling::Shortest) {
            return Ok(Population::whose(told));
        }
        let mut listed = self.carrying(label).await?;
        self.look(listed.iter().copied().collect()).await?;
        let shown = |met: &mut Met| {
            let shows = |node: &Node| visible.node_shows(node, text);
            listed.retain(|vertex| met.node(*vertex).is_some_and(shows));
            Ok(listed)
        };
        Ok(Population::only(self.met(shown)?))
    }

    /// The texts that each look of `scoring` is for, and what all of their indexes
    /// keep beside these; `None` where some of them are not seen.
    fn texts_of(&self, scoring: &Scoring) -> Option<Vec<(Texts, Vec<PropertyId>)>> {
        let looks = scoring.looks.iter();
        let each = looks.map(|look| self.names.text_of(look.index));
        let each: Vec<_> = each.collect::<Option<_>>()?;
        let (_, first) = each.first()?;
        let all_keep = |property: &&PropertyId| {
            let mut each = each.iter();
            each.all(|(_, beside)| beside.contains(property))
        };
        let beside: Vec<_> = first.iter().filter(all_keep).copied().collect();
        let each = each.iter().map(|(of, _)| (*of, beside.clone()));
        Some(each.collect())
    }

    /// Of those that `scoring` counts, the ones whose texts are seen, as `telling` says
    /// them; `counted` are those that were asked for before.
    async fn counting_of(
        &self,
        scoring: &Scoring,
        counted: &mut BTreeMap<(Texts, Vec<PropertyId>), Population>,
        telling: Telling,
    ) -> Result<Population, G::Error> {
        let Some(each) = self.texts_of(scoring) else {
            return Ok(Population::only([]));
        };
        let mut shown = scoring.counted.clone();
        for of in each {
            let those = match counted.entry(of) {
                Entry::Occupied(there) => there.into_mut(),
                Entry::Vacant(new) => {
                    let those = self.counted(new.key(), telling).await?;
                    new.insert(those)
                }
            };
            shown = those.and(&shown);
        }
        Ok(shown)
    }

    /// `scorings`, where there are no texts but those that are seen of those that
    /// there were, as `telling` says them.
    async fn counting(
        &self,
        scorings: &[Scoring],
        telling: Telling,
    ) -> Result<Vec<Scoring>, G::Error> {
        let mut before = BTreeMap::new();
        let mut counting = Vec::with_capacity(scorings.len());
        for scoring in scorings {
            counting.push(Scoring {
                counted: self.counting_of(scoring, &mut before, telling).await?,
                ..scoring.clone()
            });
        }
        Ok(counting)
    }

    /// Whether the texts of every vertex that is told of are seen, where the indexes
    /// said by themselves which are.
    async fn are_seen(
        &self,
        told: impl Iterator<Item = (&Scoring, &Scored)>,
    ) -> Result<bool, G::Error> {
        let by_index = told.filter_map(|(asked, scored)| {
            let (Some(_), Scored::Told(each)) = (asked.counted.criterion(), scored) else {
                return None;
            };
            let those = each.iter().flatten().map(|(vertex, _)| *vertex);
            Some((self.texts_of(asked)?, those.collect::<BTreeSet<_>>()))
        });
        let by_index: Vec<_> = by_index.collect();
        let all = by_index.iter().flat_map(|(_, those)| those);
        self.look(all.copied().collect()).await?;
        let shows = |node: &Node, each: &[(Texts, Vec<PropertyId>)]| {
            let mut each = each.iter();
            each.all(|((label, text), _)| {
                node.labels().contains(label) && self.visible.node_shows(node, *text)
            })
        };
        Ok(self.met(|met| {
            by_index.iter().all(|(each, those)| {
                let mut nodes = those.iter().map(|vertex| met.node(*vertex));
                nodes.all(|node| node.is_some_and(|node| shows(node, each)))
            })
        }))
    }

    /// The vertices with `label` of which one of `rules` may hold, unless only
    /// all with the label are to be had.
    async fn candidates(
        &self,
        label: NodeLabel,
        rules: &BTreeSet<RuleId>,
    ) -> Result<Option<BTreeSet<GlobalVertexId>>, Broken<G::Error>> {
        self.approach().await?;
        let judge = self.judge_by_rules();
        judge.candidates(self.names.whole(), label, rules).await
    }

    /// As [`Self::look`], of vertices that need no look when all are seen.
    async fn judge(&self, vertices: BTreeSet<GlobalVertexId>) -> Result<(), G::Error> {
        if self.visible.has_all_nodes() {
            return Ok(());
        }
        self.look(vertices).await
    }

    /// Leaves in `listing`, of a stretch of each of `indexes`, only what tells
    /// of a vertex that is seen for its label.
    async fn sift(
        &self,
        indexes: &[(&Index, Option<Made<'_>>)],
        listing: &mut Listing,
    ) -> Result<(), G::Error> {
        let sifted = || {
            let all = indexes.iter().zip(&listing.entries);
            all.filter_map(|((index, _), entries)| Some((index, index.secret()?, entries)))
        };
        let vertices = sifted().flat_map(|(index, _, entries)| {
            let entries = entries.iter();
            entries.filter_map(|(key, value)| index.vertex(key, value))
        });
        self.look(vertices.collect()).await?;
        let keep = |met: &Met, index: &Index, entries: &mut Vec<_>| {
            let Some(label) = index.secret() else { return };
            entries.retain(|(key, value): &(Vec<u8>, Vec<u8>)| {
                let vertex = index.vertex(key, value);
                vertex.is_some_and(|vertex| met.has_label(vertex, label))
            });
        };
        self.met(|met| {
            for ((index, _), entries) in indexes.iter().zip(&mut listing.entries) {
                keep(met, index, entries);
            }
        });
        Ok(())
    }

    /// What each of `reads` finds.
    async fn findings(&self, reads: &[GraphRead]) -> Result<Vec<Finding>, G::Error> {
        let wanted: Vec<_> = reads
            .iter()
            .map(|read| wanted(self.visible, *read))
            .collect();
        let asks: Vec<_> = wanted.iter().flatten().copied().map(AnyRead::new).collect();
        let named = reads.iter().flat_map(|read| {
            let other = if let GraphRead::Between(ends) = read {
                Some(ends.to())
            } else {
                None
            };
            read.vertex().into_iter().chain(other)
        });
        let by_label = reads.iter().filter_map(|read| {
            if let GraphRead::Property(vertex, _) | GraphRead::Properties(vertex) = read {
                Some(*vertex)
            } else {
                None
            }
        });
        let named = self.judge(named.collect());
        let (found, ()) = if asks.is_empty() {
            (Vec::new(), named.await?)
        } else {
            try_join(self.graph.read(&asks), named).await?
        };
        self.look(by_label.collect()).await?;
        let others = found.iter().flatten().flat_map(others);
        let others = self.judge(others.collect());
        let edges = self.judge_edges(wanted.iter().flatten(), &found);
        let ((), ()) = try_join(others, edges).await?;
        let mut found = found.into_iter();
        let shown = |met: &mut Met| {
            let each = reads.iter().zip(wanted).map(|(read, wanted)| {
                let found = wanted.map(|_| found.next());
                self.finding(met, read, found.map(Option::transpose))
            });
            each.collect()
        };
        Ok(self.met(shown))
    }

    /// What `read` finds where the graph `found` that, if it was asked.
    fn finding(
        &self,
        met: &mut Met,
        read: &GraphRead,
        found: Option<Result<Option<Found>, Refusal>>,
    ) -> Finding {
        if let Some(vertex) = read.vertex()
            && !met.sees(self.visible, vertex)?
        {
            let vgp = vertex.vgp();
            let failure = Failure::Missing;
            return Err(Refusal::Failed { vgp, failure });
        }
        if let GraphRead::Property(vertex, property) = read
            && !self.reads_column(met, *vertex, *property)
        {
            return Ok(Found::nothing(read));
        }
        match found {
            Some(Ok(Some(Found::Properties(mut cells)))) => {
                if let GraphRead::Properties(vertex) = read {
                    cells.retain(|(column, _)| self.reads_column(met, *vertex, *column));
                }
                Ok(Found::Properties(cells))
            }
            Some(Ok(Some(found))) => met.shown(self.visible, read, found),
            Some(Err(refusal)) => Err(refusal),
            Some(Ok(None)) | None => Ok(Found::nothing(read)),
        }
    }

    /// Whether `property` may be read of `vertex`, whose labels are met.
    fn reads(&self, met: &Met, vertex: GlobalVertexId, property: PropertyId) -> bool {
        let node = met.node(vertex);
        node.is_some_and(|node| self.visible.node_shows(node, property))
    }

    /// Whether what `vertex`, whose labels are met, has in `column` may be
    /// read. One that the catalog lacks says only that this is not the newest,
    /// and one that a program numbered itself has no name to be allowed by.
    fn reads_column(&self, met: &Met, vertex: GlobalVertexId, column: AnyProperty) -> bool {
        let property = self.names.property(column);
        property.map_or_else(
            || is_named(column.id()),
            |property| self.reads(met, vertex, property),
        )
    }

    /// What is to be read of each of `records`, which the graph keeps as `kept`.
    fn shown(&self, records: &[RecordOf], kept: Vec<Option<Vec<u8>>>) -> Vec<Option<Vec<u8>>> {
        self.met(|met| {
            let each = records.iter().zip(kept);
            let each = each.map(|(of, record)| self.record(met, *of, record?));
            each.collect()
        })
    }

    /// What is to be read of `record`, which the graph keeps as `kept`.
    fn record(&self, met: &Met, record: RecordOf, kept: Vec<u8>) -> Option<Vec<u8>> {
        // What is no record is told by whoever reads it, and has nothing in it
        // that may be shown.
        let Ok(kept) = Record::from_bytes(kept) else {
            return Some(Vec::new());
        };
        let is_read = |property: PropertyId| {
            record.edge_label().map_or_else(
                || self.reads(met, record.beside(), property),
                |label| self.visible.edge_shows(label, property),
            )
        };
        let properties = kept.iter().map(|(property, _)| property);
        let hidden = properties.filter(|property| !is_read(*property));
        let shown = hidden.fold(kept.clone(), |shown, property| shown.without(property));
        (!shown.is_empty()).then(|| shown.to_bytes())
    }
}

impl<'v, E, G: Graph<Error = Apart<E>>> Viewed<'v, G> {
    /// `graph`, a part of the whole, to whoever sees what is `visible` of it
    /// and goes by what is `known`.
    pub(super) const fn part(visible: &'v Visible, known: &'v Known, graph: &'v G) -> Self {
        /// Whether `why` says so.
        const fn is_elsewhere<E>(why: &Apart<E>) -> bool {
            matches!(why, Apart::Elsewhere(_))
        }
        let lacking = Lacking {
            is_elsewhere,
            everywhere: Some(|| Apart::Everywhere),
        };
        Self::judging((visible, Names::Part(known)), graph, lacking)
    }
}

impl<G: Graph> Graph for Viewed<'_, G> {
    type Error = G::Error;

    const DISTANCE: Distance = G::DISTANCE;

    fn has(&self, vgp: Vgp) -> bool {
        self.graph.has(vgp)
    }

    async fn read<A: Ask + Send + Sync>(
        &self,
        asks: &[A],
    ) -> Result<Vec<Result<A::Found, Refusal>>, G::Error> {
        let reads: Vec<_> = asks.iter().map(|ask| ask.read()).collect();
        let findings = self.findings(&reads).await?.into_iter().zip(&reads);
        let told = findings.map(|(finding, read)| {
            // What is found of a read is of its kind.
            A::found(finding?).ok_or_else(|| Refusal::Failed {
                vgp: read.vgp(),
                failure: Failure::Declined,
            })
        });
        Ok(told.collect())
    }

    async fn records(&self, records: &[RecordOf]) -> Result<Vec<Option<Vec<u8>>>, G::Error> {
        let kept = self.graph.records(records);
        let (kept, ()) = try_join(kept, self.look(of_nodes(records))).await?;
        Ok(self.shown(records, kept))
    }

    async fn records_within(
        &self,
        records: &[RecordOf],
        most: usize,
    ) -> Result<Option<Vec<Option<Vec<u8>>>>, G::Error> {
        let kept = self.graph.records_within(records, most);
        let (kept, ()) = try_join(kept, self.look(of_nodes(records))).await?;
        Ok(kept.map(|kept| self.shown(records, kept)))
    }

    async fn vertices(&self, label: Option<NodeLabel>) -> Result<Vec<GlobalVertexId>, G::Error> {
        if let Some(label) = label {
            return self.carrying(label).await;
        }
        if self.visible.has_all_nodes() {
            return self.graph.vertices(None).await;
        }
        if self.visible.has_open_nodes() {
            let mut listed = self.graph.vertices(None).await?;
            self.look(listed.iter().copied().collect()).await?;
            let is_seen = |met: &Met, vertex| {
                let node = met.node(vertex);
                node.is_some_and(|node| self.visible.has_node(node))
            };
            self.met(|met| listed.retain(|vertex| is_seen(met, *vertex)));
            return Ok(listed);
        }
        let labels = self.visible.node_labels();
        let listed = labels.map(|seen| self.carrying(seen));
        let listed: BTreeSet<_> = try_join_all(listed).await?.into_iter().flatten().collect();
        Ok(listed.into_iter().collect())
    }

    async fn sifted(
        &self,
        label: NodeLabel,
        bounds: &[Bounds],
    ) -> Result<Vec<GlobalVertexId>, G::Error> {
        // What is hidden is of no use to anybody, whatever it is.
        if self.visible.always_has_nodes(label) {
            return self.graph.sifted(label, bounds).await;
        }
        self.carrying(label).await
    }

    async fn count(&self, label: Option<NodeLabel>) -> Result<u64, G::Error> {
        let is_seen = label.map_or_else(
            || self.visible.has_all_nodes(),
            |label| self.visible.always_has_nodes(label),
        );
        if is_seen {
            return self.graph.count(label).await;
        }
        Ok(counted(&self.vertices(label).await?))
    }

    fn sees_every_end(&self) -> bool {
        self.visible.has_all_nodes()
    }

    async fn listing(&self, stretches: &[Stretch]) -> Result<Listing, G::Error> {
        if let Some(indexes) = self.names.indexes(stretches) {
            let parts = stretches
                .iter()
                .zip(&indexes)
                .flat_map(|(stretch, (_, made))| {
                    let own = made.is_none().then(|| stretch.clone());
                    let made = made.iter().flat_map(|made| made.parts(stretch));
                    own.into_iter().chain(made)
                });
            let told = self.graph.listing(&parts.collect::<Vec<_>>()).await?;
            let mut entries = told.entries.into_iter();
            let whole = indexes.iter().map(|(_, made)| match made {
                None => entries.next().unwrap_or_default(),
                Some(made) => made.joined(entries.by_ref()),
            });
            let mut listing = Listing {
                entries: whole.collect(),
                ..told
            };
            self.sift(&indexes, &mut listing).await?;
            return Ok(listing);
        }
        Ok(Listing {
            mark: self.names.unknown(),
            entries: vec![Vec::new(); stretches.len()],
        })
    }

    async fn beginnings(&self, beginnings: &[Beginning]) -> Result<Listing, G::Error> {
        let stretches = beginnings.iter().map(|one| one.stretch.clone());
        let stretches: Vec<_> = stretches.collect();
        let indexes = self.names.indexes(&stretches);
        let is_open = indexes.is_some_and(|indexes| {
            let is_open = |(index, made): &(&Index, Option<Made<'_>>)| {
                made.is_none() && index.secret().is_none()
            };
            indexes.iter().all(is_open)
        });
        if is_open {
            return self.graph.beginnings(beginnings).await;
        }
        // Fewer are seen than there are, which is not to tell that these are all.
        self.listing(&stretches).await
    }

    async fn scored(&self, scorings: &[Scoring]) -> Result<Vec<Scored>, G::Error> {
        let asked = self.counting(scorings, Telling::Shortest).await?;
        let told = self.graph.scored(&asked).await?;
        if self.are_seen(asked.iter().zip(&told)).await? {
            return Ok(told);
        }
        // An index may have heard of what this graph does not have yet.
        let each = self.counting(scorings, Telling::Each).await?;
        self.graph.scored(&each).await
    }

    async fn numbers(
        &self,
        sequence: Sequence,
        count: usize,
    ) -> Result<Counted<Vec<i64>>, G::Error> {
        if self.names.count(sequence) {
            return self.graph.numbers(sequence, count).await;
        }
        self.unsure(Broken::Fault(Fault::Forbidden(Act::Create)))?;
        Ok(Counted::Gone)
    }

    async fn reached(&self, sequence: Sequence) -> Result<Option<i64>, G::Error> {
        self.graph.reached(sequence).await
    }

    async fn resume(&self, _: Sequence, _: i64, _: Resume) -> Result<Counted<()>, G::Error> {
        // It would change what numbers others get, so no permit is enough.
        self.unsure(Broken::Fault(Fault::Forbidden(Act::Update)))?;
        Ok(Counted::Gone)
    }

    fn uuids(&self, uuids: Uuids, count: usize) -> Result<Vec<Uuid>, G::Error> {
        self.graph.uuids(uuids, count)
    }

    fn notify(&self, notices: Vec<Notice>) -> Heeded {
        self.graph.notify(notices)
    }

    async fn paged(&self, pages: &[Page]) -> Result<Vec<Paged>, G::Error> {
        // An index of edges tells of those whose ends are hidden. Who asks for
        // no entry wants to know whether the catalog is the newest.
        let of_marks = pages.iter().filter(|page| page.most == 0);
        let of_marks: Vec<_> = of_marks.map(|page| Page::nothing(page.partition)).collect();
        let marked = if of_marks.is_empty() {
            Vec::new()
        } else {
            self.graph.paged(&of_marks).await?
        };
        let mut marks = marked.into_iter().map(|page| page.mark);
        let told = pages.iter().map(|page| {
            let mark = if page.most == 0 { marks.next() } else { None };
            Paged {
                mark: mark.unwrap_or_else(|| self.names.unknown()),
                entries: Vec::new(),
            }
        });
        Ok(told.collect())
    }
}

#[cfg(test)]
mod tests;
