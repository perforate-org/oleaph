//! What a query has changed so far, over a graph that stays as it is.

use std::collections::{BTreeMap, BTreeSet};

use lara_graph::{NodeId, NodeLabel};
use oleaph_data::Record;
use oleaph_graph::{Ends, GlobalVertexId, Vgp};

use crate::row::element::Edge;

/// The partition of the vertices a query adds, until they are given a place
/// in the graph: none has this number.
const NEW: Vgp = Vgp::new(u16::MAX);

/// Whether a query added `vertex`, which has no place in the graph yet.
pub(crate) fn is_new(vertex: GlobalVertexId) -> bool {
    vertex.vgp() == NEW
}

/// The `nth` vertex a query adds, if it may add so many.
fn new_vertex(nth: usize) -> Option<GlobalVertexId> {
    let nth = u32::try_from(nth).ok()?;
    Some(GlobalVertexId::new(NEW, NodeId::new(nth)))
}

/// What a query that ran would change of the graph it ran over.
///
/// The vertices it adds have no place in the graph yet: they go by numbers
/// that no vertex has, here and in the ends of edges.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Changes {
    /// The vertices it adds.
    pub added: Vec<Added>,
    /// The vertices it writes other labels or properties for.
    pub rewritten: Vec<Rewritten>,
    /// The vertices that go.
    pub removed: Vec<GlobalVertexId>,
    /// The edges it adds, those alike as often as they come.
    pub linked: Vec<Ends>,
    /// The edges that go, likewise, those of vertices that go among them.
    pub unlinked: Vec<Ends>,
}

impl Changes {
    /// Whether there are none.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.added.is_empty()
            && self.rewritten.is_empty()
            && self.removed.is_empty()
            && self.linked.is_empty()
            && self.unlinked.is_empty()
    }
}

/// A vertex that a query adds.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Added {
    /// What it goes by until it has a place.
    pub vertex: GlobalVertexId,
    /// Its labels, ascending.
    pub labels: Vec<NodeLabel>,
    /// What it keeps beside it.
    pub record: Record,
}

/// A vertex that a query writes something else for.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Rewritten {
    /// The vertex.
    pub vertex: GlobalVertexId,
    /// Its labels, ascending, if they change.
    pub labels: Option<Shift<Vec<NodeLabel>>>,
    /// What it keeps beside it, if that changes.
    pub record: Option<Shift<Record>>,
}

/// What something was and what it is to be.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::exhaustive_structs, reason = "there is no third")]
pub struct Shift<T> {
    /// What it was.
    pub from: T,
    /// What it is to be.
    pub to: T,
}

impl<T: PartialEq> Shift<T> {
    /// The way from `from` to `to`, unless they are the same.
    fn between(from: T, to: T) -> Option<Self> {
        (from != to).then_some(Self { from, to })
    }
}

/// What differs from the graph, but for what the vertices are now.
#[derive(Debug, Default)]
pub(super) struct Changed {
    /// How many vertices were added, those that are gone again included.
    added: usize,
    /// What the labels of a vertex were, if they were written.
    labels: BTreeMap<GlobalVertexId, Vec<NodeLabel>>,
    /// What a vertex kept beside it, if that was written.
    records: BTreeMap<GlobalVertexId, Record>,
    /// The vertices that are gone.
    gone: BTreeSet<GlobalVertexId>,
    /// The new edges that are there, under both of their ends.
    linked: BTreeMap<GlobalVertexId, BTreeSet<Edge>>,
    /// The edges that are gone, new ones included.
    unlinked: BTreeSet<Edge>,
    /// What tells the next new edge from any other.
    next: Unlike,
}

/// Numbers for new edges, from the last down: those that the graph has are
/// told apart from zero up.
#[derive(Debug)]
struct Unlike(u64);

impl Default for Unlike {
    fn default() -> Self {
        Self(u64::MAX)
    }
}

impl Changed {
    /// Another vertex, if there may be one more.
    pub(super) fn add_vertex(&mut self) -> Option<GlobalVertexId> {
        let vertex = new_vertex(self.added)?;
        self.added = self.added.saturating_add(1);
        Some(vertex)
    }

    /// Another edge `ends`.
    pub(super) fn add_edge(&mut self, ends: Ends) -> Edge {
        let edge = Edge::new(ends, self.next.0);
        self.next.0 = self.next.0.saturating_sub(1);
        for end in [edge.from(), edge.to()] {
            let _new = self.linked.entry(end).or_default().insert(edge);
        }
        edge
    }

    /// `vertex` is gone.
    pub(super) fn remove_vertex(&mut self, vertex: GlobalVertexId) {
        let _new = self.gone.insert(vertex);
    }

    /// `edge` is gone.
    pub(super) fn remove_edge(&mut self, edge: Edge) {
        for end in [edge.from(), edge.to()] {
            if let Some(edges) = self.linked.get_mut(&end) {
                let _was = edges.remove(&edge);
            }
        }
        let _new = self.unlinked.insert(edge);
    }

    /// Notes that the labels of `vertex` were `before`.
    pub(super) fn relabeled(&mut self, vertex: GlobalVertexId, before: Vec<NodeLabel>) {
        if !is_new(vertex) {
            let _first = self.labels.entry(vertex).or_insert(before);
        }
    }

    /// Notes that `vertex` kept `before` beside it.
    pub(super) fn rewritten(&mut self, vertex: GlobalVertexId, before: Record) {
        if !is_new(vertex) {
            let _first = self.records.entry(vertex).or_insert(before);
        }
    }

    /// Whether `vertex` is gone.
    pub(super) fn is_gone(&self, vertex: GlobalVertexId) -> bool {
        self.gone.contains(&vertex)
    }

    /// Whether `edge` is gone.
    pub(super) fn is_unlinked(&self, edge: Edge) -> bool {
        self.unlinked.contains(&edge)
    }

    /// The new edges of `vertex`.
    pub(super) fn linked(&self, vertex: GlobalVertexId) -> impl Iterator<Item = Edge> {
        self.linked.get(&vertex).into_iter().flatten().copied()
    }

    /// The new vertices that are not gone.
    pub(super) fn new_vertices(&self) -> impl Iterator<Item = GlobalVertexId> {
        let new = (0..self.added).filter_map(new_vertex);
        new.filter(|vertex| !self.is_gone(*vertex))
    }

    /// The vertices of the graph whose labels were written and that are not
    /// gone.
    pub(super) fn relabeled_vertices(&self) -> impl Iterator<Item = GlobalVertexId> {
        let vertices = self.labels.keys().copied();
        vertices.filter(|vertex| !self.is_gone(*vertex))
    }

    /// Whether what the graph says of the labels of `vertex` holds no more.
    pub(super) fn is_outdated(&self, vertex: GlobalVertexId) -> bool {
        self.is_gone(vertex) || self.labels.contains_key(&vertex)
    }

    /// All of it, where a vertex carries `labels` and keeps `record` now.
    pub(super) fn all<'f>(
        &self,
        labels: impl Fn(GlobalVertexId) -> Option<&'f [NodeLabel]>,
        record: impl Fn(GlobalVertexId) -> Option<&'f Record>,
    ) -> Changes {
        let added = self.new_vertices().filter_map(|vertex| {
            Some(Added {
                vertex,
                labels: labels(vertex)?.to_vec(),
                record: record(vertex)?.clone(),
            })
        });
        let written: BTreeSet<_> = self.labels.keys().chain(self.records.keys()).collect();
        let written = written.into_iter().copied();
        let rewritten = written.filter(|vertex| !self.is_gone(*vertex));
        let rewritten = rewritten.map(|vertex| Rewritten {
            vertex,
            labels: self
                .labels
                .get(&vertex)
                .and_then(|from| Shift::between(ascending(from), labels(vertex)?.to_vec())),
            record: self
                .records
                .get(&vertex)
                .and_then(|from| Shift::between(from.clone(), record(vertex)?.clone())),
        });
        let removed = self.gone.iter().copied().filter(|vertex| !is_new(*vertex));
        // Each is under both of its ends, and counts at the one it leaves.
        let linked = self.linked.iter().flat_map(|(vertex, edges)| {
            let edges = edges.iter().filter(|edge| edge.from() == *vertex);
            edges.map(|edge| edge.ends())
        });
        let is_old = |edge: &&Edge| edge.nth() <= self.next.0;
        Changes {
            added: added.collect(),
            rewritten: rewritten
                .filter(|vertex| vertex.labels.is_some() || vertex.record.is_some())
                .collect(),
            removed: removed.collect(),
            linked: linked.collect(),
            unlinked: self
                .unlinked
                .iter()
                .filter(is_old)
                .map(|edge| edge.ends())
                .collect(),
        }
    }
}

/// `labels` in order.
fn ascending(labels: &[NodeLabel]) -> Vec<NodeLabel> {
    let mut labels = labels.to_vec();
    labels.sort_unstable();
    labels
}

#[cfg(test)]
mod tests {
    use lara_graph::EdgeLabel;
    use oleaph_data::Record;
    use oleaph_graph::Ends;

    use super::{Added, Changes, Rewritten, new_vertex};

    #[test]
    fn there_are_changes_as_soon_as_there_is_one_of_any_kind() {
        let vertex = new_vertex(0).unwrap();
        let ends = Ends::new(vertex, EdgeLabel::new(1), vertex);
        let none = Changes::default;
        assert!(none().is_empty());
        let added = Added {
            vertex,
            labels: Vec::new(),
            record: Record::default(),
        };
        let rewritten = Rewritten {
            vertex,
            labels: None,
            record: None,
        };
        let some = [
            Changes {
                added: vec![added],
                ..none()
            },
            Changes {
                rewritten: vec![rewritten],
                ..none()
            },
            Changes {
                removed: vec![vertex],
                ..none()
            },
            Changes {
                linked: vec![ends],
                ..none()
            },
            Changes {
                unlinked: vec![ends],
                ..none()
            },
        ];
        for changes in some {
            assert!(!changes.is_empty(), "{changes:?}");
        }
    }
}
