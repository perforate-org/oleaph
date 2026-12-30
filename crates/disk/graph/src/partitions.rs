//! The partitions a shard holds, and how a change and a read reach them.

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;

use lara_graph::low_level::{LowLevel, NodeState};
use lara_graph::memory::Memory;
use lara_graph::{Direction, EdgeLabel, Graph, NodeId, NodeLabel, OpenError, Property};

pub(crate) mod apart;
pub(crate) mod chunks;
mod contents;
pub(crate) mod draft;
mod edges;
pub(crate) mod ghosts;
pub(crate) mod memory;
pub(crate) mod reads;
pub(crate) mod removal;
mod reserved;
mod room;
mod sifted;
#[cfg(feature = "replica")]
pub(crate) mod stored;
mod table;

use crate::change::Change;
use crate::change::intents::EdgeIntents;
use crate::found::Fans;
use crate::found::Finding;
use crate::id::{Ends, GlobalVertexId, Vgp};
use crate::intent::{Act, Carried, EdgeIntent, Pick, Unfit};
use crate::partitions::chunks::{Arriving, Assembly};
use crate::partitions::edges::Joined;
use crate::partitions::ghosts::{Ghosts, View};
use crate::partitions::memory::SharedMemory;
use crate::partitions::reads::{Ghost, Unread};
use crate::partitions::removal::{Lost, Side, Vanished};
use crate::partitions::room::Endings;
use crate::partitions::table::Table;
use crate::read::Roster;
use crate::read::{Common, GraphRead, Neighbors};
use crate::refusal::Refusal;
use crate::removal::{MOST_EDGES, Removal};
use crate::value::{AnyProperty, Bounds, EdgeValue, PropertyValue};

/// The label of a ghost: a node that stands in its partition for a vertex
/// of another partition, so that an edge between the two is an edge
/// inside each. Vertices never carry it.
pub const GHOST: NodeLabel = NodeLabel::new(u16::MAX);

/// What a ghost stands for: the vertex, as [`GlobalVertexId::to_bits`].
/// Only ghosts have it: the properties of vertices are kept past it
/// ([`contents`]). It is the first, as a graph looks at every property up to
/// the last it has declared when a node goes, and ghosts come and go with
/// edges.
const STANDS_FOR: Property<u64> = Property::new(0);

/// The partitions a shard holds, each its own graph on memory `M`.
///
/// An edge between vertices of two partitions is a ghost and an edge in
/// each: from the vertex to the ghost of the other end where it leaves,
/// and from the ghost of the first end to the vertex where it enters.
/// Each partition keeps, beside its graph, which node is the ghost of
/// which vertex; it is read back from the graph when the partition is
/// taken ([`Self::take`]), so a partition's bytes are all it is.
///
/// A change that fails takes back what it made of itself, so it leaves
/// the partitions as they were; at most a ghost it made may stay behind,
/// bare, when taking it back fails too.
///
/// Two of them are equal when they hold the same partitions with the same
/// bytes: replicas that applied the same changes in the same order.
#[derive(Debug, Clone)]
pub struct Partitions<M: Memory = SharedMemory> {
    held: Table<Partition<M>>,
    /// The partition part way in from its chunks, if any.
    incoming: Assembly,
    /// The partitions on their way in from another shard.
    arriving: Arriving,
}

/// One partition: its graph and its ghosts.
#[derive(Debug, Clone)]
struct Partition<M: Memory> {
    graph: Graph<M>,
    ghosts: Ghosts,
}

/// What applying a change did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Applied {
    /// The vertex it added.
    Added(GlobalVertexId),
    /// It added an edge.
    Linked,
    /// Whether it removed an edge.
    Unlinked(Removed),
    /// It gave or took away a vertex's value of a property: the one it had
    /// before, if any.
    Valued(Option<PropertyValue>),
    /// Whether it gave a vertex a label.
    Labeled(Labeled),
    /// Whether it took a label away from a vertex.
    Unlabeled(Removed),
    /// It removed a vertex.
    Removed,
}

/// What a change did, and what [`Past`](crate::Past) keeps of it besides to
/// undo it for a read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Effect {
    applied: Applied,
    /// What the edge it removed carried.
    took: Option<EdgeValue>,
    /// What went with the vertex it removed: boxed, as few changes do.
    vanished: Option<Box<Vanished>>,
}

impl Effect {
    /// A removal that did not find what it removes.
    fn absent() -> Self {
        Applied::Unlinked(Removed::Absent).into()
    }

    /// What it did, as its sender is told.
    #[must_use]
    pub const fn applied(&self) -> Applied {
        self.applied
    }

    /// What the edge it removed carried, if it removed one that carried
    /// anything.
    pub(crate) const fn took(&self) -> Option<EdgeValue> {
        self.took
    }

    /// What went with the vertex it removed, if it removed one.
    pub(crate) fn vanished(&self) -> Option<&Vanished> {
        self.vanished.as_deref()
    }

    /// The partitions it removed a vertex from, ascending: those its edges
    /// led to among them, which the change does not name.
    pub fn vgps(&self) -> impl Iterator<Item = Vgp> + '_ {
        self.vanished().into_iter().flat_map(Vanished::vgps)
    }
}

impl From<Applied> for Effect {
    fn from(applied: Applied) -> Self {
        Self {
            applied,
            took: None,
            vanished: None,
        }
    }
}

/// Whether a vertex given a label had it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Labeled {
    /// It did not, and has now.
    New,
    /// It had it.
    Already,
}

/// Whether a removal found what it removes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Removed {
    /// It was there, and is gone.
    Gone,
    /// It was not there.
    Absent,
}

/// Why a change or a read failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The partition is not held here.
    #[error("{0} is not held here")]
    Unheld(Vgp),
    /// The partition is already held here.
    #[error("{0} is already held here")]
    Held(Vgp),
    /// A vertex was given the label ghosts carry.
    #[error("the label is kept for the database")]
    ReservedLabel,
    /// The property is the one ghosts have.
    #[error("the property is kept for the database")]
    ReservedProperty,
    /// The node is a ghost, not a vertex.
    #[error("{0} is a ghost, not a vertex")]
    Ghost(GlobalVertexId),
    /// There is no edge for a part of a transaction to remove. A change
    /// that removes one says [`Removed::Absent`] instead.
    #[error("there is no such edge")]
    Absent,
    /// There is an edge like the one to add, which is to have none
    /// ([`EdgeIntent::alone`](crate::EdgeIntent::alone)).
    #[error("there is such an edge already")]
    Present,
    /// The vertex to remove has edges to partitions not held here, or not
    /// named with it: it takes a transaction across them all.
    #[error("{0} has edges beyond the partitions it would be removed from")]
    Scattered(GlobalVertexId),
    /// The vertex to remove has more edges than one command takes away
    /// ([`MOST_EDGES`](crate::MOST_EDGES)): some must go first.
    #[error("{0} has too many edges to be removed at once")]
    Crowded(GlobalVertexId),
    /// The partition's graph refused.
    #[error("{vgp}: {source}")]
    Graph {
        /// The partition.
        vgp: Vgp,
        /// What its graph said.
        source: lara_graph::Error,
    },
}

impl From<Error> for Refusal {
    fn from(error: Error) -> Self {
        match error {
            Error::Unheld(vgp) => Self::Unheld(vgp),
            Error::Held(vgp) => Self::Held(vgp),
            Error::ReservedLabel => Self::ReservedLabel,
            Error::ReservedProperty => Self::ReservedProperty,
            Error::Ghost(vertex) => Self::Ghost(vertex),
            Error::Absent => Self::Absent,
            Error::Present => Self::Present,
            Error::Scattered(vertex) => Self::Scattered(vertex),
            Error::Crowded(vertex) => Self::Crowded(vertex),
            Error::Graph { vgp, source } => Self::Failed {
                vgp,
                failure: source.into(),
            },
        }
    }
}

impl<M: Memory + PartialEq> PartialEq for Partitions<M> {
    fn eq(&self, other: &Self) -> bool {
        // The ghosts are read from the graph, so the bytes are all there
        // is to compare.
        self.arriving == other.arriving
            && self.held.len() == other.held.len()
            && self
                .held
                .iter()
                .zip(other.held.iter())
                .all(|((a, mine), (b, theirs))| {
                    a == b
                        && LowLevel::new(&mine.graph).memory()
                            == LowLevel::new(&theirs.graph).memory()
                })
    }
}

impl<M: Memory + Eq> Eq for Partitions<M> {}

impl<M: Memory + Default + Clone> Partitions<M> {
    /// Holds a copy of `vgp` as `held` does, unless it holds one already or
    /// `held` holds none.
    fn copy_from(&mut self, held: &Self, vgp: Vgp) {
        if !self.held.has(vgp) {
            self.held.copy_from(&held.held, vgp);
        }
    }

    /// Holds each partition `changed` does as it does.
    fn take_in(&mut self, changed: Self) {
        self.held.take_in(changed.held);
    }

    /// Holds `vgp`, empty.
    ///
    /// # Errors
    ///
    /// [`Error::Held`] when it is already held, [`Error::Graph`] when its
    /// memory cannot grow to hold an empty graph.
    pub fn hold_new(&mut self, vgp: Vgp) -> Result<(), Error> {
        if self.held.has(vgp) {
            return Err(Error::Held(vgp));
        }
        let graph = Graph::init(M::default()).map_err(|error| Error::Graph {
            vgp,
            source: match error {
                OpenError::Format(source) => source,
                // Empty memory is always formatted, never read.
                OpenError::NotAGraph
                | OpenError::Corrupt
                | OpenError::Damaged
                | OpenError::UnsupportedVersion(_)
                | _ => lara_graph::Error::Corrupt,
            },
        })?;
        self.take(vgp, graph)
    }

    /// Applies `change`, first holding, empty, each partition it names that
    /// is not held yet: the caller decides which partitions are its own.
    /// A change that fails leaves the partitions as they were, see
    /// [`Partitions`].
    ///
    /// # Errors
    ///
    /// [`Error::ReservedLabel`] for a vertex given or taken [`GHOST`],
    /// [`Error::ReservedProperty`] for the property ghosts have,
    /// [`Error::Ghost`] for a ghost named as a vertex, [`Error::Scattered`]
    /// and [`Error::Crowded`] for a vertex one command here cannot remove,
    /// and [`Error::Graph`] when a partition's graph refuses, as for an end
    /// that is not a live node.
    pub fn apply(&mut self, change: &Change) -> Result<Applied, Error> {
        self.make(change).map(|effect| effect.applied())
    }

    /// Applies `change` as [`Self::apply`] does, and says what it did in
    /// full.
    ///
    /// # Errors
    ///
    /// As [`Self::apply`].
    pub fn make(&mut self, change: &Change) -> Result<Effect, Error> {
        let applied = match change {
            Change::AddEdge(ends) => return self.carry_out(&EdgeIntent::link(*ends)),
            Change::AddEdgeWithValue { ends, value } => {
                return self.carry_out(&EdgeIntent::link_with_value(*ends, *value));
            }
            Change::RemoveEdge(ends) => return self.carry_out(&EdgeIntent::unlink(*ends)),
            Change::RemoveEdgeWithValue { ends, value } => {
                return self.carry_out(&EdgeIntent::unlink_with_value(*ends, *value));
            }
            Change::RemoveNode(vertex) => return self.remove_whole(*vertex),
            Change::AddNode { vgp, labels } => self.add(*vgp, labels),
            Change::PlaceNode { place, labels } => {
                let Ok(vgp) = place.choose(|vgp| Ok::<_, Infallible>(self.grown(vgp)));
                self.add(vgp, labels)
            }
            Change::SetProperty {
                vertex,
                property,
                value,
            } => self.at(*vertex, |graph| {
                contents::set_property(graph, *vertex, *property, *value)
            }),
            Change::RemoveProperty {
                vertex,
                property,
                of,
            } => self.at(*vertex, |graph| {
                contents::remove_property(graph, *vertex, *property, *of)
            }),
            Change::AddNodeLabel { vertex, label } => self.at(*vertex, |graph| {
                contents::add_node_label(graph, *vertex, *label)
            }),
            Change::RemoveNodeLabel { vertex, label } => self.at(*vertex, |graph| {
                contents::remove_node_label(graph, *vertex, *label)
            }),
        };
        applied.map(Effect::from)
    }

    /// Makes `change` as [`Self::make`] does, unless it is of an edge that
    /// takes the room of one of `promised`, those that parts of transactions
    /// not decided yet add here, or carries a value of another type than
    /// they do.
    ///
    /// # Errors
    ///
    /// As [`Self::make`] and [`Self::check_room`].
    pub fn make_beside(
        &mut self,
        change: &Change,
        promised: &[EdgeIntent],
    ) -> Result<Effect, Error> {
        if let Some(edge) = change.intent()
            && !promised.is_empty()
            && self.check(&edge).is_ok()
        {
            let promised: Vec<&EdgeIntent> = promised.iter().collect();
            self.check_room(&edge, &promised)?;
        }
        self.make(change)
    }

    /// Whether `part` can be carried out beside `promised`, what the parts of
    /// transactions not decided yet add here.
    ///
    /// # Errors
    ///
    /// Why it cannot: as [`Self::check_removal`], [`Self::check`] and
    /// [`Self::check_room`] say, and as [`Self::apply`] does of a change to
    /// what a vertex has of its own.
    pub fn check_part<'part>(
        &self,
        part: &'part EdgeIntents,
        promised: impl IntoIterator<Item = &'part EdgeIntent>,
    ) -> Result<(), Error>
    where
        M: Clone,
    {
        if part.additions().next().is_none() {
            return self.check_beside(part, promised);
        }
        // The rest may be of the vertices added.
        self.with_added(part)?.check_beside(part, promised)
    }

    /// Copies of the partitions `part` changes, with the vertices it adds.
    fn with_added(&self, part: &EdgeIntents) -> Result<Self, Error>
    where
        M: Clone,
    {
        let mut copies = Self::default();
        part.vgps().for_each(|vgp| copies.copy_from(self, vgp));
        copies.reserve(part)?;
        for vertex in part.additions() {
            let _added = copies.fill(vertex)?;
        }
        Ok(copies)
    }

    /// Whether the vertices `part` adds would be numbered as it says, were
    /// they added now.
    #[must_use]
    pub fn numbers(&self, part: &EdgeIntents) -> bool {
        let mut next: BTreeMap<Vgp, u32> = BTreeMap::new();
        part.additions().all(|vertex| {
            let vgp = vertex.vgp();
            let numbered = || self.graph(vgp).map_or(0, reads::numbered);
            let next = next.entry(vgp).or_insert_with(numbered);
            let is_next = vertex.node() == NodeId::new(*next);
            *next = next.saturating_add(1);
            is_next
        })
    }

    /// Keeps the numbers of the vertices `part` adds, which are the next
    /// ([`Self::numbers`]).
    fn reserve(&mut self, part: &EdgeIntents) -> Result<(), Error> {
        part.additions().try_for_each(|vertex| {
            let vgp = vertex.vgp();
            self.holding(core::iter::once(vgp), |held| {
                let kept = reserved::reserve(&mut held.partition(vgp)?.graph);
                kept.map_err(|source| Error::Graph { vgp, source })
            })
        })
    }

    /// Makes `vertex`, whose number is kept since its part was prepared
    /// ([`Draft::reserve`](crate::Draft::reserve)), one with nothing of its
    /// own yet.
    ///
    /// # Errors
    ///
    /// [`Error::Unheld`] and [`Error::Graph`] when no number is kept for it.
    pub fn fill(&mut self, vertex: GlobalVertexId) -> Result<Effect, Error> {
        let vgp = vertex.vgp();
        reserved::fill(&mut self.partition(vgp)?.graph, vertex.node())
            .map_err(|source| Error::Graph { vgp, source })?;
        Ok(Applied::Added(vertex).into())
    }

    /// Gives up the number kept for `vertex`: its part aborted.
    ///
    /// # Errors
    ///
    /// As [`Self::fill`].
    pub fn give_up(&mut self, vertex: GlobalVertexId) -> Result<(), Error> {
        let vgp = vertex.vgp();
        reserved::give_up(&mut self.partition(vgp)?.graph, vertex.node())
            .map_err(|source| Error::Graph { vgp, source })
    }

    /// Whether what `part` does to the vertices there are can be done, as
    /// [`Self::check_part`] says.
    fn check_beside<'part>(
        &self,
        part: &'part EdgeIntents,
        promised: impl IntoIterator<Item = &'part EdgeIntent>,
    ) -> Result<(), Error>
    where
        M: Clone,
    {
        part.removals()
            .try_for_each(|removal| self.check_removal(removal))?;
        part.alike().try_for_each(|alike| {
            // What is left to add beside whatever is there needs none of it.
            let last = alike.iter().rposition(EdgeIntent::goes_by_edges);
            let bound = last.and_then(|last| alike.get(..=last));
            self.check_alike(bound.unwrap_or_default())
        })?;
        let endings = Endings::of(part.iter(), promised);
        self.check_ends(&endings)?;
        self.check_endings(&endings)?;
        self.check_owned(part)
    }

    /// Whether each change of `part` to what a vertex has of its own can be
    /// made, one after another: tried on copies, which share the pages they
    /// do not write.
    fn check_owned(&self, part: &EdgeIntents) -> Result<(), Error>
    where
        M: Clone,
    {
        let mut copies = Self::default();
        part.owned().try_for_each(|owned| {
            owned.vgps().for_each(|vgp| copies.copy_from(self, vgp));
            copies.apply(owned).map(drop)
        })
    }

    /// Removes `vertex`, all of whose edges are here.
    fn remove_whole(&mut self, vertex: GlobalVertexId) -> Result<Effect, Error> {
        let removal = self.removal_of(vertex)?;
        // An edge leads to a vertex, so a partition with none is elsewhere.
        if !removal.vgps().all(|vgp| self.held.has(vgp)) {
            return Err(Error::Scattered(vertex));
        }
        self.remove(&removal)
    }

    /// Makes `change` in the graph of `vertex`'s partition.
    fn at(
        &mut self,
        vertex: GlobalVertexId,
        change: impl FnOnce(&mut Graph<M>) -> Result<Applied, Error>,
    ) -> Result<Applied, Error> {
        let vgp = vertex.vgp();
        self.holding(core::iter::once(vgp), |held| {
            change(&mut held.partition(vgp)?.graph)
        })
    }

    /// Adds a vertex with `labels` to `vgp`.
    fn add(&mut self, vgp: Vgp, labels: &[NodeLabel]) -> Result<Applied, Error> {
        self.holding(core::iter::once(vgp), |held| {
            held.add_node(vgp, labels).map(Applied::Added)
        })
    }

    /// Changes an edge as `intent` says, at the ends of it held here, as
    /// [`Self::apply`] changes one whose ends both are.
    ///
    /// # Errors
    ///
    /// As [`Self::apply`]. None after [`Self::check`] let it pass, as long
    /// as no intent that [contends](crate::EdgeIntents::contends) with it was
    /// carried out since, its vertices stay, and [`Self::check_room`]
    /// found it room beside every other edge added since.
    pub fn carry_out(&mut self, intent: &EdgeIntent) -> Result<Effect, Error> {
        self.holding(intent.vgps(), |held| {
            // Every end is checked before any is changed, so that a
            // refused edge leaves no ghost behind.
            held.check_vertices(intent)?;
            match intent.act() {
                Act::Link(value, _) => held.link(intent, value.as_ref()),
                Act::Unlink(pick) => {
                    let mut effects = held.unlink(intent, &[pick])?;
                    Ok(effects.pop().unwrap_or_else(Effect::absent))
                }
            }
        })
    }

    /// Removes an edge for each of `alike`, all of the same edge, as
    /// [`Self::carry_out`] does: tells `done` what each did. They are taken
    /// from among the edges all at once.
    fn unlink_all(
        &mut self,
        alike: &[&EdgeIntent],
        mut done: impl FnMut(&EdgeIntent, &Effect),
    ) -> Result<(), Error> {
        let Some(first) = alike.first() else {
            return Ok(());
        };
        let (removals, picks): (Vec<_>, Vec<_>) = alike
            .iter()
            .filter_map(|of| of.pick().map(|pick| (*of, pick)))
            .unzip();
        let effects = self.holding(first.vgps(), |held| {
            held.check_vertices(first)?;
            held.unlink(first, &picks)
        })?;
        for (removal, effect) in removals.into_iter().zip(&effects) {
            done(removal, effect);
        }
        Ok(())
    }

    /// Changes the edges as `part` says, each as [`Self::carry_out`] does,
    /// once [`Self::check_part`] let it pass and under the terms told there:
    /// tells `done` what each did, but for those the graph refused. The
    /// edges added are added together, which takes less the more they are.
    pub fn carry_out_edges(
        &mut self,
        part: &EdgeIntents,
        mut done: impl FnMut(&EdgeIntent, &Effect),
    ) {
        // Of those with the same ends the removals go first, and others are
        // not in their way.
        let (removals, links): (Vec<_>, Vec<_>) = part.iter().partition(|of| of.pick().is_some());
        for alike in removals.chunk_by(|one: &&EdgeIntent, next| one.place() == next.place()) {
            // A graph that refuses one refuses all of them.
            self.unlink_all(alike, &mut done).unwrap_or_default();
        }
        let refused = self.link_all(&links);
        let linked = Effect::from(Applied::Linked);
        for (place, link) in links.into_iter().enumerate() {
            if !refused.contains(&place) {
                done(link, &linked);
            }
        }
    }

    /// Adds the edge of each of `links` at each of its ends held here, a
    /// partition after another: the places in `links` of those a graph
    /// refused, which are at neither end.
    fn link_all(&mut self, links: &[&EdgeIntent]) -> BTreeSet<usize> {
        let mut by: BTreeMap<Vgp, Vec<(usize, &EdgeIntent)>> = BTreeMap::new();
        for (place, link) in links.iter().enumerate() {
            for vgp in link.vgps() {
                by.entry(vgp).or_default().push((place, link));
            }
        }
        let mut refused = BTreeSet::new();
        for (vgp, mut here) in by {
            here.retain(|(place, _)| !refused.contains(place));
            let failed = match self.held.get_mut(vgp) {
                Some(partition) => partition.link_all(vgp, &here),
                None => here,
            };
            for (place, link) in failed {
                let _new: bool = refused.insert(place);
                self.take_back(link, vgp);
            }
        }
        refused
    }

    /// Takes away the edge of `link`, which failed in the partition `vgp`,
    /// where it was added before.
    fn take_back(&mut self, link: &EdgeIntent, vgp: Vgp) {
        let Act::Link(value, _) = link.act() else {
            return;
        };
        for before in link.vgps().filter(|before| *before < vgp) {
            if let Some(partition) = self.held.get_mut(before) {
                let _: Removed = partition.unlink(before, link.ends(), &[value]);
            }
        }
    }

    /// Makes `change`, first holding, empty, each of `vgps` that is not
    /// held yet, and no longer when it fails.
    fn holding<T>(
        &mut self,
        vgps: impl Iterator<Item = Vgp>,
        change: impl FnOnce(&mut Self) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let fresh: Vec<Vgp> = vgps.filter(|vgp| !self.held.has(*vgp)).collect();
        let applied = fresh
            .iter()
            .try_for_each(|&vgp| self.hold_new(vgp))
            .and_then(|()| change(self));
        if applied.is_err() {
            for vgp in fresh {
                drop(self.release(vgp));
            }
        }
        applied
    }

    /// Splits off the partitions from `at` on, which the returned
    /// partitions hold; this keeps those before it.
    #[must_use]
    pub fn split_off(&mut self, at: Vgp) -> Self {
        Self {
            held: self.held.split_off(at),
            incoming: Assembly::default(),
            arriving: Arriving::default(),
        }
    }
}

impl<M: Memory> Default for Partitions<M> {
    fn default() -> Self {
        Self {
            held: Table::default(),
            incoming: Assembly::default(),
            arriving: Arriving::default(),
        }
    }
}

impl<M: Memory + Clone> Partitions<M> {
    /// Holds `vgp`, whose graph is `graph`.
    ///
    /// # Errors
    ///
    /// [`Error::Held`] when it is already held, [`Error::Graph`] when a
    /// ghost's vertex cannot be read back.
    pub fn take(&mut self, vgp: Vgp, graph: Graph<M>) -> Result<(), Error> {
        if self.held.has(vgp) {
            return Err(Error::Held(vgp));
        }
        let mut ghosts = Ghosts::default();
        for node in graph.nodes_with_label(GHOST) {
            if let Some(vertex) = ghosts::stands_for(&graph, vgp, node)? {
                ghosts.insert(vertex, node);
            }
        }
        self.held.insert(vgp, Partition { graph, ghosts });
        Ok(())
    }

    /// Lets go of `vgp`, handing back its graph; `None` when it is not
    /// held.
    pub fn release(&mut self, vgp: Vgp) -> Option<Graph<M>> {
        self.held.remove(vgp).map(|partition| partition.graph)
    }

    /// The partitions held, ascending.
    pub fn held(&self) -> impl Iterator<Item = Vgp> + '_ {
        self.held.iter().map(|(vgp, _)| vgp)
    }

    /// `vgp`'s graph, to read; `None` when it is not held.
    #[must_use]
    pub fn graph(&self, vgp: Vgp) -> Option<&Graph<M>> {
        self.held.get(vgp).map(|partition| &partition.graph)
    }

    /// The vertices at the other end of `vertex`'s edges of `label` in
    /// `direction`, once for each edge, in its graph's order.
    ///
    /// # Errors
    ///
    /// [`Error::Unheld`] when `vertex`'s partition is not held here,
    /// [`Error::Ghost`] when it names a ghost, and [`Error::Graph`] when
    /// it is not a node.
    pub fn neighbors(
        &self,
        vertex: GlobalVertexId,
        label: EdgeLabel,
        direction: Direction,
    ) -> Result<Vec<GlobalVertexId>, Error> {
        neighbors_in(self.view_of(vertex)?, vertex, label, direction)
    }

    /// What `vertex` has under `property`, if anything.
    ///
    /// # Errors
    ///
    /// [`Error::ReservedProperty`] for the one ghosts have, and otherwise
    /// as [`Self::neighbors`].
    pub fn property(
        &self,
        vertex: GlobalVertexId,
        property: AnyProperty,
    ) -> Result<Option<PropertyValue>, Error> {
        contents::property_of(self.graph_of(vertex)?, vertex, property)
    }

    /// `vertex`'s labels, ascending.
    ///
    /// # Errors
    ///
    /// As [`Self::neighbors`].
    pub fn node_labels(&self, vertex: GlobalVertexId) -> Result<Vec<NodeLabel>, Error> {
        contents::node_labels(self.graph_of(vertex)?, vertex)
    }

    /// What each edge `ends` carries, the least first; none when there is no
    /// such edge.
    ///
    /// # Errors
    ///
    /// As [`Self::neighbors`], of the vertex the edges leave.
    pub fn edges_between(&self, ends: Ends) -> Result<Vec<Option<EdgeValue>>, Error> {
        let from = ends.from();
        let vgp = from.vgp();
        let partition = self.held.get(vgp).ok_or(Error::Unheld(vgp))?;
        partition.vertex(from)?;
        Ok(partition.values(vgp, ends))
    }

    /// The vertices [`Self::neighbors`] reads, each with what its edge
    /// carries.
    ///
    /// # Errors
    ///
    /// As [`Self::neighbors`].
    pub fn edges_directed(
        &self,
        vertex: GlobalVertexId,
        label: EdgeLabel,
        direction: Direction,
    ) -> Result<Vec<(GlobalVertexId, Option<EdgeValue>)>, Error> {
        let edges = Neighbors::new(vertex, label, direction);
        reads::edges_in(self.view_of(vertex)?, &edges)
    }

    /// How many vertices [`Self::neighbors`] reads.
    ///
    /// # Errors
    ///
    /// As [`Self::neighbors`].
    pub fn degree(
        &self,
        vertex: GlobalVertexId,
        label: EdgeLabel,
        direction: Direction,
    ) -> Result<u32, Error> {
        let edges = Neighbors::new(vertex, label, direction);
        reads::degree_in(self.graph_of(vertex)?, &edges)
    }

    /// Runs `read`.
    ///
    /// # Errors
    ///
    /// Why the partitions read nothing, as the method that reads the same
    /// says: [`Self::neighbors`], [`Self::edges_directed`],
    /// [`Self::degree`], [`Self::edges_between`], [`Self::property`] and
    /// [`Self::node_labels`].
    pub fn read(&self, read: &GraphRead) -> Finding {
        let found = self
            .held
            .get(read.vgp())
            .ok_or_else(|| Error::Unheld(read.vgp()).into())
            .and_then(|partition| reads::read_in(partition.view(), read, self.ghost(read)));
        found.map_err(|unread| match unread {
            Unread::Refused(error) => error.into(),
            // This names its own ghosts, so it never says so of one.
            Unread::NotGhost(_) => Refusal::Absent,
        })
    }

    /// Runs each of `reads`: what [`Self::read`] finds of each, in their
    /// order.
    ///
    /// Neighbors of many vertices of one partition along one step, or their
    /// edges with what each carries, one after another in `reads`, are read
    /// together: the waits for memory of some overlap, where reads one by one
    /// wait in turn. So are the properties of many vertices of one partition,
    /// as the partition is asked but once which there are.
    #[must_use]
    pub fn read_each(&self, reads: &[GraphRead]) -> Vec<Finding> {
        let mut found = Vec::with_capacity(reads.len());
        for run in reads.chunk_by(GraphRead::goes_with) {
            match run {
                [GraphRead::Neighbors(first), _, ..]
                    if let Some(partition) = self.held.get(first.vertex().vgp()) =>
                {
                    reads::neighbors_each(partition.view(), *first, run, &mut found);
                }
                [GraphRead::Edges(first), _, ..]
                    if let Some(partition) = self.held.get(first.vertex().vgp()) =>
                {
                    reads::edges_each(partition.view(), *first, run, &mut found);
                }
                [GraphRead::Properties(first), _, ..]
                    if let Some(partition) = self.held.get(first.vgp()) =>
                {
                    reads::properties_each(&partition.graph, run, &mut found);
                }
                _ => found.extend(run.iter().map(|read| self.read(read))),
            }
        }
        found
    }

    /// What `common` finds: each vertex once, ascending.
    ///
    /// # Errors
    ///
    /// As [`Self::neighbors`], of either vertex.
    pub fn common(&self, common: &Common) -> Result<Vec<GlobalVertexId>, Error> {
        let of = |vertex: GlobalVertexId| {
            let vgp = vertex.vgp();
            self.held.get(vgp).ok_or(Error::Unheld(vgp))
        };
        let [one, other] = common.of().map(of);
        reads::shared([one?, other?], common)
    }

    /// Where the edges of `label` lead in `direction` from each of `vertices`:
    /// what [`Neighbors`] finds of each, in one list. Those of one partition
    /// one after another are read together, as [`Self::read_each`] says.
    ///
    /// # Errors
    ///
    /// Why one of them is not read, as [`Self::neighbors`] says.
    pub fn fans(
        &self,
        vertices: &[GlobalVertexId],
        label: EdgeLabel,
        direction: Direction,
    ) -> Result<Fans, Refusal> {
        let mut fans = Fans::of(vertices.len());
        for run in vertices.chunk_by(|one, other| one.vgp() == other.vgp()) {
            let Some(vgp) = run.first().map(|vertex| vertex.vgp()) else {
                continue;
            };
            let partition = self.held.get(vgp).ok_or(Error::Unheld(vgp))?;
            reads::fans_in(partition.view(), run, (label, direction), &mut fans)?;
        }
        Ok(fans)
    }

    /// How many edges of `label` go in `direction` from each of `vertices`:
    /// what [`GraphRead::Degree`] finds of each, read as by [`Self::fans`].
    ///
    /// # Errors
    ///
    /// As [`Self::fans`].
    pub fn degrees(
        &self,
        vertices: &[GlobalVertexId],
        label: EdgeLabel,
        direction: Direction,
    ) -> Result<Vec<u32>, Refusal> {
        let mut degrees = Vec::with_capacity(vertices.len());
        for run in vertices.chunk_by(|one, other| one.vgp() == other.vgp()) {
            let Some(vgp) = run.first().map(|vertex| vertex.vgp()) else {
                continue;
            };
            let partition = self.held.get(vgp).ok_or(Error::Unheld(vgp))?;
            for vertex in run {
                is_vertex(&partition.graph, *vertex)?;
                degrees.push(partition.graph.degree(vertex.node(), label, direction));
            }
        }
        Ok(degrees)
    }

    /// The first vertices `roster` asks for that `keeps` holds of, ascending.
    pub(crate) fn list(
        &self,
        roster: &Roster,
        keeps: impl Fn(GlobalVertexId) -> bool,
    ) -> Vec<GlobalVertexId> {
        let mut listed = Vec::new();
        for (vgp, partition) in self.held.range(&roster.partitions()) {
            if listed.len() >= roster.most() {
                break;
            }
            reads::list_in(&partition.graph, vgp, roster, &keeps, &mut listed);
        }
        listed
    }

    /// The vertices with `label` that `keeps` holds of, ascending, but for
    /// those that have a value that one of `bounds` rules out.
    pub(crate) fn sifted(
        &self,
        label: NodeLabel,
        bounds: &[Bounds],
        keeps: impl Fn(GlobalVertexId) -> bool,
    ) -> Vec<GlobalVertexId> {
        let mut listed = Vec::new();
        for (vgp, partition) in self.held.iter() {
            sifted::sifted_in(&partition.graph, (vgp, label), bounds, &keeps, &mut listed);
        }
        listed
    }

    /// How many vertices `roster` asks for, however many it wants at most, in
    /// all of its partitions.
    pub(crate) fn count(&self, roster: &Roster) -> u64 {
        let held = self.held.range(&roster.partitions());
        let counts = held.map(|(_, partition)| reads::count_in(&partition.graph, roster.label()));
        counts.fold(0, u64::saturating_add)
    }

    /// Whether `vertex` is there and carries `label`, if one is asked for.
    #[must_use]
    pub fn carries(&self, vertex: GlobalVertexId, label: Option<NodeLabel>) -> bool {
        self.node_labels(vertex)
            .is_ok_and(|labels| label.is_none_or(|label| labels.contains(&label)))
    }

    /// The ghost of the vertex `read` names in another partition than the one
    /// it reads.
    pub(crate) fn ghost(&self, read: &GraphRead) -> Ghost {
        let GraphRead::Between(ends) = read else {
            return Ghost::Absent;
        };
        self.held
            .get(read.vgp())
            .and_then(|partition| partition.ghosts.node(ends.to()))
            .map_or(Ghost::Absent, Ghost::Node)
    }

    /// The graph of `vertex`'s partition.
    fn graph_of(&self, vertex: GlobalVertexId) -> Result<&Graph<M>, Error> {
        let vgp = vertex.vgp();
        self.graph(vgp).ok_or(Error::Unheld(vgp))
    }

    /// The graph of `vertex`'s partition, and its ghosts.
    fn view_of(&self, vertex: GlobalVertexId) -> Result<View<'_, M>, Error> {
        let vgp = vertex.vgp();
        let partition = self.held.get(vgp).ok_or(Error::Unheld(vgp))?;
        Ok(partition.view())
    }

    fn add_node(&mut self, vgp: Vgp, labels: &[NodeLabel]) -> Result<GlobalVertexId, Error> {
        if labels.contains(&GHOST) {
            return Err(Error::ReservedLabel);
        }
        let partition = self.partition(vgp)?;
        let graph = |source| Error::Graph { vgp, source };
        let node = partition.graph.add_node().map_err(graph)?;
        for &label in labels {
            if let Err(source) = partition.graph.add_node_label(node, label) {
                // A node with no edges is taken away at once.
                partition.graph.remove_node(node).unwrap_or_default();
                return Err(graph(source));
            }
        }
        Ok(GlobalVertexId::new(vgp, node))
    }

    /// Whether `intent` can be carried out: its vertices are there, and
    /// the edge, if it removes one, or none like it, if it is to add the
    /// only one.
    ///
    /// # Errors
    ///
    /// Why it cannot: as [`Self::carry_out`] would say, or
    /// [`Error::Absent`] when there is no edge to remove and
    /// [`Error::Present`] when there is one like the one to add.
    pub fn check(&self, intent: &EdgeIntent) -> Result<(), Error> {
        self.check_alike(std::slice::from_ref(intent))
    }

    /// Checks that the vertices of `intent` are there, and that an edge may
    /// carry what it adds one with.
    fn check_vertices(&self, intent: &EdgeIntent) -> Result<(), Error> {
        for vertex in intent.vertices() {
            let vgp = vertex.vgp();
            // A partition not held yet is one with no vertex.
            let partition = self.held.get(vgp).ok_or(Error::Graph {
                vgp,
                source: lara_graph::Error::UnknownNode,
            })?;
            partition.takes(vgp, vertex, intent)?;
        }
        Ok(())
    }

    /// Checks each of `alike`, of the same ends and label, the removals
    /// first, as [`Self::check`] does, once those before it are carried out.
    fn check_alike(&self, alike: &[EdgeIntent]) -> Result<(), Error> {
        alike
            .iter()
            .try_for_each(|intent| self.check_vertices(intent))?;
        let bound = alike.iter().find(|intent| intent.goes_by_edges());
        for (intent, vgp) in bound
            .into_iter()
            .flat_map(|of| of.vgps().map(move |vgp| (of, vgp)))
        {
            let partition = self.held.get(vgp).ok_or(Error::Unheld(vgp))?;
            let carried = Carried::from_iter(partition.values(vgp, intent.ends()));
            let undergone = carried.undergo(alike.iter().map(EdgeIntent::act));
            undergone.map_err(|unfit| match unfit {
                Unfit::Absent => Error::Absent,
                Unfit::Present => Error::Present,
            })?;
        }
        Ok(())
    }

    /// Whether every read `part` tells of finds the same here still.
    #[must_use]
    pub fn bears_out(&self, part: &EdgeIntents) -> bool {
        part.is_borne_out(|read| self.read(read), |roster| self.list(roster, |_| true))
    }

    /// Checks that the edge `intent` adds has room at both its ends, in
    /// each partition of it held here, beside every edge that `others` add
    /// before it or after, whatever is removed in between, and that those
    /// of its label among them there carry values of its type, or none if
    /// it does not either. One that removes an edge needs none.
    ///
    /// Only its ends are looked at: a node runs out of room for labels and
    /// for edges of one label, while a partition's node ids and pages are
    /// as many as a `u32` counts, more than its memory holds.
    ///
    /// # Errors
    ///
    /// [`Error::Unheld`] for a partition not held here, and
    /// [`Error::Graph`] with what the graph might say once an end is full.
    pub fn check_room(&self, intent: &EdgeIntent, others: &[&EdgeIntent]) -> Result<(), Error> {
        let ends = intent.ends();
        let is_near = |other: &&&EdgeIntent| {
            let other = other.ends();
            let near = [other.from(), other.to()];
            other.label() == ends.label()
                || near.contains(&ends.from())
                || near.contains(&ends.to())
        };
        let near = others.iter().filter(is_near).copied();
        self.check_endings(&Endings::of([intent], near))
    }

    /// Checks that the vertices of `endings` are there, and that their edges
    /// may carry what they do, as [`Self::check`] does of one.
    fn check_ends(&self, endings: &Endings) -> Result<(), Error> {
        for at in endings.by_vertex().filter(|at| at.is_owned()) {
            let vgp = at.vgp();
            // A partition not held yet is one with no vertex.
            let partition = self.held.get(vgp).ok_or(Error::Graph {
                vgp,
                source: lara_graph::Error::UnknownNode,
            })?;
            partition.vertex(at.vertex())?;
        }
        Ok(())
    }

    /// Checks that `endings` have room, as [`Self::check_room`] does.
    fn check_endings(&self, endings: &Endings) -> Result<(), Error> {
        for carried in endings.carried() {
            let graph = |vgp| move |source| Error::Graph { vgp, source };
            let (vgp, label, of) =
                carried.map_err(|vgp| graph(vgp)(lara_graph::Error::WrongKind))?;
            let partition = self.held.get(vgp).ok_or(Error::Unheld(vgp))?;
            edges::check_type(&partition.graph, label, of).map_err(graph(vgp))?;
        }
        for at in endings.by_vertex() {
            let vgp = at.vgp();
            let partition = self.held.get(vgp).ok_or(Error::Unheld(vgp))?;
            at.check(&partition.graph, partition.node(vgp, at.vertex()))
                .map_err(|source| Error::Graph { vgp, source })?;
        }
        Ok(())
    }

    /// Adds the edge of `intent`, which carries `value`, at each of its ends
    /// held here: once, where both are in one partition.
    fn link(&mut self, intent: &EdgeIntent, value: Option<&EdgeValue>) -> Result<Effect, Error> {
        let mut linked = Vec::new();
        let ends = intent.ends();
        let failed = intent.vgps().try_for_each(|vgp| {
            self.partition(vgp)?.link(vgp, ends, value)?;
            linked.push(vgp);
            Ok(())
        });
        if failed.is_err() {
            // An end that fails takes back the one before it.
            for vgp in linked {
                let _: Removed = self.partition(vgp)?.unlink(vgp, ends, &[value.copied()]);
            }
        }
        failed.map(|()| Effect::from(Applied::Linked))
    }

    /// Removes an edge like that of `intent` for each of `picks`, the one it
    /// says of those the picks before it leave, in each partition of its ends
    /// held here: what each did. Both ends have the same edges, as one change
    /// makes one at each and one takes it away, so that both take the same.
    fn unlink(&mut self, intent: &EdgeIntent, picks: &[Pick]) -> Result<Vec<Effect>, Error> {
        let ends = intent.ends();
        let mut effects = vec![Effect::absent(); picks.len()];
        for vgp in intent.vgps() {
            let partition = self.partition(vgp)?;
            // What they carry is read once for all of them.
            let mut carried = Carried::from_iter(partition.values(vgp, ends));
            let taken: Vec<_> = picks.iter().map(|pick| carried.take(*pick).ok()).collect();
            let gone: Vec<_> = taken.iter().copied().flatten().collect();
            let removed = partition.unlink(vgp, ends, &gone);
            let found = effects.iter_mut().zip(taken);
            for (effect, took) in found.filter_map(|(effect, took)| Some((effect, took?))) {
                *effect = Effect {
                    applied: Applied::Unlinked(removed),
                    took,
                    vanished: None,
                };
            }
        }
        Ok(effects)
    }

    /// The removal of `vertex`, whose edges may lead anywhere.
    ///
    /// # Errors
    ///
    /// [`Error::Crowded`] when it has more edges than [`MOST_EDGES`], and
    /// otherwise as [`Self::neighbors`].
    pub fn removal_of(&self, vertex: GlobalVertexId) -> Result<Removal, Error> {
        let view = self.view_of(vertex)?;
        let graph = view.graph();
        is_vertex(graph, vertex)?;
        let kinds = edges::kinds(graph, vertex.node());
        let edges = kinds.iter().fold(0_u32, |edges, (label, direction)| {
            edges.saturating_add(graph.degree(vertex.node(), *label, *direction))
        });
        if edges > MOST_EDGES {
            return Err(Error::Crowded(vertex));
        }
        let mut reach = BTreeSet::new();
        for (label, direction) in kinds {
            for node in &graph.neighbors_directed(vertex.node(), label, direction) {
                let _new: bool = reach.insert(view.vertex(vertex.vgp(), node)?.vgp());
            }
        }
        Ok(Removal::new(vertex, reach))
    }

    /// Whether `removal` can be carried out: in the partition of its vertex,
    /// the vertex is there, and every partition its edges lead to is one of
    /// the removal's. Other partitions cannot tell.
    ///
    /// # Errors
    ///
    /// [`Error::Scattered`] when it leaves a partition out, and otherwise
    /// as [`Self::removal_of`].
    pub fn check_removal(&self, removal: &Removal) -> Result<(), Error> {
        let vertex = removal.vertex();
        if !removal.vgps().any(|vgp| vgp == vertex.vgp()) {
            return Ok(());
        }
        // A partition not held yet is one with no vertex.
        if !self.held.has(vertex.vgp()) {
            return Err(Error::Graph {
                vgp: vertex.vgp(),
                source: lara_graph::Error::UnknownNode,
            });
        }
        let there = self.removal_of(vertex)?;
        if there.vgps().all(|vgp| removal.reaches(vgp)) {
            Ok(())
        } else {
            Err(Error::Scattered(vertex))
        }
    }

    /// Removes the vertex of `removal` from the partitions of it held here:
    /// its node, or its ghost, and every edge at it.
    ///
    /// # Errors
    ///
    /// As [`Self::check_removal`], before anything changes, and
    /// [`Error::Graph`] when a graph is damaged. None after
    /// [`Self::check_removal`] let it pass, as long as nothing that is [in
    /// its way](crate::EdgeIntents::contends) was carried out since.
    pub fn remove(&mut self, removal: &Removal) -> Result<Effect, Error> {
        self.check_removal(removal)?;
        let vertex = removal.vertex();
        let mut gone = Vanished::default();
        for vgp in removal.vgps() {
            // One not held yet has no ghost.
            if let Some(partition) = self.held.get_mut(vgp)
                && let Some(node) = partition.node(vgp, vertex)
            {
                gone.add(vgp, partition.remove(vgp, vertex, node)?);
            }
        }
        Ok(Effect {
            applied: Applied::Removed,
            took: None,
            vanished: Some(Box::new(gone)),
        })
    }

    /// The bytes `vgp`'s memory grew to, none when it is not held: the same
    /// on every replica, whichever of its pages it keeps.
    fn grown(&self, vgp: Vgp) -> u64 {
        self.graph(vgp).map_or(0, reads::grown)
    }

    fn partition(&mut self, vgp: Vgp) -> Result<&mut Partition<M>, Error> {
        self.held.get_mut(vgp).ok_or(Error::Unheld(vgp))
    }
}

/// The vertices at the other end of `vertex`'s edges of `label` in
/// `direction`, in `view`, its partition's: what
/// [`Partitions::neighbors`] reads.
fn neighbors_in<M: Memory>(
    view: View<'_, M>,
    vertex: GlobalVertexId,
    label: EdgeLabel,
    direction: Direction,
) -> Result<Vec<GlobalVertexId>, Error> {
    is_vertex(view.graph(), vertex)?;
    let nodes = view
        .graph()
        .neighbors_directed(vertex.node(), label, direction);
    view.vertices(vertex.vgp(), nodes.len(), nodes.iter())
}

/// Checks that `vertex` is a vertex of `graph`, its partition's: not a
/// ghost, nor one removed.
fn is_vertex<M: Memory>(graph: &Graph<M>, vertex: GlobalVertexId) -> Result<(), Error> {
    let of = |source| Error::Graph {
        vgp: vertex.vgp(),
        source,
    };
    match LowLevel::new(graph).node_state(vertex.node()).map_err(of)? {
        NodeState::Live => {}
        NodeState::Deleting => return Err(of(lara_graph::Error::Deleting)),
        NodeState::Deleted => return Err(of(lara_graph::Error::Deleted)),
    }
    if graph.has_node_label(vertex.node(), GHOST).map_err(of)? {
        Err(Error::Ghost(vertex))
    } else {
        Ok(())
    }
}

impl<M: Memory> Partition<M> {
    /// Its graph, to read, with its ghosts.
    const fn view(&self) -> View<'_, M> {
        View::kept(&self.graph, &self.ghosts)
    }

    /// Checks that `vertex` is a vertex of this partition, not a ghost.
    fn vertex(&self, vertex: GlobalVertexId) -> Result<(), Error> {
        is_vertex(&self.graph, vertex)
    }

    /// Checks that `vertex` is a vertex of this partition, `vgp`, and that an
    /// edge may carry what `intent` adds one with.
    fn takes(&self, vgp: Vgp, vertex: GlobalVertexId, intent: &EdgeIntent) -> Result<(), Error> {
        self.vertex(vertex)?;
        let Act::Link(value, _) = intent.act() else {
            return Ok(());
        };
        edges::check_value(&self.graph, intent.ends().label(), value.as_ref())
            .map_err(|source| Error::Graph { vgp, source })
    }

    /// The ghost of `vertex` in this partition, `vgp`, made if it has none.
    fn ghost(&mut self, vgp: Vgp, vertex: GlobalVertexId) -> Result<NodeId, Error> {
        if let Some(node) = self.ghosts.node(vertex) {
            return Ok(node);
        }
        let graph = |source| Error::Graph { vgp, source };
        let node = self.graph.add_node().map_err(graph)?;
        let _: bool = self.graph.add_node_label(node, GHOST).map_err(graph)?;
        self.graph
            .set_property(node, STANDS_FOR, vertex.to_bits())
            .map_err(graph)?;
        self.ghosts.insert(vertex, node);
        Ok(node)
    }

    /// The node that is or stands for `vertex` in this partition, `vgp`,
    /// if one does.
    fn node(&self, vgp: Vgp, vertex: GlobalVertexId) -> Option<NodeId> {
        if vertex.vgp() == vgp {
            Some(vertex.node())
        } else {
            self.ghosts.node(vertex)
        }
    }

    /// The nodes of this partition, `vgp`, that an edge `ends` joins, if it
    /// has both.
    fn joined(&self, vgp: Vgp, ends: Ends) -> Option<Joined> {
        let from = self.node(vgp, ends.from())?;
        let to = self.node(vgp, ends.to())?;
        Some(Joined::new(from, ends.label(), to))
    }

    /// What each edge `ends` of this partition, `vgp`, carries, the least
    /// first.
    fn values(&self, vgp: Vgp, ends: Ends) -> Vec<Option<EdgeValue>> {
        self.joined(vgp, ends)
            .map(|joined| edges::values(&self.graph, joined))
            .unwrap_or_default()
    }

    /// The end of `ends` that is a vertex of another partition than this
    /// one, `vgp`, if one is.
    fn far(vgp: Vgp, ends: Ends) -> Option<GlobalVertexId> {
        [ends.from(), ends.to()]
            .into_iter()
            .find(|vertex| vertex.vgp() != vgp)
    }

    /// Adds an edge `ends` that carries `value` in this partition, `vgp`,
    /// with the ghost of an end in another; when it fails, a ghost it made
    /// is taken back.
    fn link(&mut self, vgp: Vgp, ends: Ends, value: Option<&EdgeValue>) -> Result<(), Error> {
        let far = Self::far(vgp, ends)
            .map(|vertex| Ok((vertex, self.ghost(vgp, vertex)?)))
            .transpose()?;
        let node = |vertex: GlobalVertexId| match far {
            Some((other, ghost)) if other == vertex => ghost,
            _ => vertex.node(),
        };
        let joined = Joined::new(node(ends.from()), ends.label(), node(ends.to()));
        let linked = edges::add(&mut self.graph, joined, value)
            .map_err(|source| Error::Graph { vgp, source });
        if let (Err(_), Some((vertex, ghost))) = (&linked, far) {
            self.forget_quietly(vgp, vertex, ghost);
        }
        linked
    }

    /// Adds the edge of each of `links`, with their places, in this partition,
    /// `vgp`, as [`Self::link`] does one: those that failed.
    fn link_all<'a>(
        &mut self,
        vgp: Vgp,
        links: &[(usize, &'a EdgeIntent)],
    ) -> Vec<(usize, &'a EdgeIntent)> {
        let mut failed = Vec::new();
        let (mut kept, mut edges) = (Vec::new(), Vec::with_capacity(links.len()));
        // Those that leave one vertex of another partition come one after
        // another.
        let mut last = None;
        for &(place, link) in links {
            if let Some((joined, value)) = self.joining(vgp, link, &mut last) {
                kept.push((place, link));
                edges.push((joined, value));
            } else {
                failed.push((place, link));
            }
        }
        let refused = edges::add_all(&mut self.graph, &edges);
        failed.extend(refused.into_iter().filter_map(|at| kept.get(at)));
        let far = failed
            .iter()
            .filter_map(|(_, link)| Self::far(vgp, link.ends()));
        for vertex in far {
            if let Some(ghost) = self.node(vgp, vertex) {
                self.forget_quietly(vgp, vertex, ghost);
            }
        }
        failed
    }

    /// The nodes that the edge of `link` is to join in this partition, `vgp`,
    /// and what it carries, unless there is no room for a ghost of its end in
    /// another. `last` is the last such end, with its ghost.
    fn joining(
        &mut self,
        vgp: Vgp,
        link: &EdgeIntent,
        last: &mut Option<(GlobalVertexId, NodeId)>,
    ) -> Option<(Joined, Option<EdgeValue>)> {
        let Act::Link(value, _) = link.act() else {
            return None;
        };
        let ends = link.ends();
        let far = Self::far(vgp, ends);
        if last.map(|(vertex, _)| vertex) != far {
            *last = far.and_then(|vertex| Some((vertex, self.ghost(vgp, vertex).ok()?)));
        }
        let node = |vertex: GlobalVertexId| {
            let ghost = last.filter(|(other, _)| *other == vertex);
            let own = (vertex.vgp() == vgp).then(|| vertex.node());
            ghost.map(|(_, ghost)| ghost).or(own)
        };
        let joined = Joined::new(node(ends.from())?, ends.label(), node(ends.to())?);
        Some((joined, value))
    }

    /// Removes one edge `ends` for each of `values`, that carries it, in this
    /// partition, `vgp`, and the ghost of an end in another with its last
    /// edge: whether each was there.
    fn unlink(&mut self, vgp: Vgp, ends: Ends, values: &[Option<EdgeValue>]) -> Removed {
        let gone = self
            .joined(vgp, ends)
            .is_some_and(|joined| edges::remove(&mut self.graph, joined, values));
        if !gone {
            return Removed::Absent;
        }
        if let Some(vertex) = Self::far(vgp, ends)
            && let Some(ghost) = self.node(vgp, vertex)
        {
            // The edge is gone whether or not its ghost goes too.
            self.forget_quietly(vgp, vertex, ghost);
        }
        Removed::Gone
    }

    /// Takes away `ghost`, which stands for `vertex`, if a change left it
    /// with no edges; if that fails, it stays, bare, for the next edge to
    /// `vertex`.
    fn forget_quietly(&mut self, vgp: Vgp, vertex: GlobalVertexId, ghost: NodeId) {
        self.forget_if_bare(vgp, vertex, ghost).unwrap_or_default();
    }

    /// Takes away `ghost`, which stands for `vertex`, once it has no edges.
    fn forget_if_bare(
        &mut self,
        vgp: Vgp,
        vertex: GlobalVertexId,
        ghost: NodeId,
    ) -> Result<(), Error> {
        let bare = [Direction::Outgoing, Direction::Incoming]
            .into_iter()
            .all(|direction| self.graph.edge_labels(ghost, direction).is_empty());
        if bare {
            self.graph
                .remove_node(ghost)
                .map_err(|source| Error::Graph { vgp, source })?;
            self.ghosts.remove(vertex);
        }
        Ok(())
    }

    /// Removes `node`, which is or stands for `vertex` in this partition,
    /// `vgp`, with every edge at it, and the ghosts that leaves with none:
    /// what the vertices here lost.
    fn remove(
        &mut self,
        vgp: Vgp,
        vertex: GlobalVertexId,
        node: NodeId,
    ) -> Result<Vec<(GlobalVertexId, Lost)>, Error> {
        let sides = self.sides(vgp, node)?;
        let mut lost = Vec::new();
        for side in &sides {
            let (other, mirrored) = side.mirrored(vertex);
            // A loop is at its one vertex twice as it is.
            if other.vgp() == vgp && other != vertex {
                lost.push((other, Lost::Edge(mirrored)));
            }
        }
        if vertex.vgp() == vgp {
            lost.extend(sides.iter().map(|side| (vertex, Lost::Edge(*side))));
            let own = contents::all(&self.graph, vertex)?.into_iter();
            lost.extend(own.map(|its| (vertex, its)));
        }
        self.graph
            .remove_node(node)
            .map_err(|source| Error::Graph { vgp, source })?;
        self.ghosts.remove(vertex);
        for other in sides.iter().map(Side::other) {
            if other.vgp() != vgp
                && let Some(ghost) = self.node(vgp, other)
            {
                self.forget_quietly(vgp, other, ghost);
            }
        }
        Ok(lost)
    }

    /// Every edge at `node` of this partition, `vgp`, as the node sees it.
    fn sides(&self, vgp: Vgp, node: NodeId) -> Result<Vec<Side>, Error> {
        let mut sides = Vec::new();
        for (label, direction) in edges::kinds(&self.graph, node) {
            let side = |other, value| {
                let other = self.view().vertex(vgp, other)?;
                Ok(Side::new(label, direction, other).carrying(value))
            };
            sides.extend(edges::directed(&self.graph, node, label, direction, side)?);
        }
        Ok(sides)
    }
}
