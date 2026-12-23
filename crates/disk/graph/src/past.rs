//! What the partitions were a few versions ago.
//!
//! The graph's pages hold it as it is now. To read it as it was, a
//! replica keeps beside it what the last changes did, by the version that
//! made each, and undoes for a read the ones the read does not see. A
//! change that a read does not see may lie before one it does: a
//! transaction across shards commits at one moment on all of them, and a
//! shard told of it late applies it after later changes. That is why
//! this keeps changes and not copies of the pages, which hold every
//! change up to one.
//!
//! It is no part of the state replicas agree on: a replica that starts
//! from a snapshot knows nothing older than it.

use std::collections::btree_map::{Entry, OccupiedEntry};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use lara_graph::{Direction, NodeLabel};

use crate::answer::{Failure, Refusal};
use crate::change::Change;
use crate::id::{GlobalVertexId, Vgp};
use crate::intent::{Act, EdgeIntent, Ends};
use crate::neighbors::Neighbors;
use crate::neighbors::found::Neighboring;
use crate::partitions::{Applied, Effect, Labeled, Partitions, Removed};
use crate::value::{AnyProperty, EdgeValue, PropertyValue};

/// The changes a graph went through since a version, to read it as it
/// was: see the module docs.
#[derive(Debug, Clone)]
pub struct Past {
    /// It holds every change past this version.
    since: u64,
    /// What was done at each vertex, oldest first, with the version.
    done: BTreeMap<GlobalVertexId, VecDeque<(u64, Done)>>,
    /// The vertex of each of those, in the order they were done.
    order: VecDeque<(u64, GlobalVertexId)>,
}

/// What a change did at a vertex.
#[derive(Debug, Clone, Copy)]
enum Done {
    /// It added the vertex.
    Vertex,
    /// It added an edge of the vertex.
    Added(Side),
    /// It removed one.
    Removed(Side),
    /// It gave or took away the vertex's value of a property.
    Valued {
        property: u16,
        /// What the vertex had before.
        was: Option<PropertyValue>,
    },
    /// It gave the vertex a label it did not have.
    Labeled(NodeLabel),
    /// It took away one it had.
    Unlabeled(NodeLabel),
}

/// An edge as one of its ends sees it.
#[derive(Debug, Clone, Copy)]
struct Side {
    label: u16,
    direction: Direction,
    other: GlobalVertexId,
    value: Option<EdgeValue>,
}

impl Side {
    /// The edge of `intent`, which carries `value`, as each of its ends held
    /// here sees it.
    fn of(
        intent: &EdgeIntent,
        value: Option<EdgeValue>,
    ) -> impl Iterator<Item = (GlobalVertexId, Self)> + use<> {
        let ends = intent.ends();
        let side = |direction, other| Self {
            label: ends.label().id(),
            direction,
            other,
            value,
        };
        let from = (ends.from(), side(Direction::Outgoing, ends.to()));
        let to = (ends.to(), side(Direction::Incoming, ends.from()));
        let [leaves, enters] = intent.holds();
        let from = leaves.then_some(from);
        from.into_iter().chain(enters.then_some(to))
    }

    /// Whether `neighbors` follows this edge.
    fn is_read_by(&self, neighbors: &Neighbors) -> bool {
        self.label == neighbors.label().id() && self.direction == neighbors.direction()
    }
}

impl Past {
    /// The past of a graph as it is at `version`, before which it knows
    /// nothing.
    #[must_use]
    pub const fn since(version: u64) -> Self {
        Self {
            since: version,
            done: BTreeMap::new(),
            order: VecDeque::new(),
        }
    }

    /// Whether it can still show the graph as it was at `version`.
    #[must_use]
    pub const fn reaches(&self, version: u64) -> bool {
        self.since <= version
    }

    /// Notes that `change` had `effect` at `version`, the newest.
    pub fn note(&mut self, version: u64, change: &Change, effect: Effect) {
        let done = match (change, effect.applied()) {
            (_, Applied::Added(vertex)) => Some((vertex, Done::Vertex)),
            (
                Change::SetProperty {
                    vertex, property, ..
                }
                | Change::RemoveProperty {
                    vertex, property, ..
                },
                Applied::Valued(was),
            ) => {
                let property = property.id();
                Some((*vertex, Done::Valued { property, was }))
            }
            (Change::AddNodeLabel { vertex, label }, Applied::Labeled(Labeled::New)) => {
                Some((*vertex, Done::Labeled(*label)))
            }
            (Change::RemoveNodeLabel { vertex, label }, Applied::Unlabeled(Removed::Gone)) => {
                Some((*vertex, Done::Unlabeled(*label)))
            }
            _ => None,
        };
        if let Some((vertex, done)) = done {
            self.push(version, vertex, done);
        }
        if let Some(intent) = change.intent() {
            self.note_edge(version, &intent, effect);
        }
    }

    /// Notes that carrying out `intent` had `effect` at `version`, the
    /// newest.
    pub fn note_edge(&mut self, version: u64, intent: &EdgeIntent, effect: Effect) {
        let (done, value): (fn(Side) -> Done, _) = match (intent.act(), effect.applied()) {
            (Act::Link(value), Applied::Linked) => (Done::Added, value),
            (Act::Unlink, Applied::Unlinked(Removed::Gone)) => (Done::Removed, effect.took()),
            _ => return,
        };
        for (vertex, side) in Side::of(intent, value) {
            self.push(version, vertex, done(side));
        }
    }

    fn push(&mut self, version: u64, vertex: GlobalVertexId, done: Done) {
        self.done
            .entry(vertex)
            .or_default()
            .push_back((version, done));
        self.order.push_back((version, vertex));
    }

    /// Forgets how the graph was before `horizon`.
    pub fn forget(&mut self, horizon: u64) {
        self.since = self.since.max(horizon);
        let stale = self
            .order
            .partition_point(|(version, _)| *version <= horizon);
        for (_, vertex) in self.order.drain(..stale) {
            if let Entry::Occupied(done) = self.done.entry(vertex) {
                forget_first(done);
            }
        }
    }

    /// Splits off the past of the partitions from `at` on, which the
    /// returned past holds; this keeps that of those before it.
    #[must_use]
    pub fn split_off(&mut self, at: Vgp) -> Self {
        let (right, left) = std::mem::take(&mut self.order)
            .into_iter()
            .partition(|(_, vertex)| vertex.vgp() >= at);
        self.order = left;
        Self {
            since: self.since,
            done: self.done.split_off(&at.first()),
            order: right,
        }
    }

    /// Reads `neighbors` in `graph`, whose past this is, as it was once
    /// the changes of the versions `sees` holds of had applied, and no
    /// others: in the graph's order, then those whose edges are gone
    /// since.
    ///
    /// It holds of a version past which this reaches ([`Past::reaches`])
    /// and of every one before it.
    ///
    /// # Errors
    ///
    /// Why the graph read none, as [`Neighbors::read`] says; a vertex not
    /// added yet is [`Failure::Missing`].
    pub fn neighbors(
        &self,
        graph: &Partitions,
        neighbors: &Neighbors,
        sees: impl Fn(u64) -> bool,
    ) -> Neighboring {
        let mut found = neighbors.read(graph)?;
        self.undo(neighbors, sees, &mut found, |side| side.other)?;
        Ok(found)
    }

    /// The vertices [`Self::neighbors`] reads, each with what its edge
    /// carried.
    ///
    /// # Errors
    ///
    /// As [`Self::neighbors`].
    pub fn edges_directed(
        &self,
        graph: &Partitions,
        neighbors: &Neighbors,
        sees: impl Fn(u64) -> bool,
    ) -> Result<Vec<(GlobalVertexId, Option<EdgeValue>)>, Refusal> {
        let (vertex, label) = (neighbors.vertex(), neighbors.label());
        let mut found = graph.edges_directed(vertex, label, neighbors.direction())?;
        self.undo(neighbors, sees, &mut found, |side| (side.other, side.value))?;
        Ok(found)
    }

    /// What each edge `ends` carried, the least first, as
    /// [`Self::neighbors`] reads the neighbors of the vertex they leave.
    ///
    /// # Errors
    ///
    /// Why the graph read none, as [`Partitions::edges_between`] says; a
    /// vertex they leave not added yet is [`Failure::Missing`].
    pub fn edges_between(
        &self,
        graph: &Partitions,
        ends: Ends,
        sees: impl Fn(u64) -> bool,
    ) -> Result<Vec<Option<EdgeValue>>, Refusal> {
        let now = graph.edges_between(ends)?.into_iter();
        let mut found: Vec<_> = now.map(|value| (ends.to(), value)).collect();
        let leaving = Neighbors::new(ends.from(), ends.label(), Direction::Outgoing);
        self.undo(&leaving, sees, &mut found, |side| (side.other, side.value))?;
        let between = found.into_iter().filter(|(to, _)| *to == ends.to());
        let mut values: Vec<_> = between.map(|(_, value)| value).collect();
        values.sort_unstable();
        Ok(values)
    }

    /// Undoes in `found`, what a read of `neighbors` finds now with each
    /// edge as `shown` tells it, the changes `sees` does not hold of.
    fn undo<T: Ord>(
        &self,
        neighbors: &Neighbors,
        sees: impl Fn(u64) -> bool,
        found: &mut Vec<T>,
        shown: impl Fn(&Side) -> T,
    ) -> Result<(), Refusal> {
        let mut unseen: BTreeMap<T, usize> = BTreeMap::new();
        for done in self.unseen(neighbors.vertex(), sees)? {
            match done {
                Done::Added(side) if side.is_read_by(neighbors) => {
                    let count = unseen.entry(shown(side)).or_default();
                    *count = count.saturating_add(1);
                }
                Done::Removed(side) if side.is_read_by(neighbors) => found.push(shown(side)),
                Done::Vertex
                | Done::Added(_)
                | Done::Removed(_)
                | Done::Valued { .. }
                | Done::Labeled(_)
                | Done::Unlabeled(_) => {}
            }
        }
        found.retain(|edge| {
            let left = unseen
                .get_mut(edge)
                .and_then(|count| Some((count.checked_sub(1)?, count)));
            left.map(|(left, count)| *count = left).is_none()
        });
        Ok(())
    }

    /// What `vertex` had under `property` in `graph`, as
    /// [`Self::neighbors`] reads its neighbors.
    ///
    /// # Errors
    ///
    /// Why the graph read none, as [`Partitions::property`] says; a vertex
    /// not added yet is [`Failure::Missing`].
    pub fn property(
        &self,
        graph: &Partitions,
        vertex: GlobalVertexId,
        property: AnyProperty,
        sees: impl Fn(u64) -> bool,
    ) -> Result<Option<PropertyValue>, Refusal> {
        let now = graph.property(vertex, property)?;
        // The first change not seen found what the last one seen left.
        let was = self.unseen(vertex, sees)?.find_map(|done| match done {
            Done::Valued { property: of, was } if *of == property.id() => Some(*was),
            Done::Vertex
            | Done::Added(_)
            | Done::Removed(_)
            | Done::Valued { .. }
            | Done::Labeled(_)
            | Done::Unlabeled(_) => None,
        });
        Ok(was.unwrap_or(now))
    }

    /// The labels `vertex` had in `graph`, ascending, as
    /// [`Self::neighbors`] reads its neighbors.
    ///
    /// # Errors
    ///
    /// As [`Self::property`].
    pub fn node_labels(
        &self,
        graph: &Partitions,
        vertex: GlobalVertexId,
        sees: impl Fn(u64) -> bool,
    ) -> Result<Vec<NodeLabel>, Refusal> {
        let mut labels: BTreeSet<NodeLabel> = graph.node_labels(vertex)?.into_iter().collect();
        for done in self.unseen(vertex, sees)?.rev() {
            let _changed: bool = match done {
                Done::Labeled(label) => labels.remove(label),
                Done::Unlabeled(label) => labels.insert(*label),
                Done::Vertex | Done::Added(_) | Done::Removed(_) | Done::Valued { .. } => false,
            };
        }
        Ok(labels.into_iter().collect())
    }

    /// What was done at `vertex` by the versions `sees` does not hold of,
    /// oldest first.
    ///
    /// # Errors
    ///
    /// [`Failure::Missing`] when one of them added it.
    fn unseen(
        &self,
        vertex: GlobalVertexId,
        sees: impl Fn(u64) -> bool,
    ) -> Result<impl DoubleEndedIterator<Item = &Done>, Refusal> {
        let since = self.done.get(&vertex).into_iter().flatten();
        let mut unseen = since
            .filter(move |(version, _)| !sees(*version))
            .map(|(_, done)| done)
            .peekable();
        if matches!(unseen.peek(), Some(Done::Vertex)) {
            return Err(Refusal::Failed {
                vgp: vertex.vgp(),
                failure: Failure::Missing,
            });
        }
        Ok(unseen)
    }
}

/// Forgets the first thing `done` at a vertex, and the vertex with the
/// last.
fn forget_first(mut done: OccupiedEntry<'_, GlobalVertexId, VecDeque<(u64, Done)>>) {
    let _forgot = done.get_mut().pop_front();
    if done.get().is_empty() {
        let _empty = done.remove();
    }
}
