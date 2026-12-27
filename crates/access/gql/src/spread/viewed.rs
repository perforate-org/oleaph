//! What someone sees of a graph, and the graph as it is to them.
//!
//! Whoever may not see all of a graph is answered as if the rest were not
//! there: what is hidden has no count, no place on a path and no property.
//! That is kept where the graph is read ([`Viewed`]), under every query and
//! whatever its plan, so no step has to know of it.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, PoisonError};

use futures_util::future::{try_join, try_join_all};
use lara_graph::NodeLabel;
use leaph_gql::value::uuid::Uuid;
use oleaph_data::{PropertyId, Record, Value as _};
use oleaph_graph::{
    AnyProperty, AnyRead, Ask, Ends, Failure, Finding, Found, GlobalVertexId, GraphRead,
    NodeLabels, Refusal, Vgp, is_named,
};

use crate::catalog::Catalog;
use crate::catalog::index::entry::Stretch;
use crate::catalog::layout::Layouts;
use crate::catalog::mark::Mark;
use crate::catalog::permit::Allowed;
use crate::catalog::table::preset::Uuids;
use crate::catalog::table::sequence::{Resume, Sequence};
use crate::catalog::visible::Visible;
use crate::run::graph::{Counted, Distance, Graph, Listing, Page, Paged, RecordOf};
use crate::spread::apart::Apart;

/// What someone sees of a graph.
///
/// A [`Query`](crate::Query) for them goes by [`View::catalog`], which lacks
/// the names of what they do not see, and runs over a [`Viewed`] graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    visible: Visible,
    catalog: Catalog,
}

impl View {
    /// What `allowed` lets see of a graph whose names are those in `catalog`.
    /// A name that it lacks is of nothing yet.
    #[must_use]
    pub fn new(allowed: &Allowed, catalog: &Catalog) -> Self {
        let visible = catalog.visible(allowed);
        let catalog = catalog.seen(&visible);
        Self { visible, catalog }
    }

    /// The names of what is seen.
    #[must_use]
    pub const fn catalog(&self) -> &Catalog {
        &self.catalog
    }
}

/// What is to be read of a graph for `read`, where that is `visible`: `None`
/// when that finds nothing, whatever there is.
fn wanted(visible: &Visible, read: GraphRead) -> Option<GraphRead> {
    let (label, wanted) = match read {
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
    let is_seen = label.is_none_or(|label| visible.has_edges(label));
    is_seen.then_some(wanted)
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
    /// The names of what is seen.
    Seen(&'v Catalog),
    /// What a query goes by, in a part of the graph.
    Part(&'v Known),
}

impl Names<'_> {
    /// A mark of indexes that nobody knows who goes by these names.
    fn unknown(self) -> Mark {
        match self {
            Self::Seen(catalog) => catalog.mark(),
            Self::Part(known) => known.mark,
        }
        .next()
    }

    /// The property that the values in `column` are of.
    fn property(self, column: AnyProperty) -> Option<PropertyId> {
        match self {
            Self::Seen(catalog) => catalog.layouts().property(column),
            Self::Part(known) => known.layouts.property(column),
        }
    }

    /// Whether all of `stretches` are of indexes that are seen.
    fn have(self, stretches: &[Stretch]) -> bool {
        match self {
            Self::Seen(catalog) => stretches.iter().all(|at| catalog.has_stretch(at)),
            Self::Part(_) => false,
        }
    }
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
/// A part of a graph does not say whether the vertices at the other ends of
/// its edges are hidden, where they lie elsewhere. They are taken for seen
/// there, and it is told which those were.
#[derive(Debug)]
pub struct Viewed<'v, G: Graph> {
    visible: &'v Visible,
    names: Names<'v>,
    graph: &'v G,
    /// Whether the graph read nothing because that lies elsewhere.
    is_elsewhere: fn(&G::Error) -> bool,
    met: Mutex<Met>,
}

/// What was read of the graph as it is, to know what is hidden. All of it is
/// of one moment, so it stays so.
#[derive(Debug, Default)]
struct Met {
    /// The labels of vertices, or why there are none.
    nodes: BTreeMap<GlobalVertexId, Result<Vec<NodeLabel>, Refusal>>,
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
            Some(Ok(labels)) => Ok(visible.has_node(labels)),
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
            (GraphRead::Edges(_), Found::Edges(edges)) => {
                Found::Edges(self.seen(visible, edges, |(vertex, _)| *vertex)?)
            }
            (GraphRead::Between(ends), Found::Between(values)) => {
                if !self.sees(visible, ends.to())? {
                    return Ok(Found::nothing(read));
                }
                Found::Between(values)
            }
            (GraphRead::Labels(_), Found::Labels(mut labels)) => {
                labels.retain(|label| visible.has_nodes(*label));
                Found::Labels(labels)
            }
            (GraphRead::Incident(_, most), Found::Incident(mut edges)) => {
                edges.retain(|ends| visible.has_edges(ends.label()));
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

impl<'v, G: Graph> Viewed<'v, G> {
    /// `graph`, to whoever sees what is `visible` of it.
    #[must_use]
    pub const fn new(view: &'v View, graph: &'v G) -> Self {
        /// No part of it does.
        const fn never<E>(_: &E) -> bool {
            false
        }
        Self::judging((&view.visible, Names::Seen(&view.catalog)), graph, never)
    }

    const fn judging(
        (visible, names): (&'v Visible, Names<'v>),
        graph: &'v G,
        is_elsewhere: fn(&G::Error) -> bool,
    ) -> Self {
        let met = Mutex::new(Met {
            nodes: BTreeMap::new(),
            elsewhere: BTreeSet::new(),
            doubted: BTreeSet::new(),
        });
        Self {
            visible,
            names,
            graph,
            is_elsewhere,
            met,
        }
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
    pub(super) const fn visible(&self) -> &'v Visible {
        self.visible
    }

    /// What `of` says of what is met.
    fn met<T>(&self, of: impl FnOnce(&mut Met) -> T) -> T {
        of(&mut self.met.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Reads the labels of those of `vertices` that were not looked at, and
    /// knows which partitions of them lie elsewhere.
    async fn look(&self, vertices: BTreeSet<GlobalVertexId>) -> Result<(), G::Error> {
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
        match self.read_labels(&new).await {
            Err(error) if (self.is_elsewhere)(&error) => {}
            read => return read,
        }
        let mut parts: BTreeMap<Vgp, Vec<_>> = BTreeMap::new();
        for vertex in new {
            parts.entry(vertex.vgp()).or_default().push(vertex);
        }
        for (vgp, there) in parts {
            match self.read_labels(&there).await {
                Err(error) if (self.is_elsewhere)(&error) => {
                    let _is_new = self.met(|met| met.elsewhere.insert(vgp));
                }
                read => read?,
            }
        }
        Ok(())
    }

    /// Reads the labels of `vertices`, all at once.
    async fn read_labels(&self, vertices: &[GlobalVertexId]) -> Result<(), G::Error> {
        let asks: Vec<_> = vertices.iter().copied().map(NodeLabels::new).collect();
        let found = self.graph.read(&asks).await?;
        self.met(|met| met.nodes.extend(vertices.iter().copied().zip(found)));
        Ok(())
    }

    /// As [`Self::look`], of vertices that need no look when all are seen.
    async fn judge(&self, vertices: BTreeSet<GlobalVertexId>) -> Result<(), G::Error> {
        if self.visible.has_all_nodes() {
            return Ok(());
        }
        self.look(vertices).await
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
        self.judge(others.collect()).await?;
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
        let labels = met
            .nodes
            .get(&vertex)
            .and_then(|labels| labels.as_ref().ok());
        labels.is_some_and(|labels| self.visible.node_shows(labels, property))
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
        Self::judging((visible, Names::Part(known)), graph, is_elsewhere)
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
        let of_nodes = records.iter().filter(|of| of.edge_label().is_none());
        let of_nodes = of_nodes.map(RecordOf::beside).collect();
        let (kept, ()) = try_join(self.graph.records(records), self.look(of_nodes)).await?;
        let shown = |met: &mut Met| {
            let each = records.iter().zip(kept);
            let each = each.map(|(of, record)| self.record(met, *of, record?));
            each.collect()
        };
        Ok(self.met(shown))
    }

    async fn vertices(&self, label: Option<NodeLabel>) -> Result<Vec<GlobalVertexId>, G::Error> {
        if let Some(label) = label {
            return if self.visible.has_nodes(label) {
                self.graph.vertices(Some(label)).await
            } else {
                Ok(Vec::new())
            };
        }
        if self.visible.has_all_nodes() {
            return self.graph.vertices(None).await;
        }
        let labels = self.visible.node_labels();
        let listed = labels.map(|seen| self.graph.vertices(Some(seen)));
        let listed: BTreeSet<_> = try_join_all(listed).await?.into_iter().flatten().collect();
        Ok(listed.into_iter().collect())
    }

    async fn listing(&self, stretches: &[Stretch]) -> Result<Listing, G::Error> {
        if self.names.have(stretches) {
            return self.graph.listing(stretches).await;
        }
        Ok(Listing {
            mark: self.names.unknown(),
            entries: vec![Vec::new(); stretches.len()],
        })
    }

    async fn numbers(
        &self,
        sequence: Sequence,
        count: usize,
    ) -> Result<Counted<Vec<i64>>, G::Error> {
        self.graph.numbers(sequence, count).await
    }

    async fn resume(
        &self,
        sequence: Sequence,
        number: i64,
        resume: Resume,
    ) -> Result<Counted<()>, G::Error> {
        self.graph.resume(sequence, number, resume).await
    }

    fn uuids(&self, uuids: Uuids, count: usize) -> Result<Vec<Uuid>, G::Error> {
        self.graph.uuids(uuids, count)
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
