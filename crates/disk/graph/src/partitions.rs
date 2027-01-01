//! The partitions a shard holds, and how a change and a read reach them.

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::ops::RangeInclusive;

use lara_graph::memory::Memory;
use lara_graph::{Direction, EdgeLabel, Graph, NodeId, NodeLabel, Property};

pub(crate) mod apart;
pub(crate) mod chunks;
pub(crate) mod draft;
pub(crate) mod memory;
pub(crate) mod reads;
pub(crate) mod removal;
mod room;
pub(crate) mod sheet;
mod sifted;
#[cfg(feature = "replica")]
pub(crate) mod stored;
pub(crate) mod tract;
mod tracts;

use crate::change::Change;
use crate::change::intents::EdgeIntents;
use crate::change::row::Row;
use crate::found::{Fans, Finding, Found};
use crate::id::{Ends, GlobalVertexId, Tract, Vgp};
use crate::intent::{Act, Carried, EdgeIntent, Pick, Unfit};
use crate::partitions::chunks::{Arriving, Assembly};
use crate::partitions::memory::SharedMemory;
use crate::partitions::reads::Allowance;
use crate::partitions::removal::Vanished;
use crate::partitions::room::{Endings, Seat};
use crate::partitions::sheet::Sheet;
use crate::partitions::tract::TractGraph;
use crate::partitions::tract::afresh::{self, Writing};
use crate::partitions::tract::contents::{self, Own};
use crate::partitions::tract::edges;
use crate::partitions::tract::names::View;
use crate::partitions::tract::trial::{Being, Trial};
use crate::partitions::tracts::Tracts;
use crate::read::Roster;
use crate::read::{Common, GraphRead, Neighbors};
use crate::refusal::Refusal;
use crate::removal::{MOST_EDGES, Removal};
use crate::value::{AnyProperty, Bounds, EdgeValue, PropertyValue};

/// The label of a ghost: a node that stands in a graph for a vertex of
/// another, so that an edge between the two is an edge inside each. Vertices
/// never carry it.
pub const GHOST: NodeLabel = NodeLabel::new(u16::MAX);

/// What a node is or stands for: the vertex, as [`GlobalVertexId::to_bits`].
/// The properties of vertices are kept past it ([`contents`]). It is the
/// first, as a graph looks at every property up to the last it has declared
/// when a node goes, and ghosts come and go with edges.
const STANDS_FOR: Property<u64> = Property::new(0);

/// Where no vertex is added.
const NONE_ADDED: BTreeSet<GlobalVertexId> = BTreeSet::new();

/// The partitions a shard holds, on memory `M`: those that lie together in
/// one graph, a [`Tract`] of them.
///
/// Which node a vertex is, its graph says itself. An edge between vertices of
/// two graphs is a ghost and an edge in each: from the vertex to the ghost of
/// the other end where it leaves, and from the ghost of the first end to the
/// vertex where it enters. Beside each graph is kept which node is which
/// vertex; it is read back from the graph when that is taken
/// ([`Self::take`]), so a graph's bytes are all it is.
///
/// A change that fails takes back what it made of itself, so it leaves
/// the partitions as they were; at most a ghost it made may stay behind,
/// bare, when taking it back fails too.
///
/// Two of them are equal when they hold the same partitions with the same
/// bytes: replicas that applied the same changes in the same order.
#[derive(Debug, Clone)]
pub struct Partitions<M: Memory = SharedMemory> {
    held: Tracts<M>,
    /// The memory of a tract part way in from its chunks, if any.
    incoming: Assembly,
    /// The memories in from their chunks of a tract that is not whole yet.
    gathered: BTreeMap<Sheet, SharedMemory>,
    /// The tracts on their way in from another shard.
    arriving: Arriving,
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
    /// The node is a ghost, not a vertex: it stands for one of a partition
    /// kept elsewhere, or keeps a number for one that is promised.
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
    /// The edges that are asked for take more memory than is read at once.
    #[error("the edges are too many to be read at once")]
    TooMuch,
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
            Error::TooMuch => Self::TooMuch,
            Error::Graph { vgp, source } => Self::Failed {
                vgp,
                failure: source.into(),
            },
        }
    }
}

impl<M: Memory + PartialEq> PartialEq for Partitions<M> {
    fn eq(&self, other: &Self) -> bool {
        self.arriving == other.arriving && self.held == other.held
    }
}

impl<M: Memory + Eq> Eq for Partitions<M> {}

impl<M: Memory + Default + Clone> Partitions<M> {
    /// Holds the graph that `vgp` is in, or, if none is held, an empty one for
    /// it and the partitions around it that are the shard's ([`Self::cover`])
    /// and in no other.
    ///
    /// # Errors
    ///
    /// [`Error::Graph`] when its memory cannot grow to hold an empty graph.
    pub fn hold(&mut self, vgp: Vgp) -> Result<(), Error> {
        if self.held.get(vgp).is_some() {
            return Ok(());
        }
        let tract = self.held.around(vgp);
        self.take(tract, afresh::empty(tract)?)
    }

    /// Applies `change`, first holding, empty, a graph for each partition it
    /// names that is in none yet: the caller decides which partitions are its own.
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

    /// All that it has at `vertex` but its edges: `None` when there is no such
    /// vertex here.
    #[must_use]
    pub fn row(&self, vertex: GlobalVertexId) -> Option<Row> {
        let Found::Labels(labels) = self.read(&GraphRead::Labels(vertex)).ok()? else {
            return None;
        };
        let Found::Properties(values) = self.read(&GraphRead::Properties(vertex)).ok()? else {
            return None;
        };
        Some(Row::new(vertex, labels, values))
    }

    /// Applies `change` as [`Self::apply`] does, and says what it did in
    /// full.
    ///
    /// # Errors
    ///
    /// As [`Self::apply`].
    pub fn make(&mut self, change: &Change) -> Result<Effect, Error> {
        contents::check_reserved(change.property())?;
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
            Change::SetProperty { .. }
            | Change::RemoveProperty { .. }
            | Change::AddNodeLabel { .. }
            | Change::RemoveNodeLabel { .. } => {
                let Some((vertex, own)) = Own::of(change) else {
                    return Ok(Effect::absent());
                };
                self.own(vertex, own)
            }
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
        let added: BTreeSet<_> = part.additions().collect();
        let goes_again = |removal: &Removal| added.contains(&removal.vertex());
        if added.is_empty() || self.has_room_for(part) && !part.removals().any(goes_again) {
            return self.check_beside(part, promised, &added);
        }
        // The rest may be of the vertices added.
        let with_them = self.with_added(part)?;
        with_them.check_beside(part, promised, &NONE_ADDED)
    }

    /// A copy, which shares the pages it does not write, with the vertices
    /// that `part` adds.
    fn with_added(&self, part: &EdgeIntents) -> Result<Self, Error>
    where
        M: Clone,
    {
        let mut copy = self.clone();
        copy.reserve(part.additions())?;
        for vertex in part.additions() {
            let _added = copy.fill(vertex)?;
        }
        Ok(copy)
    }

    /// Whether the vertices `part` adds would be numbered as it says, were
    /// they added now.
    #[must_use]
    pub fn numbers(&self, part: &EdgeIntents) -> bool {
        let mut next: BTreeMap<Vgp, u32> = BTreeMap::new();
        part.additions().all(|vertex| {
            let vgp = vertex.vgp();
            let numbered = || self.held.get(vgp).map_or(0, |held| held.names().next(vgp));
            let next = next.entry(vgp).or_insert_with(numbered);
            let is_next = vertex.node() == NodeId::new(*next);
            *next = next.saturating_add(1);
            is_next
        })
    }

    /// Whether the vertices `part` adds are the next ([`Self::numbers`]) of
    /// partitions held, whose graphs have nodes left for them all.
    fn has_room_for(&self, part: &EdgeIntents) -> bool {
        // Each may take one that says which is next, too.
        let nodes = part.additions().count().saturating_mul(2);
        let room = |held: &TractGraph<M>| {
            let all = held.graph().node_count().saturating_add(nodes);
            u32::try_from(all).is_ok_and(|all| all < u32::MAX)
        };
        let mut vgps = part.additions().map(GlobalVertexId::vgp);
        vgps.all(|vgp| self.held.get(vgp).is_some_and(room)) && self.numbers(part)
    }

    /// Keeps the numbers of `added`, which are the next ([`Self::numbers`]).
    fn reserve(&mut self, added: impl IntoIterator<Item = GlobalVertexId>) -> Result<(), Error> {
        added.into_iter().try_for_each(|vertex| {
            let vgp = vertex.vgp();
            self.holding([vgp], |held| held.at(vgp)?.reserve(vgp))
        })
    }

    /// As [`Self::reserve`], where there is room for them
    /// ([`Self::has_room_for`]).
    fn keep(&mut self, added: Vec<GlobalVertexId>) {
        self.reserve(added).unwrap_or_default();
    }

    /// Makes `vertex`, whose number is kept since its part was prepared
    /// ([`Draft::reserve`](crate::Draft::reserve)), one with nothing of its
    /// own yet.
    ///
    /// # Errors
    ///
    /// [`Error::Unheld`] and [`Error::Graph`] when no number is kept for it.
    pub fn fill(&mut self, vertex: GlobalVertexId) -> Result<Effect, Error> {
        self.at(vertex.vgp())?.fill(vertex)?;
        Ok(Applied::Added(vertex).into())
    }

    /// Gives up the number kept for `vertex`: its part aborted.
    ///
    /// # Errors
    ///
    /// As [`Self::fill`].
    pub fn give_up(&mut self, vertex: GlobalVertexId) -> Result<(), Error> {
        self.at(vertex.vgp())?.give_up(vertex)
    }

    /// Whether what `part` does to the vertices there are can be done, as
    /// [`Self::check_part`] says, and to those `added`, which it adds.
    fn check_beside<'part>(
        &self,
        part: &'part EdgeIntents,
        promised: impl IntoIterator<Item = &'part EdgeIntent>,
        added: &BTreeSet<GlobalVertexId>,
    ) -> Result<(), Error> {
        part.removals()
            .try_for_each(|removal| self.check_removal(removal))?;
        part.alike().try_for_each(|alike| {
            // What is left to add beside whatever is there needs none of it.
            let last = alike.iter().rposition(EdgeIntent::goes_by_edges);
            let bound = last.and_then(|last| alike.get(..=last));
            self.check_alike(bound.unwrap_or_default(), added)
        })?;
        let endings = Endings::of(part.iter(), promised, |of| self.homes(of));
        self.check_ends(&endings, added)?;
        self.check_endings(&endings, added)?;
        self.check_owned(part, added)
    }

    /// Whether each change of `part` to what a vertex has of its own, one there
    /// or one of those `added`, can be made, one after another.
    fn check_owned(
        &self,
        part: &EdgeIntents,
        added: &BTreeSet<GlobalVertexId>,
    ) -> Result<(), Error> {
        let mut trials = BTreeMap::new();
        for change in part.owned() {
            contents::check_reserved(change.property())?;
            let Some((vertex, own)) = Own::of(change) else {
                continue;
            };
            let held = self.held_for(vertex)?;
            let trial = trials
                .entry(held.tract().first())
                .or_insert_with(|| Trial::on(held.view()));
            let is = if added.contains(&vertex) {
                Being::Added
            } else {
                Being::There
            };
            trial.make(vertex, own, is)?;
        }
        Ok(())
    }

    /// Removes `vertex`, all of whose edges are here.
    fn remove_whole(&mut self, vertex: GlobalVertexId) -> Result<Effect, Error> {
        let removal = self.removal_of(vertex)?;
        // An edge leads to a vertex, so a partition with none is elsewhere.
        if !removal.vgps().all(|vgp| self.held.get(vgp).is_some()) {
            return Err(Error::Scattered(vertex));
        }
        self.remove(&removal)
    }

    /// Makes `change` to what `vertex` has of its own.
    fn own(&mut self, vertex: GlobalVertexId, change: Own) -> Result<Applied, Error> {
        let vgp = vertex.vgp();
        self.holding([vgp], |held| held.at(vgp)?.change(vertex, change))
    }

    /// Adds a vertex with `labels` to `vgp`.
    fn add(&mut self, vgp: Vgp, labels: &[NodeLabel]) -> Result<Applied, Error> {
        self.holding([vgp], |held| {
            held.at(vgp)?.add(vgp, labels).map(Applied::Added)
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
            held.check_vertices(intent, &NONE_ADDED)?;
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
            held.check_vertices(first, &NONE_ADDED)?;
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
    /// tract after another: the places in `links` of those a graph
    /// refused, which are at neither end.
    fn link_all(&mut self, links: &[&EdgeIntent]) -> BTreeSet<usize> {
        let mut by: BTreeMap<Vgp, Vec<(usize, &EdgeIntent)>> = BTreeMap::new();
        for (place, link) in links.iter().enumerate() {
            for vgp in self.homes(link) {
                by.entry(vgp).or_default().push((place, link));
            }
        }
        let mut refused = BTreeSet::new();
        for (vgp, mut here) in by {
            here.retain(|(place, _)| !refused.contains(place));
            let failed = match self.held.get_mut(vgp) {
                Some(tract) => tract.link_all(&here),
                None => here,
            };
            for (place, link) in failed {
                let _new: bool = refused.insert(place);
                self.take_back(link, vgp);
            }
        }
        refused
    }

    /// Takes away the edge of `link`, which failed in the tract of `vgp`,
    /// where it was added before.
    fn take_back(&mut self, link: &EdgeIntent, vgp: Vgp) {
        let Act::Link(value, _) = link.act() else {
            return;
        };
        let homes = self.homes(link).into_iter();
        for before in homes.filter(|before| *before < vgp) {
            if let Some(tract) = self.held.get_mut(before) {
                let _: Removed = tract.unlink(link.ends(), &[value]);
            }
        }
    }

    /// Makes `change`, first holding, empty, a graph for each of `vgps` that
    /// is in none yet, and no longer when it fails.
    fn holding<T>(
        &mut self,
        vgps: impl IntoIterator<Item = Vgp>,
        change: impl FnOnce(&mut Self) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let mut fresh = Vec::new();
        let held = vgps.into_iter().try_for_each(|vgp| {
            if self.held.get(vgp).is_none() {
                self.hold(vgp)?;
                fresh.push(vgp);
            }
            Ok(())
        });
        let applied = held.and_then(|()| change(self));
        if applied.is_err() {
            for vgp in fresh {
                drop(self.held.remove(vgp));
            }
        }
        applied
    }

    /// The tracts held whose graphs are written afresh since they were cut,
    /// ascending.
    pub fn writing(&self) -> impl Iterator<Item = Tract> + '_ {
        let writing = self.held.iter().filter(|held| held.is_writing());
        writing.map(TractGraph::tract)
    }

    /// Whether the graph of a tract held is written afresh.
    #[must_use]
    pub fn is_writing(&self) -> bool {
        self.writing().next().is_some()
    }

    /// Writes the graph that `vgp` is in afresh a little further, if it was
    /// cut ([`Self::cut`]) and is not whole yet: about `most` nodes and edges.
    /// Once it is, its tract goes by it alone.
    ///
    /// # Errors
    ///
    /// [`Error::Unheld`] when none is held, and [`Error::Graph`] when its
    /// graph is damaged or the fresh one has no room: neither can go on.
    pub fn write(&mut self, vgp: Vgp, most: u32) -> Result<Writing, Error> {
        self.at(vgp)?.write(most)
    }

    /// Has the partitions before `at` and those from there on be in different
    /// graphs.
    ///
    /// Where one graph had vertices of both, both sides answer and change at
    /// once as they will. They go by the graph of the whole until each has
    /// written its own: see [`Self::write`].
    ///
    /// # Errors
    ///
    /// [`Error::Graph`] when there is no room for an empty graph. Nothing
    /// changes then.
    pub fn cut(&mut self, at: Vgp) -> Result<(), Error> {
        self.held.cut(at)
    }

    /// Has the partitions `vgps` and the others be in different graphs, as
    /// [`Self::cut`] at both ends of them.
    ///
    /// # Errors
    ///
    /// As [`Self::cut`]: they may be cut at their start alone then.
    pub fn cut_out(&mut self, vgps: &RangeInclusive<Vgp>) -> Result<(), Error> {
        self.cut(*vgps.start())?;
        vgps.end().next().map_or(Ok(()), |past| self.cut(past))
    }

    /// Splits off the partitions from `at` on, which the returned
    /// partitions hold; this keeps those before it.
    ///
    /// # Errors
    ///
    /// As [`Self::cut`].
    pub fn split_off(&mut self, at: Vgp) -> Result<Self, Error> {
        self.cut(at)?;
        Ok(Self {
            held: self.held.split_off(at),
            ..Self::default()
        })
    }

    /// Lets go of the partitions `vgps`, those of a graph that has others too
    /// among them.
    ///
    /// # Errors
    ///
    /// As [`Self::cut`].
    pub fn release(&mut self, vgps: &RangeInclusive<Vgp>) -> Result<(), Error> {
        self.cut_out(vgps)?;
        let gone: Vec<_> = self.held.among(vgps).map(TractGraph::tract).collect();
        for tract in gone {
            drop(self.held.remove(tract.first()));
        }
        Ok(())
    }
}

impl<M: Memory> Default for Partitions<M> {
    fn default() -> Self {
        Self {
            held: Tracts::default(),
            incoming: Assembly::default(),
            gathered: BTreeMap::new(),
            arriving: Arriving::default(),
        }
    }
}

impl<M: Memory + Clone> Partitions<M> {
    /// Holds `tract`, whose graph is `graph`.
    ///
    /// # Errors
    ///
    /// [`Error::Held`] when one of its partitions is held already,
    /// [`Error::Graph`] when a node does not say which vertex it is.
    pub fn take(&mut self, tract: Tract, graph: Graph<M>) -> Result<(), Error> {
        self.held.insert(TractGraph::new(tract, graph)?)
    }

    /// Goes on as `left`, a copy of it that was changed since.
    fn go_on_as(&mut self, left: Self) {
        self.held = left.held;
    }

    /// Has `cover` be the partitions that are the shard's, held yet or not:
    /// a change to one in no graph makes one for it and those around it. They
    /// are all there may be until told.
    pub fn cover(&mut self, cover: Vec<Tract>) {
        self.held.cover(cover);
    }

    /// The tracts held, ascending.
    pub fn held(&self) -> impl Iterator<Item = Tract> + '_ {
        self.held.iter().map(TractGraph::tract)
    }

    /// The tract held that `vgp` is in.
    #[must_use]
    pub fn tract(&self, vgp: Vgp) -> Option<Tract> {
        self.held.get(vgp).map(TractGraph::tract)
    }

    /// The graph that `vgp` is in, to read; `None` when it is not held.
    #[must_use]
    pub fn graph(&self, vgp: Vgp) -> Option<&Graph<M>> {
        self.held.get(vgp).map(TractGraph::graph)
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
        let view = (self.view_of(vertex)?, &mut Allowance::default());
        neighbors_in(view, vertex, (label, direction))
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
        contents::check_reserved(Some(property))?;
        let view = self.view_of(vertex)?;
        contents::property_of(view.graph(), view.here(vertex)?, property)
    }

    /// `vertex`'s labels, ascending.
    ///
    /// # Errors
    ///
    /// As [`Self::neighbors`].
    pub fn node_labels(&self, vertex: GlobalVertexId) -> Result<Vec<NodeLabel>, Error> {
        let view = self.view_of(vertex)?;
        contents::node_labels(view.graph(), view.here(vertex)?)
    }

    /// What each edge `ends` carries, the least first; none when there is no
    /// such edge.
    ///
    /// # Errors
    ///
    /// As [`Self::neighbors`], of the vertex the edges leave.
    pub fn edges_between(&self, ends: Ends) -> Result<Vec<Option<EdgeValue>>, Error> {
        let from = ends.from();
        let held = self.held.get(from.vgp());
        let held = held.ok_or_else(|| Error::Unheld(from.vgp()))?;
        let _here = held.view().here(from)?;
        Ok(held.values(ends))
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
        reads::edges_in((self.view_of(vertex)?, &mut Allowance::default()), &edges)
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
        reads::degree_in(self.view_of(vertex)?, &edges)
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
        self.read_within(read, &mut Allowance::default())
    }

    /// As [`Self::read`], of no more edges than `left` allows.
    fn read_within(&self, read: &GraphRead, left: &mut Allowance) -> Finding {
        reads::read_in(self.view(read.vgp())?, read, left).map_err(Refusal::from)
    }

    /// Runs each of `reads`: what [`Self::read`] finds of each, in their
    /// order. Once the edges of some are too many to be read at once, the
    /// reads of edges after them are refused as well.
    ///
    /// Neighbors of many vertices of one tract along one step, or their
    /// edges with what each carries, one after another in `reads`, are read
    /// together: the waits for memory of some overlap, where reads one by one
    /// wait in turn. So are the properties of many vertices of one tract,
    /// as its graph is asked but once which there are.
    #[must_use]
    pub fn read_each(&self, reads: &[GraphRead]) -> Vec<Finding> {
        self.each_within(reads, &mut Allowance::default())
    }

    /// As [`Self::read_each`], of no more edges than `left` allows.
    fn each_within(&self, reads: &[GraphRead], left: &mut Allowance) -> Vec<Finding> {
        let mut found = Vec::with_capacity(reads.len());
        let mut held = None;
        let together = |one: &GraphRead, next: &GraphRead| {
            one.goes_with(next) && self.is_same(&mut held, one.vgp(), next.vgp())
        };
        for run in reads.chunk_by(together) {
            match run {
                [GraphRead::Neighbors(first), _, ..]
                    if let Ok(view) = self.view(first.vertex().vgp()) =>
                {
                    reads::neighbors_each((view, left), *first, run, &mut found);
                }
                [GraphRead::Edges(first), _, ..]
                    if let Ok(view) = self.view(first.vertex().vgp()) =>
                {
                    reads::edges_each((view, left), *first, run, &mut found);
                }
                [GraphRead::Properties(first), _, ..] if let Ok(view) = self.view(first.vgp()) => {
                    reads::properties_each(view, run, &mut found);
                }
                _ => found.extend(run.iter().map(|read| self.read_within(read, left))),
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
        let [one, other] = common.of().map(|vertex| self.view_of(vertex));
        reads::shared([one?, other?], common)
    }

    /// Where the edges of `label` lead in `direction` from each of `vertices`:
    /// what [`Neighbors`] finds of each, in one list. Those of one tract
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
        self.fans_within(vertices, (label, direction), &mut Allowance::default())
    }

    /// As [`Self::fans`], of no more edges than `left` allows.
    fn fans_within(
        &self,
        vertices: &[GlobalVertexId],
        step: (EdgeLabel, Direction),
        left: &mut Allowance,
    ) -> Result<Fans, Refusal> {
        let mut fans = Fans::of(vertices.len());
        for (view, run) in self.runs(vertices) {
            reads::fans_in((view?, left), run, step, &mut fans)?;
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
        for (view, run) in self.runs(vertices) {
            let view = view?;
            for vertex in run {
                let edges = Neighbors::new(*vertex, label, direction);
                degrees.push(reads::degree_in(view, &edges)?);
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
        let views = self.held.among(&roster.partitions()).map(TractGraph::view);
        reads::list_in(views, roster, keeps)
    }

    /// As [`Self::list`], of those that have an edge.
    pub(crate) fn tied(
        &self,
        roster: &Roster,
        keeps: impl Fn(GlobalVertexId) -> bool,
    ) -> Vec<GlobalVertexId> {
        let held = self.held.among(&roster.partitions());
        // Most often a table has none, nor has what is held beside it.
        let views = held.map(TractGraph::view);
        let views = views.filter(|view| view.graph().edge_count() != 0);
        let is_tied = |vertex| {
            self.view_of(vertex)
                .is_ok_and(|view| reads::is_tied(view, vertex))
        };
        reads::list_in(views, roster, |vertex| is_tied(vertex) && keeps(vertex))
    }

    /// The vertices with `label` that `keeps` holds of, in no order, but for
    /// those that have a value that one of `bounds` rules out.
    pub(crate) fn sifted(
        &self,
        label: NodeLabel,
        bounds: &[Bounds],
        keeps: impl Fn(GlobalVertexId) -> bool,
    ) -> Vec<GlobalVertexId> {
        let mut listed = Vec::new();
        for held in self.held.iter() {
            sifted::sifted_in(held.view(), label, bounds, &keeps, &mut listed);
        }
        listed
    }

    /// How many vertices `roster` asks for, however many it wants at most, live
    /// in its partitions.
    pub(crate) fn count(&self, roster: &Roster) -> u64 {
        let held = self.held.among(&roster.partitions());
        let counts = held.map(|held| reads::count_in(held.view(), roster));
        counts.fold(0, u64::saturating_add)
    }

    /// Whether `vertex` is there and carries `label`, if one is asked for.
    #[must_use]
    pub fn carries(&self, vertex: GlobalVertexId, label: Option<NodeLabel>) -> bool {
        self.node_labels(vertex)
            .is_ok_and(|labels| label.is_none_or(|label| labels.contains(&label)))
    }

    /// The partition that names the tract `vgp` is in, its first: `vgp` itself
    /// when it is in none.
    fn home(&self, vgp: Vgp) -> Vgp {
        self.tract(vgp).map_or(vgp, Tract::first)
    }

    /// The tracts that the ends of `intent` held here live in, each once,
    /// ascending, by name ([`Self::home`]).
    fn homes(&self, intent: &EdgeIntent) -> BTreeSet<Vgp> {
        intent.vgps().map(|vgp| self.home(vgp)).collect()
    }

    /// Whether `one` and `other` are in one tract, where `last` is one of
    /// those looked at last.
    fn is_same(&self, last: &mut Option<Tract>, one: Vgp, other: Vgp) -> bool {
        if one == other {
            return true;
        }
        if last.is_none_or(|last| !last.contains(one)) {
            *last = self.tract(one);
        }
        last.is_some_and(|last| last.contains(other))
    }

    /// `vertices` in runs of those of one tract, each with its graph: a look for
    /// the tract of each vertex takes longer than some reads of it.
    fn runs<'run>(
        &self,
        vertices: &'run [GlobalVertexId],
    ) -> impl Iterator<Item = (Result<View<'_, M>, Error>, &'run [GlobalVertexId])> {
        let mut held = None;
        let together = move |one: &GlobalVertexId, next: &GlobalVertexId| {
            self.is_same(&mut held, one.vgp(), next.vgp())
        };
        let runs = vertices.chunk_by(together);
        runs.filter_map(|run| Some((self.view_of(*run.first()?), run)))
    }

    /// The graph that `vgp` is in, with its names.
    pub(crate) fn view(&self, vgp: Vgp) -> Result<View<'_, M>, Error> {
        let held = self.held.get(vgp).ok_or(Error::Unheld(vgp))?;
        Ok(held.view())
    }

    /// As [`Self::view`], of the partition of `vertex`.
    fn view_of(&self, vertex: GlobalVertexId) -> Result<View<'_, M>, Error> {
        self.view(vertex.vgp())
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
        self.check_alike(std::slice::from_ref(intent), &NONE_ADDED)
    }

    /// The tract that `vertex` lives in: a partition not held yet is one with
    /// no vertex.
    fn held_for(&self, vertex: GlobalVertexId) -> Result<&TractGraph<M>, Error> {
        let vgp = vertex.vgp();
        self.held.get(vgp).ok_or(Error::Graph {
            vgp,
            source: lara_graph::Error::UnknownNode,
        })
    }

    /// Checks that the vertices of `intent` are there, and that an edge may
    /// carry what it adds one with.
    fn check_vertices(
        &self,
        intent: &EdgeIntent,
        added: &BTreeSet<GlobalVertexId>,
    ) -> Result<(), Error> {
        for vertex in intent.vertices() {
            let held = self.held_for(vertex)?;
            if added.contains(&vertex) {
                let vgp = vertex.vgp();
                let failed = |source| Error::Graph { vgp, source };
                held.takes_value(intent).map_err(failed)?;
            } else {
                held.takes(vertex, intent)?;
            }
        }
        Ok(())
    }

    /// Checks each of `alike`, of the same ends and label, the removals
    /// first, as [`Self::check`] does, once those before it are carried out.
    fn check_alike(
        &self,
        alike: &[EdgeIntent],
        added: &BTreeSet<GlobalVertexId>,
    ) -> Result<(), Error> {
        alike
            .iter()
            .try_for_each(|intent| self.check_vertices(intent, added))?;
        let bound = alike.iter().find(|intent| intent.goes_by_edges());
        for (intent, vgp) in bound
            .into_iter()
            .flat_map(|of| self.homes(of).into_iter().map(move |vgp| (of, vgp)))
        {
            let held = self.held.get(vgp).ok_or(Error::Unheld(vgp))?;
            let carried = Carried::from_iter(held.values(intent.ends()));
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
    /// each tract of it held here, beside every edge that `others` add
    /// before it or after, whatever is removed in between, and that those
    /// of its label among them there carry values of its type, or none if
    /// it does not either. One that removes an edge needs none.
    ///
    /// Only its ends are looked at: a node runs out of room for labels and
    /// for edges of one label, while a graph's node ids and pages are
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
        let endings = Endings::of([intent], near, |of| self.homes(of));
        self.check_endings(&endings, &NONE_ADDED)
    }

    /// Checks that the vertices of `endings` are there, and that their edges
    /// may carry what they do, as [`Self::check`] does of one.
    fn check_ends(&self, endings: &Endings, added: &BTreeSet<GlobalVertexId>) -> Result<(), Error> {
        let endings = endings.by_vertex();
        let endings = endings.filter(|at| !added.contains(&at.vertex()));
        for at in endings.filter(|at| self.home(at.vertex().vgp()) == at.vgp()) {
            let vgp = at.vgp();
            // A partition not held yet is one with no vertex.
            let held = self.held.get(vgp).ok_or(Error::Graph {
                vgp,
                source: lara_graph::Error::UnknownNode,
            })?;
            let _here = held.view().here(at.vertex())?;
        }
        Ok(())
    }

    /// Checks that `endings` have room, as [`Self::check_room`] does.
    fn check_endings(
        &self,
        endings: &Endings,
        added: &BTreeSet<GlobalVertexId>,
    ) -> Result<(), Error> {
        for (home, label, of) in endings.carried() {
            let held = self.held.get(home).ok_or(Error::Unheld(home))?;
            let of = of.ok_or(lara_graph::Error::WrongKind);
            of.and_then(|of| edges::check_type(held.graph(), label, of))
                .map_err(|source| {
                    let mut at = endings.asked(home, label);
                    let vgp = at.find_map(|vertex| self.at_home(vertex, home));
                    let vgp = vgp.unwrap_or(home);
                    Error::Graph { vgp, source }
                })?;
        }
        for at in endings.by_vertex() {
            let home = at.vgp();
            let held = self.held.get(home).ok_or(Error::Unheld(home))?;
            let is_added = || {
                // Elsewhere it is a ghost, as any other.
                added.contains(&at.vertex()) && self.home(at.vertex().vgp()) == home
            };
            let seat = match held.names().node(at.vertex()) {
                Some(node) => Seat::Node(node),
                None if is_added() => Seat::Added,
                None => Seat::Ghost,
            };
            at.check(held.graph(), seat).map_err(|source| {
                let vgp = self.at_home(at.vertex(), home).unwrap_or(home);
                Error::Graph { vgp, source }
            })?;
        }
        Ok(())
    }

    /// The partition of `vertex`, if it lives in `home` and has no more than
    /// a ghost elsewhere.
    fn at_home(&self, vertex: GlobalVertexId, home: Vgp) -> Option<Vgp> {
        let vgp = vertex.vgp();
        (self.home(vgp) == home).then_some(vgp)
    }

    /// Adds the edge of `intent`, which carries `value`, at each of its ends
    /// held here: once, where both are in one tract.
    fn link(&mut self, intent: &EdgeIntent, value: Option<&EdgeValue>) -> Result<Effect, Error> {
        let mut linked = Vec::new();
        let ends = intent.ends();
        let failed = self.homes(intent).into_iter().try_for_each(|vgp| {
            self.at(vgp)?.link(ends, value)?;
            linked.push(vgp);
            Ok(())
        });
        if failed.is_err() {
            // An end that fails takes back the one before it.
            for vgp in linked {
                let _: Removed = self.at(vgp)?.unlink(ends, &[value.copied()]);
            }
        }
        failed.map(|()| Effect::from(Applied::Linked))
    }

    /// Removes an edge like that of `intent` for each of `picks`, the one it
    /// says of those the picks before it leave, in each tract of its ends
    /// held here: what each did. Both ends have the same edges, as one change
    /// makes one at each and one takes it away, so that both take the same.
    fn unlink(&mut self, intent: &EdgeIntent, picks: &[Pick]) -> Result<Vec<Effect>, Error> {
        let ends = intent.ends();
        let mut effects = vec![Effect::absent(); picks.len()];
        for vgp in self.homes(intent) {
            let tract = self.at(vgp)?;
            // What they carry is read once for all of them.
            let mut carried = Carried::from_iter(tract.values(ends));
            let taken: Vec<_> = picks.iter().map(|pick| carried.take(*pick).ok()).collect();
            let gone: Vec<_> = taken.iter().copied().flatten().collect();
            let removed = tract.unlink(ends, &gone);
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
        let (graph, here) = (view.graph(), view.here(vertex)?);
        let kinds = edges::kinds(graph, here.node());
        let edges = kinds.iter().fold(0_u32, |edges, (label, direction)| {
            edges.saturating_add(graph.degree(here.node(), *label, *direction))
        });
        if edges > MOST_EDGES {
            return Err(Error::Crowded(vertex));
        }
        let mut reach = BTreeSet::new();
        for (label, direction) in kinds {
            for node in &graph.neighbors_directed(here.node(), label, direction) {
                let _new: bool = reach.insert(view.vertex(node)?.vgp());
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
        let home = vertex.vgp();
        if !removal.vgps().any(|vgp| vgp == home) {
            return Ok(());
        }
        // A partition not held yet is one with no vertex.
        if self.held.get(home).is_none() {
            return Err(Error::Graph {
                vgp: home,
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
        let homes: BTreeSet<Vgp> = removal.vgps().map(|vgp| self.home(vgp)).collect();
        for home in homes {
            // One not held yet has no ghost.
            if let Some(tract) = self.held.get_mut(home)
                && let Some(lost) = tract.remove(vertex)?
            {
                gone.add(tract.tract().contains(vertex.vgp()).then_some(vertex), lost);
            }
        }
        Ok(Effect {
            applied: Applied::Removed,
            took: None,
            vanished: Some(Box::new(gone)),
        })
    }

    /// The bytes that the vertices of `vgp` and their edges take, about: the
    /// same on every replica, however its graph lies in memory.
    fn grown(&self, vgp: Vgp) -> u64 {
        self.held
            .get(vgp)
            .map_or(0, |held| held.names().weight(vgp))
    }

    /// The tract that `vgp` is in, to change.
    fn at(&mut self, vgp: Vgp) -> Result<&mut TractGraph<M>, Error> {
        self.held.get_mut(vgp).ok_or(Error::Unheld(vgp))
    }
}

/// The vertices at the other end of `vertex`'s edges of `label` in
/// `direction`, in `view`, its tract's, as far as `left` allows: what
/// [`Partitions::neighbors`] reads.
fn neighbors_in<M: Memory>(
    (view, left): (View<'_, M>, &mut Allowance),
    vertex: GlobalVertexId,
    (label, direction): (EdgeLabel, Direction),
) -> Result<Vec<GlobalVertexId>, Error> {
    let node = view.here(vertex)?.node();
    let nodes = view.graph().neighbors_directed(node, label, direction);
    left.take::<GlobalVertexId>(nodes.len())?;
    view.vertices(nodes.len(), nodes.iter())
}

#[cfg(test)]
mod tests {
    use super::tract::TractGraph;
    use super::{Applied, Change, Ends, Partitions, Vgp};
    use lara_graph::EdgeLabel;

    #[test]
    fn vertices_of_one_tract_are_looked_for_once() {
        let mut held = Partitions::default();
        let vertices = [0, 1, 3, 7].map(|vgp| {
            let (vgp, labels) = (Vgp::new(vgp), Vec::new());
            match held.apply(&Change::AddNode { vgp, labels }) {
                Ok(Applied::Added(vertex)) => vertex,
                other => panic!("{other:?}"),
            }
        });
        let runs = |of: &Partitions| {
            let runs = of.runs(&vertices).map(|(_, run)| run.len());
            runs.collect::<Vec<_>>()
        };
        assert_eq!(runs(&held), [4]);
        held.cut(Vgp::new(3)).unwrap();
        assert_eq!(runs(&held), [2, 2]);
        held.cut(Vgp::new(7)).unwrap();
        assert_eq!(runs(&held), [2, 1, 1]);
    }

    #[test]
    fn what_partitions_weigh_is_read_back_from_their_graph() {
        let mut held = Partitions::default();
        let [a, b, c] = [0, 1, 3].map(|vgp| {
            let (vgp, labels) = (Vgp::new(vgp), Vec::new());
            match held.apply(&Change::AddNode { vgp, labels }) {
                Ok(Applied::Added(vertex)) => vertex,
                other => panic!("{other:?}"),
            }
        });
        let weights = |of: &Partitions| {
            let tract = of.held.get(Vgp::new(0)).unwrap();
            tract.names().weights().collect::<Vec<_>>()
        };
        let read_back = |of: &Partitions| {
            let tract = of.held.get(Vgp::new(0)).unwrap();
            let again = TractGraph::new(tract.tract(), tract.graph().clone()).unwrap();
            again.names().weights().collect::<Vec<_>>()
        };
        let alone = weights(&held);
        let ends = |from, to| Ends::new(from, EdgeLabel::new(1), to);
        for (from, to) in [(a, b), (a, b), (a, b), (b, c), (b, a), (c, c)] {
            let _linked = held.apply(&Change::AddEdge(ends(from, to))).unwrap();
        }
        assert_eq!(weights(&held), read_back(&held), "with edges");
        let _unlinked = held.apply(&Change::RemoveEdge(ends(a, b))).unwrap();
        assert_eq!(weights(&held), read_back(&held), "one gone");
        let removal = held.removal_of(b).unwrap();
        let _removed = held.remove(&removal).unwrap();
        assert_eq!(weights(&held), read_back(&held), "a vertex gone");
        assert_ne!(weights(&held), alone);
    }
}
