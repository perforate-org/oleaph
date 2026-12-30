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

use std::collections::{BTreeMap, BTreeSet};
use std::ops::RangeInclusive;

use lara_graph::{Direction, EdgeLabel, NodeLabel};
use oleaph_cow::{Id, Sharing};

use crate::ask::Ask as _;
use crate::change::Change;
use crate::found::Fans;
use crate::found::{Finding, Found};
use crate::id::{GlobalVertexId, Vgp};
use crate::intent::{Act, EdgeIntent};
use crate::partitions::removal::{Lost, Side, Vanished};
use crate::partitions::{Applied, Effect, Labeled, Partitions, Removed};
use crate::read::Roster;
use crate::read::{Common, GraphRead, Neighbors};
use crate::refusal::{Failure, Refusal};
use crate::value::{AnyProperty, PropertyValue};

/// How many things done the past of a graph holds at most: an edge added or
/// removed is one at each of its ends, and each takes some hundred bytes.
const MOST_KEPT: usize = 1 << 20;

/// The changes a graph went through since a version, to read it as it
/// was: see the module docs.
///
/// A clone costs the same however much it holds: a call that takes long
/// reads a copy of the state, and so a copy of this.
#[derive(Debug, Clone)]
pub struct Past {
    /// It holds every change past this version.
    since: u64,
    /// What was done at each vertex, newest first, with the version.
    done: Sharing<Place, (u64, Done)>,
    /// The vertex of each of those, by their turns, with the version.
    order: Sharing<Turn, (u64, GlobalVertexId)>,
    /// The turn of the next thing done: those it holds have the ones right
    /// before it.
    next: Turn,
}

/// The place in the order of all things done.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Turn(u64);

impl Id for Turn {
    fn key(&self) -> impl AsRef<[u8]> {
        self.0.to_be_bytes()
    }

    fn of(key: &[u8]) -> Option<Self> {
        Some(Self(u64::from_be_bytes(key.try_into().ok()?)))
    }
}

/// Where a thing done is kept: with the others of its vertex, the newest
/// first, so that a read finds what it does not see without going through
/// what it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Place {
    vertex: GlobalVertexId,
    turn: Turn,
}

impl Place {
    /// Those of all that was done at `vertex`.
    const fn at(vertex: GlobalVertexId) -> RangeInclusive<Self> {
        let newest = Self {
            vertex,
            turn: Turn(u64::MAX),
        };
        let oldest = Self {
            vertex,
            turn: Turn(0),
        };
        newest..=oldest
    }
}

impl Id for Place {
    fn key(&self) -> impl AsRef<[u8]> {
        let vertex = self.vertex.to_bits().to_be_bytes();
        let mut key = [0; 16];
        for (at, byte) in key
            .iter_mut()
            .zip(vertex.into_iter().chain((!self.turn.0).to_be_bytes()))
        {
            *at = byte;
        }
        key
    }

    fn of(key: &[u8]) -> Option<Self> {
        let (vertex, turn) = key.split_first_chunk()?;
        Some(Self {
            vertex: GlobalVertexId::from_bits(u64::from_be_bytes(*vertex))?,
            turn: Turn(!Turn::of(turn)?.0),
        })
    }
}

/// What a change did at a vertex.
#[derive(Debug, Clone, Copy)]
pub(in crate::partitions) enum Done {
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
    /// It removed the vertex, after all it had.
    Gone,
}

impl Done {
    /// The edge it added, if it did.
    const fn added(&self) -> Option<&Side> {
        if let Self::Added(side) = self {
            Some(side)
        } else {
            None
        }
    }

    /// The edge it removed, if it did.
    const fn removed(&self) -> Option<&Side> {
        if let Self::Removed(side) = self {
            Some(side)
        } else {
            None
        }
    }

    /// The property whose value it changed, if that is what it did, and what
    /// the vertex had under it before.
    const fn valued(&self) -> Option<(u16, Option<PropertyValue>)> {
        if let Self::Valued { property, was } = self {
            Some((*property, *was))
        } else {
            None
        }
    }
}

impl Past {
    /// The past of a graph as it is at `version`, before which it knows
    /// nothing.
    #[must_use]
    pub fn since(version: u64) -> Self {
        Self {
            since: version,
            done: Sharing::default(),
            order: Sharing::default(),
            next: Turn(0),
        }
    }

    /// Whether it can still show the graph as it was at `version`.
    #[must_use]
    pub const fn reaches(&self, version: u64) -> bool {
        self.since <= version
    }

    /// The first version it can still show the graph at.
    #[must_use]
    pub const fn first(&self) -> u64 {
        self.since
    }

    /// Notes that `change` had `effect` at `version`, the newest.
    pub fn note(&mut self, version: u64, change: &Change, effect: &Effect) {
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
        self.note_removal(version, effect);
    }

    /// Notes at `version`, the newest, what went with the vertex that a
    /// change of `effect` removed, if it did.
    pub fn note_removal(&mut self, version: u64, effect: &Effect) {
        for (vertex, lost) in effect.vanished().into_iter().flat_map(Vanished::lost) {
            let done = match *lost {
                Lost::Edge(side) => Done::Removed(side),
                Lost::Label(label) => Done::Unlabeled(label),
                Lost::Value(property, value) => Done::Valued {
                    property: property.id(),
                    was: Some(value),
                },
                Lost::Vertex => Done::Gone,
            };
            self.push(version, *vertex, done);
        }
    }

    /// Notes that carrying out `intent` had `effect` at `version`, the
    /// newest.
    pub fn note_edge(&mut self, version: u64, intent: &EdgeIntent, effect: &Effect) {
        let (done, value): (fn(Side) -> Done, _) = match (intent.act(), effect.applied()) {
            (Act::Link(value, _), Applied::Linked) => (Done::Added, value),
            (Act::Unlink(_), Applied::Unlinked(Removed::Gone)) => (Done::Removed, effect.took()),
            _ => return,
        };
        for (vertex, side) in Side::of(intent, value) {
            self.push(version, vertex, done(side));
        }
    }

    fn push(&mut self, version: u64, vertex: GlobalVertexId, done: Done) {
        let turn = self.next;
        self.next = Turn(turn.0.saturating_add(1));
        let _new = self.done.insert(&Place { vertex, turn }, (version, done));
        let _newest = self.order.insert(&turn, (version, vertex));
    }

    /// The turn of the oldest thing done that it holds, or the next.
    fn first_turn(&self) -> u64 {
        let held = u64::try_from(self.order.len()).unwrap_or(u64::MAX);
        self.next.0.saturating_sub(held)
    }

    /// Forgets how the graph was before `horizon`, and more, a whole version
    /// at a time, where so much was done since that keeping it takes too much
    /// memory: a version may add thousands of edges.
    pub fn forget(&mut self, horizon: u64) {
        self.forget_past(horizon, MOST_KEPT);
    }

    /// As [`Self::forget`], keeping no more than `most`.
    fn forget_past(&mut self, horizon: u64, most: usize) {
        let most = u64::try_from(most).unwrap_or(u64::MAX);
        let newest = self.next.0.checked_sub(1);
        let beyond = newest.and_then(|newest| newest.checked_sub(most));
        let beyond = beyond.and_then(|turn| self.order.get(&Turn(turn)));
        let horizon = beyond.map_or(horizon, |(version, _)| horizon.max(*version));
        self.since = self.since.max(horizon);
        for turn in (self.first_turn()..self.next.0).map(Turn) {
            let Some((version, vertex)) = self.order.get(&turn).copied() else {
                break;
            };
            if version > horizon {
                break;
            }
            let _oldest = self.order.remove(&turn);
            let _done = self.done.remove(&Place { vertex, turn });
        }
    }

    /// Splits off the past of the partitions from `at` on, which the
    /// returned past holds; this keeps that of those before it.
    #[must_use]
    pub fn split_off(&mut self, at: Vgp) -> Self {
        let mut left = Self::since(self.since);
        let mut right = left.clone();
        for (turn, (version, vertex)) in self.order.iter() {
            let half = if vertex.vgp() >= at {
                &mut right
            } else {
                &mut left
            };
            let place = Place {
                vertex: *vertex,
                turn,
            };
            if let Some((_, done)) = self.done.get(&place) {
                half.push(*version, *vertex, *done);
            }
        }
        *self = left;
        right
    }

    /// Runs `read` in `graph`, whose past this is, as it was once the changes
    /// of the versions `sees` holds of had applied, and no others: what it
    /// finds in the graph's order, then the edges gone since.
    ///
    /// It holds of a version past which this reaches ([`Past::reaches`])
    /// and of every one before it, and of each up to the one beside it: when
    /// nothing was done since that one, nothing is looked for.
    ///
    /// # Errors
    ///
    /// Why the graph read nothing, as [`Partitions::read`] says; a vertex not
    /// added yet is [`Failure::Missing`].
    pub fn read(
        &self,
        graph: &Partitions,
        read: &GraphRead,
        seen: &(u64, impl Fn(u64) -> bool),
    ) -> Finding {
        if self.is_over_by(seen.0) {
            return graph.read(read);
        }
        self.then(read, graph.read(&whole(read)), seen)
    }

    /// Whether nothing was done past the version `until`.
    fn is_over_by(&self, until: u64) -> bool {
        let newest = self.next.0.checked_sub(1);
        let newest = newest.and_then(|turn| self.order.get(&Turn(turn)));
        newest.is_none_or(|(version, _)| *version <= until)
    }

    /// Where the edges of `label` lead in `direction` from each of `vertices`,
    /// as [`Past::read`] reads the graph, and in one list, as
    /// [`Partitions::fans`] says.
    ///
    /// # Errors
    ///
    /// Why one of them is not read.
    pub fn fans(
        &self,
        graph: &Partitions,
        vertices: &[GlobalVertexId],
        (label, direction): (EdgeLabel, Direction),
        seen: &(u64, impl Fn(u64) -> bool),
    ) -> Result<Fans, Refusal> {
        if self.is_over_by(seen.0) {
            return graph.fans(vertices, label, direction);
        }
        let reads = vertices.iter();
        let reads = reads.map(|vertex| Neighbors::new(*vertex, label, direction));
        let reads: Vec<_> = reads.map(GraphRead::Neighbors).collect();
        let mut fans = Fans::of(vertices.len());
        for found in self.read_each(graph, &reads, seen) {
            if let Found::Neighbors(others) = found? {
                fans.push(others);
            }
        }
        Ok(fans)
    }

    /// How many edges of `label` go in `direction` from each of `vertices`, as
    /// [`Past::read`] reads the graph.
    ///
    /// # Errors
    ///
    /// Why one of them is not read.
    pub fn degrees(
        &self,
        graph: &Partitions,
        vertices: &[GlobalVertexId],
        (label, direction): (EdgeLabel, Direction),
        seen: &(u64, impl Fn(u64) -> bool),
    ) -> Result<Vec<u32>, Refusal> {
        if self.is_over_by(seen.0) {
            return graph.degrees(vertices, label, direction);
        }
        let reads = vertices.iter();
        let reads = reads.map(|vertex| Neighbors::new(*vertex, label, direction));
        let reads: Vec<_> = reads.map(GraphRead::Degree).collect();
        let mut degrees = Vec::with_capacity(vertices.len());
        for found in self.read_each(graph, &reads, seen) {
            if let Found::Degree(degree) = found? {
                degrees.push(degree);
            }
        }
        Ok(degrees)
    }

    /// Whether each of `vertices` is there and carries `label`, as
    /// [`Past::read`] reads the graph.
    #[must_use]
    pub fn carry(
        &self,
        graph: &Partitions,
        vertices: &[GlobalVertexId],
        label: NodeLabel,
        seen: &(u64, impl Fn(u64) -> bool),
    ) -> Vec<bool> {
        let vertices = vertices.iter();
        if self.is_over_by(seen.0) {
            let carries = vertices.map(|vertex| graph.carries(*vertex, Some(label)));
            return carries.collect();
        }
        let labels = vertices.map(|vertex| {
            let read = GraphRead::Labels(*vertex);
            self.then(&read, graph.read(&read), seen)
        });
        let carries = |found| matches!(found, Ok(Found::Labels(those)) if those.contains(&label));
        labels.map(carries).collect()
    }

    /// Runs each of `reads` as [`Past::read`] does: what each finds, in their
    /// order, and faster, as [`Partitions::read_each`] says.
    #[must_use]
    pub fn read_each(
        &self,
        graph: &Partitions,
        reads: &[GraphRead],
        seen: &(u64, impl Fn(u64) -> bool),
    ) -> Vec<Finding> {
        if self.is_over_by(seen.0) {
            return graph.read_each(reads);
        }
        let whole: Vec<_> = reads.iter().map(whole).collect();
        let found = reads.iter().zip(graph.read_each(&whole));
        found
            .map(|(read, now)| self.then(read, now, seen))
            .collect()
    }

    /// What `common` finds in `graph`, as [`Past::read`] reads it: each
    /// vertex once, ascending.
    ///
    /// # Errors
    ///
    /// As [`Past::read`] of either of the two vertices.
    pub fn common(
        &self,
        graph: &Partitions,
        common: &Common,
        seen: &(u64, impl Fn(u64) -> bool),
    ) -> Result<Vec<GlobalVertexId>, Refusal> {
        if common.of().iter().all(|of| self.is_as_now(*of, seen)) {
            return graph.common(common).map_err(Refusal::from);
        }
        let [one, other] = common.reads().map(|of| {
            let found = self.read(graph, &of.read(), seen);
            found.map(|found| Neighbors::found(found).unwrap_or_default())
        });
        Ok(Common::among(one?, other?))
    }

    /// Whether each version that did something at `vertex` is `seen`.
    fn is_as_now(&self, vertex: GlobalVertexId, seen: &(u64, impl Fn(u64) -> bool)) -> bool {
        let mut since = self.done.range(&Place::at(vertex));
        self.is_over_by(seen.0) || since.all(|(_, (version, _))| (seen.1)(*version))
    }

    /// What `read` found once the changes of the versions that are `seen` had
    /// applied, and no others, where the [`whole`] of it finds `now`.
    fn then(&self, read: &GraphRead, now: Finding, seen: &(u64, impl Fn(u64) -> bool)) -> Finding {
        // How large a partition is, is told of now alone.
        let Some(vertex) = read.vertex() else {
            return now;
        };
        let unseen = self.unseen(vertex, seen)?;
        // One gone since has nothing now, and all it had to undo.
        let gone = matches!(unseen.clone().next_back(), Some(Done::Gone));
        let mut found = if gone { Found::nothing(read) } else { now? };
        undone(read, &mut found, unseen);
        Ok(found)
    }

    /// What `roster` finds in `graph`, whose past this is, as it was once the
    /// changes of the versions `sees` holds of had applied, and no others.
    ///
    /// It holds of the versions [`Past::read`] does, and of each up to the one
    /// beside it: what was done by those is not looked at.
    #[must_use]
    pub fn list(
        &self,
        graph: &Partitions,
        roster: &Roster,
        seen: (u64, impl Fn(u64) -> bool),
    ) -> Vec<GlobalVertexId> {
        let differs = self.differing(roster, seen);
        let mut listed = graph.list(roster, |vertex| !differs.contains_key(&vertex));
        let then = |(vertex, standing)| (standing == Standing::Listed).then_some(vertex);
        listed.extend(differs.into_iter().filter_map(then));
        listed.sort_unstable();
        listed.truncate(roster.most());
        listed
    }

    /// How many vertices `roster`, which begins with a partition, finds as
    /// [`Past::list`] does, were it to want them all. It looks at none but
    /// those that were changed since.
    #[must_use]
    pub fn count(
        &self,
        graph: &Partitions,
        roster: &Roster,
        seen: (u64, impl Fn(u64) -> bool),
    ) -> u64 {
        let differs = self.differing(roster, seen);
        let now = differs.keys();
        let now = now.filter(|vertex| graph.carries(**vertex, roster.label()));
        let then = differs.values();
        let then = then.filter(|standing| **standing == Standing::Listed);
        let counts = [now.count(), then.count()];
        let [lost, found] = counts.map(|count| u64::try_from(count).unwrap_or(u64::MAX));
        graph
            .count(roster)
            .saturating_sub(lost)
            .saturating_add(found)
    }

    /// The vertices of which the changes of the versions that `sees` does not
    /// hold of tell whether `roster` found them before. It looks at none of
    /// those up to the version `until`, all of which `sees` holds of.
    fn differing(
        &self,
        roster: &Roster,
        (until, sees): (u64, impl Fn(u64) -> bool),
    ) -> BTreeMap<GlobalVertexId, Standing> {
        let within = roster.vertices();
        let mut differs = BTreeMap::new();
        for turn in (self.first_turn()..self.next.0).rev().map(Turn) {
            let Some(&(version, vertex)) = self.order.get(&turn) else {
                break;
            };
            if version <= until {
                break;
            }
            if sees(version) || !within.contains(&vertex) {
                continue;
            }
            // The first that tells says what the vertex was before it,
            // whatever came after: it is met last.
            let done = self.done.get(&Place { vertex, turn });
            if let Some(standing) = done.and_then(|(_, done)| stood(done, roster.label())) {
                let _later = differs.insert(vertex, standing);
            }
        }
        differs
    }

    /// What was done at `vertex` by the versions `sees` does not hold of,
    /// oldest first. It looks at none of those up to the version `until`, all
    /// of which `sees` holds of.
    ///
    /// # Errors
    ///
    /// [`Failure::Missing`] when one of them added it.
    fn unseen(
        &self,
        vertex: GlobalVertexId,
        (until, sees): &(u64, impl Fn(u64) -> bool),
    ) -> Result<impl DoubleEndedIterator<Item = &Done> + Clone, Refusal> {
        let since = self.done.range(&Place::at(vertex));
        let unseen: Vec<&Done> = since
            .map(|(_, done)| done)
            .take_while(|(version, _)| version > until)
            .filter(|(version, _)| !sees(*version))
            .map(|(_, done)| done)
            .collect();
        if matches!(unseen.last(), Some(Done::Vertex)) {
            return Err(Refusal::Failed {
                vgp: vertex.vgp(),
                failure: Failure::Missing,
            });
        }
        Ok(unseen.into_iter().rev())
    }
}

/// What is read now to tell what `read` found: a bounded read may leave out
/// what is to be undone.
const fn whole(read: &GraphRead) -> GraphRead {
    if let GraphRead::Incident(vertex, _) = read {
        GraphRead::Incident(*vertex, u32::MAX)
    } else {
        *read
    }
}

/// Undoes in `found`, what `read` finds after the changes `unseen` of its
/// vertex, oldest first, each of them.
pub(in crate::partitions) fn undone<'a>(
    read: &GraphRead,
    found: &mut Found,
    unseen: impl DoubleEndedIterator<Item = &'a Done> + Clone,
) {
    match (read, found) {
        (GraphRead::Neighbors(of), Found::Neighbors(found)) => {
            undo(unseen, |side| follows(of, side), found, Side::other);
        }
        (GraphRead::Edges(of), Found::Edges(found)) => {
            undo(
                unseen,
                |side| follows(of, side),
                found,
                |side| (side.other(), side.value()),
            );
        }
        (GraphRead::Degree(of), Found::Degree(degree)) => undo_count(unseen, of, degree),
        (GraphRead::Between(ends), Found::Between(values)) => {
            let of = Neighbors::new(ends.from(), ends.label(), Direction::Outgoing);
            let between = unseen.filter(|done| {
                let side = done.added().or_else(|| done.removed());
                side.is_some_and(|side| side.other() == ends.to())
            });
            undo(between, |side| follows(&of, side), values, Side::value);
            values.sort_unstable();
        }
        (GraphRead::Property(_, property), Found::Property(value)) => {
            // The first change not seen found what the last one seen
            // left.
            let valued = unseen.filter_map(Done::valued);
            let was = { valued }.find(|(changed, _)| *changed == property.id());
            *value = was.map_or(*value, |(_, was)| was);
        }
        (GraphRead::Properties(_), Found::Properties(values)) => undo_values(unseen, values),
        (GraphRead::Labels(_), Found::Labels(labels)) => undo_labels(unseen, labels),
        (GraphRead::Incident(vertex, most), Found::Incident(edges)) => {
            let first = |side: &Side| side.is_first(*vertex);
            undo(unseen, first, edges, |side| side.ends(*vertex));
            edges.truncate(usize::try_from(*most).unwrap_or(usize::MAX));
        }
        _ => {}
    }
}

/// Whether a [`Roster`] found a vertex before some changes of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Standing {
    Listed,
    Unlisted,
}

/// Whether a roster of the vertices with `label`, or of all, found a vertex
/// before it was `done`; `None` when that does not tell, and it is found then
/// if it is now, unless what was done later tells.
fn stood(done: &Done, label: Option<NodeLabel>) -> Option<Standing> {
    match done {
        // Nothing is done at a vertex before it is added.
        Done::Vertex => Some(Standing::Unlisted),
        Done::Labeled(of) if label == Some(*of) => Some(Standing::Unlisted),
        Done::Unlabeled(of) if label == Some(*of) => Some(Standing::Listed),
        // Its labels went before it did.
        Done::Gone if label.is_none() => Some(Standing::Listed),
        Done::Added(_)
        | Done::Removed(_)
        | Done::Valued { .. }
        | Done::Labeled(_)
        | Done::Unlabeled(_)
        | Done::Gone => None,
    }
}

/// Whether `neighbors` follows the edge `side` is of.
fn follows(neighbors: &Neighbors, side: &Side) -> bool {
    side.goes(neighbors.label(), neighbors.direction())
}

/// Undoes in `found`, what a read of the edges `is_read` holds of finds now
/// with each as `shown` tells it, the changes `unseen` of its vertex.
fn undo<'a, T: Ord>(
    unseen: impl Iterator<Item = &'a Done>,
    is_read: impl Fn(&Side) -> bool,
    found: &mut Vec<T>,
    shown: impl Fn(&Side) -> T,
) {
    let mut added: BTreeMap<T, usize> = BTreeMap::new();
    for done in unseen {
        if let Some(side) = done.added().filter(|side| is_read(side)) {
            let count = added.entry(shown(side)).or_default();
            *count = count.saturating_add(1);
        }
        let removed = done.removed().filter(|side| is_read(side));
        found.extend(removed.map(&shown));
    }
    found.retain(|edge| {
        let left = added
            .get_mut(edge)
            .and_then(|count| Some((count.checked_sub(1)?, count)));
        left.map(|(left, count)| *count = left).is_none()
    });
}

/// Undoes in `degree`, how many edges `neighbors` follows now, the changes
/// `unseen` of its vertex.
fn undo_count<'a>(unseen: impl Iterator<Item = &'a Done>, neighbors: &Neighbors, degree: &mut u32) {
    let is_read = |side: &Side| follows(neighbors, side);
    let (mut added, mut removed) = (0_u32, 0_u32);
    for done in unseen {
        if done.added().is_some_and(is_read) {
            added = added.saturating_add(1);
        }
        if done.removed().is_some_and(is_read) {
            removed = removed.saturating_add(1);
        }
    }
    // Those removed first: an edge may have come and gone since.
    *degree = degree.saturating_add(removed).saturating_sub(added);
}

/// Undoes in `values`, what a vertex has now under each property, the changes
/// `unseen` of it, oldest first.
fn undo_values<'a>(
    unseen: impl DoubleEndedIterator<Item = &'a Done>,
    values: &mut Vec<(AnyProperty, PropertyValue)>,
) {
    let before = unseen.rev().filter_map(Done::valued);
    // The first change not seen found what the last one seen left.
    let before: BTreeMap<u16, Option<PropertyValue>> = before.collect();
    values.retain(|(property, _)| !before.contains_key(&property.id()));
    let there = before.into_iter();
    values.extend(there.filter_map(|(id, was)| Some((AnyProperty::new(id), was?))));
    values.sort_unstable_by_key(|(property, _)| property.id());
}

/// Undoes in `labels`, those a vertex has now, the changes `unseen` of it.
fn undo_labels<'a>(unseen: impl DoubleEndedIterator<Item = &'a Done>, labels: &mut Vec<NodeLabel>) {
    let mut was: BTreeSet<NodeLabel> = labels.iter().copied().collect();
    for done in unseen.rev() {
        if let Done::Labeled(label) = done {
            let _had: bool = was.remove(label);
        } else if let Done::Unlabeled(label) = done {
            let _new: bool = was.insert(*label);
        }
    }
    *labels = was.into_iter().collect();
}

#[cfg(test)]
mod tests {
    use lara_graph::{EdgeLabel, NodeId};

    use super::{Id as _, Past, Place, Turn};
    use crate::id::{Ends, GlobalVertexId, Vgp};
    use crate::intent::EdgeIntent;
    use crate::partitions::{Applied, Effect};

    #[test]
    fn a_vertex_is_as_now_when_all_done_there_is_seen() {
        let vertex = |node: u32| GlobalVertexId::new(Vgp::new(1), NodeId::new(node));
        let mut past = Past::since(0);
        let link = EdgeIntent::link(Ends::new(vertex(0), EdgeLabel::new(0), vertex(1)));
        past.note_edge(3, &link, &Effect::from(Applied::Linked));
        let is_as_now =
            |node, at: u64| past.is_as_now(vertex(node), &(at, |version| version <= at));
        assert!(is_as_now(0, 3) && is_as_now(1, 3), "it is seen");
        assert!(!is_as_now(0, 2) && !is_as_now(1, 2), "at both ends");
        assert!(is_as_now(2, 2), "nothing was done there");
    }

    #[test]
    fn too_much_done_is_forgotten_a_version_at_a_time() {
        let vertex = |node: u32| GlobalVertexId::new(Vgp::new(1), NodeId::new(node));
        let mut past = Past::since(0);
        // Two edges at each version, of two ends each.
        for version in 1..=5 {
            for node in 1..=2 {
                let link = EdgeIntent::link(Ends::new(vertex(0), EdgeLabel::new(0), vertex(node)));
                past.note_edge(version, &link, &Effect::from(Applied::Linked));
            }
        }
        past.forget_past(0, 20);
        assert_eq!((past.first(), past.order.len()), (0, 20), "as many as fit");
        past.forget_past(0, 19);
        assert_eq!((past.first(), past.order.len()), (1, 16), "one too many");
        past.forget_past(0, 12);
        assert_eq!((past.first(), past.order.len()), (2, 12), "up to the most");
        past.forget_past(4, 12);
        assert_eq!(
            (past.first(), past.order.len()),
            (4, 4),
            "behind the horizon"
        );
        past.forget_past(4, 3);
        assert_eq!((past.first(), past.order.len()), (5, 0), "even the newest");
        assert!(past.done.is_empty() && past.reaches(5), "as it is now");
        past.forget_past(5, 0);
        assert_eq!(past.first(), 5, "nothing more");
    }

    #[test]
    fn what_was_done_last_at_a_vertex_comes_first() {
        let vertex = GlobalVertexId::new(Vgp::new(1), NodeId::new(2));
        let keys = [2, 1, 0].map(|turn| {
            let turn = Turn(turn);
            let place = Place { vertex, turn };
            let key = place.key().as_ref().to_vec();
            assert_eq!(Place::of(&key), Some(place));
            key
        });
        assert!(keys.is_sorted(), "{keys:?}");
    }

    #[test]
    fn nothing_was_done_past_the_newest_version() {
        let vertex = |node: u32| GlobalVertexId::new(Vgp::new(1), NodeId::new(node));
        let mut past = Past::since(0);
        assert!(past.is_over_by(0), "nothing was done at all");
        let link = EdgeIntent::link(Ends::new(vertex(0), EdgeLabel::new(0), vertex(1)));
        past.note_edge(3, &link, &Effect::from(Applied::Linked));
        assert_eq!(
            [2, 3, 4].map(|until| past.is_over_by(until)),
            [false, true, true]
        );
    }
}
