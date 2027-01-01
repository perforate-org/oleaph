//! What a call that runs away from its graph makes of it: a call whose
//! vertices lie on several shards.
//!
//! None of the shards runs it on all the graph. It runs on what was
//! [gathered](Gathered) from them, and where it needs a read not made yet it
//! stops and says which. Its changes are only noted, and the reads after them
//! see them: what a read finds is what was gathered with the changes made on
//! top, as [`Past`](crate::Past) takes changes back. In the end they are a
//! part for each shard ([`Apart::into_intents`]), with what was read there
//! for the shard to look at again as it prepares it.
//!
//! A vertex it adds has its number at once, as the call may tell it: the
//! next its partition had for one as the call ran. The shard prepares the
//! part only while that is still so ([`Partitions::numbers`]), and keeps the
//! number from then on.
//!
//! [`Partitions::numbers`]: crate::Partitions::numbers

pub(crate) mod answer;
pub(crate) mod gathered;
pub(crate) mod made;
pub(crate) mod past;

use std::collections::{BTreeMap, BTreeSet};

use lara_graph::{NodeId, NodeLabel};

use self::answer::Answer;
use crate::ask::{Ask as _, Incident};
use crate::change::Change;
use crate::change::intents::EdgeIntents;
use crate::change::own::What;
use crate::found::{Finding, Found, TooMany};
use crate::id::{Ends, GlobalVertexId, Vgp};
use crate::intent::{Carried, EdgeIntent, Pick};
use crate::partitions::apart::gathered::Gathered;
use crate::partitions::apart::past::{Done, undone};
use crate::partitions::removal::Side;
use crate::partitions::tract::contents::kept_as;
use crate::partitions::{Applied, GHOST, Labeled, Removed};
use crate::read::{GraphRead, Roster};
use crate::refusal::{Failure, Refusal};
use crate::removal::{MOST_EDGES, Removal};
use crate::value::{AnyProperty, EdgeValue, PropertyType};

/// The changes a call made to a graph it runs away from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Apart {
    /// The vertices it added, those it removed since among them: they took
    /// their numbers.
    grown: Vec<GlobalVertexId>,
    /// The edges it added and did not remove since.
    added: Vec<Edge>,
    /// Those it removed that were there before it.
    cut: Vec<Edge>,
    /// What it changed last of each label and property of a vertex.
    owned: BTreeMap<(GlobalVertexId, What), Change>,
    /// The vertices it removed.
    gone: BTreeMap<GlobalVertexId, Gone>,
}

/// An edge, and what it carries.
type Edge = (Ends, Option<EdgeValue>);

/// A vertex removed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Gone {
    /// The partitions its edges led to before the call.
    reach: BTreeSet<Vgp>,
    /// The edges that went with it: of those there were before the call, the
    /// ones it had not removed one by one. One between two vertices removed
    /// is of both: no read tells how many edges either had.
    edges: Vec<Ends>,
}

impl Apart {
    /// What `read` finds after the changes made, of a graph `gathered` tells
    /// of.
    ///
    /// # Errors
    ///
    /// The read to make first.
    pub fn read(&self, gathered: &Gathered, read: &GraphRead) -> Result<Finding, GraphRead> {
        if let GraphRead::Property(_, property) = read
            && let Err(reserved) = kept_as(*property)
        {
            return Ok(Err(reserved.into()));
        }
        let Some(vertex) = read.vertex() else {
            return gathered.get(read).cloned().ok_or(*read);
        };
        if self.gone.contains_key(&vertex) {
            return Ok(Err(missing(vertex)));
        }
        let changes = self.changes_to(read);
        // One bounded may leave out what is to be put back.
        let as_was = changes.is_empty() && self.lost(vertex).next().is_none();
        let whole = if let GraphRead::Incident(of, _) = read
            && !as_was
        {
            GraphRead::Incident(*of, u32::MAX)
        } else {
            *read
        };
        let mut finding = self.before(gathered, &whole)?;
        if let Ok(found) = &mut finding {
            self.drop_gone(read, found);
            undone(read, found, changes.iter());
        }
        Ok(finding)
    }

    /// All that `roster` finds after the changes made, and what it leaves for
    /// more of its kind, ascending: `None` when it found more than `limit`
    /// before them.
    ///
    /// # Errors
    ///
    /// The roster to make first, which may end earlier.
    pub fn list(
        &self,
        gathered: &Gathered,
        roster: Roster,
        limit: usize,
    ) -> Result<Option<Vec<GlobalVertexId>>, Roster> {
        let Some(before) = gathered.list(roster, limit)? else {
            return Ok(None);
        };
        let mut listed: BTreeSet<_> = before.into_iter().collect();
        if roster.label().is_none() {
            listed.extend(&self.grown);
        }
        let label = roster.label().map(|label| What::Label(label.id()));
        let labeled = self.owned.iter();
        for ((vertex, _), change) in labeled.filter(|((_, what), _)| Some(*what) == label) {
            let _known = if matches!(change, Change::AddNodeLabel { .. }) {
                listed.insert(*vertex)
            } else {
                listed.remove(vertex)
            };
        }
        listed.retain(|vertex| !self.gone.contains_key(vertex));
        Ok(Some(listed.into_iter().collect()))
    }

    /// Makes `change`: what the graph would answer. A change the graph has no
    /// room for, or of a value of another type than those like it are, on an
    /// edge or under a property, is found out only as the shards prepare it.
    ///
    /// # Errors
    ///
    /// The read to make first; nothing changed then.
    pub fn make(&mut self, gathered: &Gathered, change: &Change) -> Result<Answer, GraphRead> {
        let made = match change {
            Change::AddEdge(ends) => self.add(gathered, (*ends, None)),
            Change::AddEdgeWithValue { ends, value } => self.add(gathered, (*ends, Some(*value))),
            Change::RemoveEdge(ends) => self.cut(gathered, *ends, Pick::Least),
            Change::RemoveEdgeWithValue { ends, value } => {
                self.cut(gathered, *ends, Pick::Carrying(*value))
            }
            Change::RemoveNode(vertex) => self.remove(gathered, *vertex),
            Change::SetProperty {
                vertex, property, ..
            } => self.value(gathered, change, (*vertex, *property), None),
            Change::RemoveProperty {
                vertex,
                property,
                of,
            } => self.value(gathered, change, (*vertex, *property), Some(*of)),
            Change::AddNodeLabel { vertex, label } | Change::RemoveNodeLabel { vertex, label } => {
                self.label(gathered, change, (*vertex, *label))
            }
            Change::AddNode { vgp, labels } => self.grow(gathered, *vgp, labels),
            Change::PlaceNode { place, labels } => {
                let vgp = place.choose(|vgp| Ok(room(gathered, vgp)?.1))?;
                self.grow(gathered, vgp, labels)
            }
        };
        made.map(|made| made.map_or_else(Answer::Refused, Answer::Applied))
    }

    /// What it changes, on whichever shards, once all is told, of a call that
    /// ran on `gathered`.
    ///
    /// # Errors
    ///
    /// [`TooMany`] when a read found more than a `u32` counts.
    pub fn into_intents(self, gathered: &Gathered) -> Result<EdgeIntents, TooMany> {
        let seen = gathered.sightings()?;
        let stays = |ends: &Ends| self.touched_by_gone(*ends).is_none();
        // What goes with a vertex is not removed besides.
        let cut = self.cut.iter().filter(|(ends, _)| stays(ends));
        let cut = cut.map(|(ends, value)| {
            value.map_or_else(
                || EdgeIntent::unlink(*ends),
                |value| EdgeIntent::unlink_with_value(*ends, value),
            )
        });
        let added = self.added.iter().map(|(ends, value)| {
            value.map_or_else(
                || EdgeIntent::link(*ends),
                |value| EdgeIntent::link_with_value(*ends, value),
            )
        });
        let edges: EdgeIntents = cut.chain(added).collect();
        let intents = self.gone.iter().fold(edges, |intents, (vertex, gone)| {
            let removal = Removal::new(*vertex, gone.reach.iter().copied());
            // No edge left is one of a vertex removed.
            intents.removing(removal).unwrap_or_default()
        });
        // Those of a vertex removed went with it.
        let intents = self.owned.into_values().fold(intents, |intents, change| {
            intents.owning(&change).unwrap_or_default()
        });
        let intents = self.grown.into_iter().fold(intents, EdgeIntents::adding);
        Ok(intents.having_seen(seen))
    }

    /// The vertex it added last, or none.
    #[must_use]
    pub fn last_added(&self) -> Option<GlobalVertexId> {
        self.grown.last().copied()
    }

    /// What `read` of a vertex found before the call changed it: of one it
    /// added, nothing.
    fn before(&self, gathered: &Gathered, read: &GraphRead) -> Result<Finding, GraphRead> {
        if read.vertex().is_some_and(|of| self.grown.contains(&of)) {
            Ok(Ok(Found::nothing(read)))
        } else {
            gathered.get(read).cloned().ok_or(*read)
        }
    }

    /// Adds a vertex with `labels` to `vgp`.
    fn grow(
        &mut self,
        gathered: &Gathered,
        vgp: Vgp,
        labels: &[NodeLabel],
    ) -> Result<Result<Applied, Refusal>, GraphRead> {
        if labels.contains(&GHOST) {
            return Ok(Err(Refusal::ReservedLabel));
        }
        let (next, _) = room(gathered, vgp)?;
        let before = self.grown.iter().filter(|of| of.vgp() == vgp);
        let before = u32::try_from(before.count()).ok();
        let Some(number) = before.and_then(|before| next.checked_add(before)) else {
            return Ok(Err(Refusal::Failed {
                vgp,
                failure: Failure::Full,
            }));
        };
        let vertex = GlobalVertexId::new(vgp, NodeId::new(number));
        self.grown.push(vertex);
        for &label in labels {
            let labeled = Change::AddNodeLabel { vertex, label };
            self.own((vertex, What::Label(label.id())), &labeled);
        }
        Ok(Ok(Applied::Added(vertex)))
    }

    /// The edges `vertex` lost with the vertices removed, as it saw each.
    fn lost(&self, vertex: GlobalVertexId) -> impl Iterator<Item = Side> + '_ {
        let edges = self.gone.values().flat_map(|gone| &gone.edges);
        let sides = edges.flat_map(|ends| Side::of(&EdgeIntent::link(*ends), None));
        sides.filter_map(move |(of, side)| (of == vertex).then_some(side))
    }

    /// Takes the edges that went with the vertices removed out of `found`,
    /// what `read` found before.
    fn drop_gone(&self, read: &GraphRead, found: &mut Found) {
        let stays = |vertex: &GlobalVertexId| !self.gone.contains_key(vertex);
        match (read, found) {
            (_, Found::Neighbors(vertices)) => vertices.retain(stays),
            (_, Found::Edges(edges)) => edges.retain(|(vertex, _)| stays(vertex)),
            (_, Found::Incident(edges)) => {
                edges.retain(|ends| self.touched_by_gone(*ends).is_none());
            }
            (GraphRead::Between(ends), Found::Between(values)) if !stays(&ends.to()) => {
                values.clear();
            }
            (GraphRead::Degree(of), Found::Degree(degree)) => {
                let lost = self.lost(of.vertex());
                let lost = lost.filter(|side| side.goes(of.label(), of.direction()));
                *degree = degree.saturating_sub(u32::try_from(lost.count()).unwrap_or(u32::MAX));
            }
            _ => {}
        }
    }

    /// The vertex removed that is an end of `ends`, if one is.
    fn touched_by_gone(&self, ends: Ends) -> Option<GlobalVertexId> {
        let mut both = [ends.from(), ends.to()].into_iter();
        both.find(|end| self.gone.contains_key(end))
    }

    /// Adds `edge`.
    fn add(
        &mut self,
        gathered: &Gathered,
        edge: Edge,
    ) -> Result<Result<Applied, Refusal>, GraphRead> {
        for end in [edge.0.from(), edge.0.to()] {
            if let Err(refusal) = self.vertex(gathered, end)? {
                return Ok(Err(refusal));
            }
        }
        self.added.push(edge);
        Ok(Ok(Applied::Linked))
    }

    /// Removes the edge that `pick` picks of those `ends`.
    fn cut(
        &mut self,
        gathered: &Gathered,
        ends: Ends,
        pick: Pick,
    ) -> Result<Result<Applied, Refusal>, GraphRead> {
        let between = self.read(gathered, &GraphRead::Between(ends))?;
        let values = match between {
            Ok(Found::Between(values)) => values,
            Ok(_) => return Ok(Err(missing(ends.from()))),
            Err(refusal) => return Ok(Err(known(refusal))),
        };
        if let Err(refusal) = self.vertex(gathered, ends.to())? {
            return Ok(Err(refusal));
        }
        let Ok(picked) = values.into_iter().collect::<Carried>().take(pick) else {
            return Ok(Ok(Applied::Unlinked(Removed::Absent)));
        };
        let edge = (ends, picked);
        // Of two alike, the one it added: the other stays as it is.
        if let Some(at) = self.added.iter().position(|added| *added == edge) {
            let _own = self.added.remove(at);
        } else {
            self.cut.push(edge);
        }
        Ok(Ok(Applied::Unlinked(Removed::Gone)))
    }

    /// Removes `vertex`, with its edges.
    fn remove(
        &mut self,
        gathered: &Gathered,
        vertex: GlobalVertexId,
    ) -> Result<Result<Applied, Refusal>, GraphRead> {
        if self.gone.contains_key(&vertex) {
            return Ok(Err(missing(vertex)));
        }
        // Those before the call: the shards look at no others.
        let read = Incident::removing(vertex).read();
        let before = match self.before(gathered, &read)? {
            Ok(Found::Incident(edges)) => edges,
            Ok(_) => return Ok(Err(missing(vertex))),
            Err(refusal) => return Ok(Err(known(refusal))),
        };
        if u32::try_from(before.len()).map_or(true, |count| count > MOST_EDGES) {
            return Ok(Err(Refusal::Crowded(vertex)));
        }
        let others = |ends: &Ends| [ends.from().vgp(), ends.to().vgp()];
        let reach = before.iter().flat_map(others).collect();
        let mut cut: Vec<Ends> = self.cut.iter().map(|(ends, _)| *ends).collect();
        let edges = before.iter().copied().filter(|ends| {
            let already = cut.iter().position(|cut| cut == ends);
            already.map(|at| cut.swap_remove(at)).is_none()
        });
        let gone = Gone {
            reach,
            edges: edges.collect(),
        };
        self.owned.retain(|(of, _), _| *of != vertex);
        self.added
            .retain(|(ends, _)| ends.from() != vertex && ends.to() != vertex);
        let _new = self.gone.insert(vertex, gone);
        Ok(Ok(Applied::Removed))
    }

    /// Notes `change`, to `what` a vertex has of its own, in place of any
    /// before it to the same.
    fn own(&mut self, what: (GlobalVertexId, What), change: &Change) {
        let _before = self.owned.insert(what, change.clone());
    }

    /// Makes `change` to the value `vertex` has under `property`, which must
    /// be read as `of`, if any type is told.
    fn value(
        &mut self,
        gathered: &Gathered,
        change: &Change,
        (vertex, property): (GlobalVertexId, AnyProperty),
        of: Option<PropertyType>,
    ) -> Result<Result<Applied, Refusal>, GraphRead> {
        let was = match self.read(gathered, &GraphRead::Property(vertex, property))? {
            Ok(Found::Property(was)) => was,
            Ok(_) => return Ok(Err(missing(vertex))),
            Err(refusal) => return Ok(Err(known(refusal))),
        };
        if let (Some(was), Some(of)) = (was, of)
            && !was.value_type().reads_as(of)
        {
            return Ok(Err(Refusal::Failed {
                vgp: vertex.vgp(),
                failure: Failure::Mistyped,
            }));
        }
        // None there is none to take away.
        if was.is_some() || of.is_none() {
            self.own((vertex, What::Property(property.id())), change);
        }
        Ok(Ok(Applied::Valued(was)))
    }

    /// Makes `change`, which gives `vertex` `label` or takes it away.
    fn label(
        &mut self,
        gathered: &Gathered,
        change: &Change,
        (vertex, label): (GlobalVertexId, NodeLabel),
    ) -> Result<Result<Applied, Refusal>, GraphRead> {
        let labels = match self.read(gathered, &GraphRead::Labels(vertex))? {
            Ok(_) if label == GHOST => return Ok(Err(Refusal::ReservedLabel)),
            Ok(Found::Labels(labels)) => labels,
            Ok(_) => return Ok(Err(missing(vertex))),
            Err(refusal) => return Ok(Err(known(refusal))),
        };
        let applied = match (change, labels.contains(&label)) {
            (Change::AddNodeLabel { .. }, true) => Applied::Labeled(Labeled::Already),
            (Change::AddNodeLabel { .. }, false) => Applied::Labeled(Labeled::New),
            (_, true) => Applied::Unlabeled(Removed::Gone),
            (_, false) => Applied::Unlabeled(Removed::Absent),
        };
        if let Applied::Labeled(Labeled::New) | Applied::Unlabeled(Removed::Gone) = applied {
            self.own((vertex, What::Label(label.id())), change);
        }
        Ok(Ok(applied))
    }

    /// Whether `vertex` is there, or why not.
    fn vertex(
        &self,
        gathered: &Gathered,
        vertex: GlobalVertexId,
    ) -> Result<Result<(), Refusal>, GraphRead> {
        let labels = self.read(gathered, &GraphRead::Labels(vertex))?;
        Ok(labels.map(drop).map_err(known))
    }

    /// What to undo in what `read` found before the call for it to be what
    /// it finds after: an edge added is one to put back, and one removed is
    /// one to take away.
    fn changes_to(&self, read: &GraphRead) -> Vec<Done> {
        if read.is_of_its_own() {
            let owned = self.owned.iter();
            let told =
                owned.filter(|((of, what), _)| Some(*of) == read.vertex() && what.is_told_by(read));
            return told.filter_map(|(_, change)| reverse(change)).collect();
        }
        let at = |(ends, value): &Edge| {
            let sides = Side::of(&EdgeIntent::link(*ends), *value);
            sides.filter(|(vertex, _)| Some(*vertex) == read.vertex())
        };
        let added = self.added.iter().flat_map(at);
        let cut = self.cut.iter().flat_map(at);
        added
            .map(|(_, side)| Done::Removed(side))
            .chain(cut.map(|(_, side)| Done::Added(side)))
            .collect()
    }
}

/// The number `vgp` gave its next vertex, and the bytes it took: neither
/// any if its shard does not hold it yet.
fn room(gathered: &Gathered, vgp: Vgp) -> Result<(u32, u64), GraphRead> {
    let read = GraphRead::Room(vgp);
    Ok(match gathered.get(&read).ok_or(read)? {
        Ok(Found::Room { next, bytes }) => (*next, *bytes),
        _ => (0, 0),
    })
}

/// What takes `change`, to what a vertex has of its own, back once it is
/// undone.
const fn reverse(change: &Change) -> Option<Done> {
    match change {
        Change::SetProperty {
            property, value, ..
        } => Some(Done::Valued {
            property: property.id(),
            was: Some(*value),
        }),
        Change::RemoveProperty { property, .. } => Some(Done::Valued {
            property: property.id(),
            was: None,
        }),
        Change::AddNodeLabel { label, .. } => Some(Done::Unlabeled(*label)),
        Change::RemoveNodeLabel { label, .. } => Some(Done::Labeled(*label)),
        Change::AddNode { .. }
        | Change::PlaceNode { .. }
        | Change::AddEdge(_)
        | Change::AddEdgeWithValue { .. }
        | Change::RemoveEdge(_)
        | Change::RemoveEdgeWithValue { .. }
        | Change::RemoveNode(_) => None,
    }
}

/// That there is no `vertex`.
const fn missing(vertex: GlobalVertexId) -> Refusal {
    Refusal::Failed {
        vgp: vertex.vgp(),
        failure: Failure::Missing,
    }
}

/// `refusal` of a read, as a change is refused: a partition not held yet by
/// the shard of its keys is one with no vertex.
const fn known(refusal: Refusal) -> Refusal {
    if let Refusal::Unheld(vgp) = refusal {
        Refusal::Failed {
            vgp,
            failure: Failure::Missing,
        }
    } else {
        refusal
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::{Direction, EdgeLabel, NodeId, NodeLabel};
    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::Apart;
    use crate::change::Change;
    use crate::change::intents::EdgeIntents;
    use crate::change::place::Place;
    use crate::found::{Finding, Found};
    use crate::id::{Ends, GlobalVertexId, Tract, Vgp};
    use crate::partitions::apart::answer::Answer;
    use crate::partitions::apart::gathered::Gathered;
    use crate::partitions::draft::Draft;
    use crate::partitions::{Applied, Partitions, Removed};
    use crate::read::{GraphRead, Neighbors, Roster};
    use crate::refusal::{Failure, Refusal};
    use crate::removal::MOST_EDGES;
    use crate::value::{AnyProperty, EdgeValue, PropertyType, PropertyValue};

    const LABEL: EdgeLabel = EdgeLabel::new(3);

    fn vertex(vgp: u32, node: u32) -> GlobalVertexId {
        GlobalVertexId::new(Vgp::new(vgp), NodeId::new(node))
    }

    fn weighed(weight: u8) -> EdgeValue {
        EdgeValue::of(&u32::from(weight)).unwrap()
    }

    /// Two vertices in each of two partitions, one that is not there, and
    /// three that are if a call adds them where no ghost took their number.
    const VERTICES: [(u32, u32); 8] = [
        (1, 0),
        (1, 1),
        (2, 0),
        (2, 1),
        (2, 9),
        (1, 2),
        (2, 2),
        (2, 3),
    ];

    /// A graph of those vertices, and of `edges` between them.
    fn graph(edges: &[Change]) -> Partitions {
        let mut graph = Partitions::default();
        for vgp in [1, 1, 2, 2] {
            let node = Change::AddNode {
                vgp: Vgp::new(vgp),
                labels: vec![NodeLabel::new(1)],
            };
            assert!(graph.apply(&node).is_ok(), "a vertex");
        }
        for edge in edges {
            let _refused = graph.apply(edge);
        }
        graph
    }

    /// What `ask` comes to once every read it lacks is made of `graph`.
    fn told<T>(
        graph: &Partitions,
        gathered: &mut Gathered,
        mut ask: impl FnMut(&Gathered) -> Result<T, GraphRead>,
    ) -> T {
        loop {
            match ask(gathered) {
                Ok(told) => return told,
                Err(read) => {
                    assert_eq!(gathered.get(&read), None, "made once");
                    gathered.note(read, graph.read(&read));
                }
            }
        }
    }

    fn made(
        (graph, gathered): (&Partitions, &mut Gathered),
        apart: &mut Apart,
        change: &Change,
    ) -> Answer {
        told(graph, gathered, |gathered| apart.make(gathered, change))
    }

    /// `refusal`, but a ghost is told of as no vertex: beside the graph a
    /// call leaves ghosts where away from it there is nothing.
    fn plain(refusal: Refusal) -> Refusal {
        if let Refusal::Ghost(vertex) = refusal {
            super::missing(vertex)
        } else {
            refusal
        }
    }

    fn plainly(answer: Answer) -> Answer {
        if let Answer::Refused(refusal) = answer {
            Answer::Refused(plain(refusal))
        } else {
            answer
        }
    }

    /// `finding`, whatever order it is in.
    fn sorted(finding: Finding) -> Finding {
        finding.map_err(plain).map(|found| match found {
            Found::Neighbors(mut vertices) => {
                vertices.sort_unstable();
                Found::Neighbors(vertices)
            }
            Found::Edges(mut edges) => {
                edges.sort_unstable();
                Found::Edges(edges)
            }
            Found::Incident(mut edges) => {
                edges.sort_unstable();
                Found::Incident(edges)
            }
            other @ (Found::Room { .. }
            | Found::Degree(_)
            | Found::Between(_)
            | Found::Property(_)
            | Found::Properties(_)
            | Found::Labels(_)) => other,
        })
    }

    /// Every read of the vertices.
    fn reads() -> Vec<GraphRead> {
        let vertices = VERTICES.map(|(vgp, node)| vertex(vgp, node));
        let mut reads = Vec::new();
        for of in vertices {
            for direction in [Direction::Outgoing, Direction::Incoming] {
                let neighbors = Neighbors::new(of, LABEL, direction);
                reads.extend([
                    GraphRead::Neighbors(neighbors),
                    GraphRead::Edges(neighbors),
                    GraphRead::Degree(neighbors),
                ]);
            }
            reads.extend([
                GraphRead::Labels(of),
                GraphRead::Properties(of),
                GraphRead::Incident(of, u32::MAX),
            ]);
            reads.extend([0, 1, u16::MAX].map(|id| GraphRead::Property(of, AnyProperty::new(id))));
            reads.extend(vertices.map(|to| GraphRead::Between(Ends::new(of, LABEL, to))));
        }
        reads
    }

    /// Every vertex, and those of each label, a few to a page.
    fn rosters() -> [Roster; 3] {
        let all = Vgp::new(1)..=Vgp::new(2);
        [None, Some(0), Some(1)].map(|label| Roster::new(label.map(NodeLabel::new), all.clone(), 2))
    }

    /// All that `roster` finds in `graph`.
    fn listed(graph: &Partitions, roster: Roster) -> Vec<GlobalVertexId> {
        let page = |asked: &_| Ok::<_, ()>(graph.list(asked, |_| true));
        roster.whole(usize::MAX, page).unwrap().unwrap()
    }

    /// What `roster` finds after the changes of `apart` to `graph`, once
    /// the pages it lacks are read.
    fn listed_apart(
        (graph, gathered): (&Partitions, &mut Gathered),
        apart: &Apart,
        roster: Roster,
    ) -> Vec<GlobalVertexId> {
        loop {
            match apart.list(gathered, roster, usize::MAX) {
                Ok(listed) => return listed.unwrap(),
                Err(lacks) => {
                    // Of one partition, as a shard that holds no other is
                    // asked.
                    let first = *lacks.partitions().start();
                    let page = lacks.within(&(first..=first)).unwrap();
                    assert!(!gathered.has_listed(&page), "read once");
                    gathered.note_listed(page, graph.list(&page, |_| true));
                }
            }
        }
    }

    fn ends() -> impl Strategy<Value = Ends> {
        let one = || (0..40_usize).prop_map(|at| VERTICES.get(at % 9).map_or((1, 0), |of| *of));
        (one(), one())
            .prop_map(|(from, to)| Ends::new(vertex(from.0, from.1), LABEL, vertex(to.0, to.1)))
    }

    fn links() -> impl Strategy<Value = Change> {
        (ends(), 0..3_u8).prop_map(|(ends, weight)| Change::AddEdgeWithValue {
            ends,
            value: weighed(weight),
        })
    }

    /// Vertices of the two partitions, with a label twice or the ghosts'.
    fn nodes() -> impl Strategy<Value = Change> {
        let label = prop_oneof![8 => 0..2_u16, 1 => Just(u16::MAX)];
        (1..3_u32, vec(label.prop_map(NodeLabel::new), 0..3)).prop_map(|(vgp, labels)| {
            Change::AddNode {
                vgp: Vgp::new(vgp),
                labels,
            }
        })
    }

    fn changes() -> impl Strategy<Value = Change> {
        prop_oneof![
            4 => links(),
            4 => ends().prop_map(Change::RemoveEdge),
            4 => (ends(), 0..3_u8).prop_map(|(ends, weight)| Change::RemoveEdgeWithValue {
                ends,
                value: weighed(weight),
            }),
            6 => owned(),
            1 => ends().prop_map(|ends| Change::RemoveNode(ends.from())),
        ]
    }

    /// Changes to two labels and two properties of the vertices, and to the
    /// label and the property they may not have.
    fn owned() -> impl Strategy<Value = Change> {
        let one = (0..VERTICES.len()).prop_map(|at| VERTICES.get(at).map_or((1, 0), |of| *of));
        let id = prop_oneof![8 => 0..2_u16, 1 => Just(u16::MAX)];
        (one, id, 0..5_u8).prop_map(|((vgp, node), id, act)| {
            let vertex = vertex(vgp, node);
            let (label, property) = (NodeLabel::new(id), AnyProperty::new(id));
            match act {
                0 => Change::AddNodeLabel { vertex, label },
                1 => Change::RemoveNodeLabel { vertex, label },
                2 => Change::RemoveProperty {
                    vertex,
                    property,
                    of: PropertyType::of::<u32>().unwrap(),
                },
                more => Change::SetProperty {
                    vertex,
                    property,
                    value: PropertyValue::of(&u32::from(more)).unwrap(),
                },
            }
        })
    }

    proptest! {
        /// A call away from the graph is told what one beside it is, reads
        /// what it does, and leaves it so once its parts are carried out,
        /// each on its shard.
        #[test]
        fn a_call_apart_makes_what_one_beside_the_graph_does(
            // With no edge there is no ghost, and the vertices added are
            // among those the changes name.
            before in prop_oneof![vec(owned(), 0..8), vec(prop_oneof![links(), owned()], 0..14)],
            // First, for the edges added to leave no ghost before them.
            nodes in vec(nodes(), 0..4),
            changes in vec(changes(), 0..12),
        ) {
            let changes: Vec<Change> = nodes.into_iter().chain(changes).collect();
            let base = graph(&before);
            let mut beside = base.clone();
            let mut gathered = Gathered::default();
            let mut apart = Apart::default();
            for change in &changes {
                let answer = made((&base, &mut gathered), &mut apart, change);
                let told = Answer::from(beside.apply(change));
                prop_assert_eq!(plainly(answer), plainly(told), "{:?}", change);
            }
            for read in reads() {
                let finding = told(&base, &mut gathered, |gathered| apart.read(gathered, &read));
                prop_assert_eq!(sorted(finding), sorted(beside.read(&read)), "{:?}", read);
            }
            for roster in rosters() {
                let found = listed_apart((&base, &mut gathered), &apart, roster);
                prop_assert_eq!(found, listed(&beside, roster), "{:?}", roster);
            }
            let whole = apart.into_intents(&gathered).unwrap();
            prop_assert!(base.bears_out(&whole), "what it read");
            let mut shards = [(1, 2), (2, 1)].map(|(kept, other)| {
                let mut shard = base.clone();
                let other = Tract::of(Vgp::new(other));
                shard.release(&other.vgps()).unwrap();
                (Vgp::new(kept), shard)
            });
            for (held, shard) in &mut shards {
                let part = whole.share(|vgp| vgp == *held);
                prop_assert!(shard.bears_out(&part), "of its own");
                prop_assert!(shard.numbers(&part), "the next");
                prop_assert_eq!(shard.check_part(&part, []), Ok(()));
                *shard = reserving(shard, &part);
                for vertex in part.additions() {
                    prop_assert!(shard.fill(vertex).is_ok(), "kept");
                }
                for removal in part.removals() {
                    prop_assert!(shard.remove(removal).is_ok(), "checked");
                }
                for edge in part.iter() {
                    prop_assert!(shard.carry_out(edge).is_ok(), "checked");
                }
                for owned in part.owned() {
                    prop_assert!(shard.apply(owned).is_ok(), "checked");
                }
                for read in reads().iter().filter(|read| read.vgp() == *held) {
                    prop_assert_eq!(sorted(shard.read(read)), sorted(beside.read(read)));
                }
            }
        }
    }

    /// `graph` with the numbers kept of the vertices `part` adds.
    fn reserving(graph: &Partitions, part: &EdgeIntents) -> Partitions {
        let mut draft = Draft::over(graph);
        assert_eq!(draft.reserve(part), Ok(()));
        let drafted = draft.into_drafted();
        let mut graph = graph.clone();
        assert_eq!(drafted.adopt_into(&mut graph), []);
        graph
    }

    /// A call that adds a vertex to each of two partitions, one more to the
    /// first, and an edge between those of the first: what it added, and its
    /// whole transaction.
    fn growing(base: &Partitions) -> ([GlobalVertexId; 3], EdgeIntents) {
        let mut gathered = Gathered::default();
        let mut apart = Apart::default();
        let mut make = |change: &Change| made((base, &mut gathered), &mut apart, change);
        let labels = vec![NodeLabel::new(4), NodeLabel::new(2), NodeLabel::new(4)];
        let added = [1, 7, 1].map(|vgp| {
            let node = Change::AddNode {
                vgp: Vgp::new(vgp),
                labels: labels.clone(),
            };
            let answer = make(&node);
            let Answer::Applied(Applied::Added(vertex)) = answer else {
                panic!("{answer:?}");
            };
            vertex
        });
        let linked = make(&Change::AddEdge(Ends::new(added[0], LABEL, added[2])));
        assert_eq!(linked, Answer::Applied(Applied::Linked));
        assert_eq!(apart.last_added(), Some(added[2]));
        (added, apart.into_intents(&gathered).unwrap())
    }

    #[test]
    fn vertices_added_apart_keep_the_numbers_told_until_decided() {
        let base = graph(&[]);
        let (added, whole) = growing(&base);
        assert_eq!(added, [vertex(1, 2), vertex(7, 0), vertex(1, 3)]);
        assert!(base.numbers(&whole) && !whole.is_read_only(), "the next");
        assert_eq!(base.check_part(&whole, []), Ok(()));

        let mut kept = reserving(&base, &whole);
        assert!(!kept.numbers(&whole), "taken");
        let labels = added.map(GraphRead::Labels);
        for read in &labels {
            assert!(kept.read(read).is_err(), "no vertex yet");
            assert!(whole.changes(read), "one to come");
        }
        assert!(!whole.changes(&GraphRead::Room(Vgp::new(1))));
        let other = kept.apply(&Change::AddNode {
            vgp: Vgp::new(1),
            labels: Vec::new(),
        });
        assert_eq!(other, Ok(Applied::Added(vertex(1, 4))), "after them");

        let mut dropped = kept.clone();
        for addition in whole.additions() {
            assert_eq!(dropped.give_up(addition), Ok(()));
            assert!(dropped.give_up(addition).is_err(), "once");
            assert!(dropped.fill(addition).is_err(), "nor made");
        }
        for addition in whole.additions() {
            let effect = kept.fill(addition).unwrap();
            assert_eq!(effect.applied(), Applied::Added(addition));
            assert!(kept.fill(addition).is_err(), "once");
            assert!(kept.give_up(addition).is_err(), "a vertex");
        }
        for owned in whole.owned() {
            assert!(kept.apply(owned).is_ok(), "checked");
        }
        let given = vec![NodeLabel::new(2), NodeLabel::new(4)];
        for read in &labels {
            assert!(dropped.read(read).is_err(), "never one");
            assert_eq!(kept.read(read), Ok(Found::Labels(given.clone())));
        }
    }

    #[test]
    fn a_ghost_is_not_a_number_kept() {
        let base = graph(&[Change::AddEdge(Ends::new(
            vertex(1, 0),
            LABEL,
            vertex(2, 0),
        ))]);
        let mut kept = base;
        let between = Ends::new(vertex(1, 0), LABEL, vertex(1, 2));
        let none = Ok(Found::Between(Vec::new()));
        assert_eq!(kept.read(&GraphRead::Between(between)), none, "no vertex");
        let ghost = vertex(1, 2);
        assert!(kept.give_up(ghost).is_err() && kept.fill(ghost).is_err());
        assert!(kept.give_up(vertex(9, 0)).is_err(), "not held");
    }

    #[test]
    fn a_vertex_goes_where_there_is_room_as_it_was_told() {
        let (small, large) = (Vgp::new(1), Vgp::new(2));
        let mut gathered = Gathered::default();
        let place = Place::near([small, large, large], small);
        let node = Change::PlaceNode {
            place,
            labels: Vec::new(),
        };
        let mut apart = Apart::default();
        for (vgp, next, bytes) in [(small, 5, 0), (large, 9, 1 << 40)] {
            let lacks = apart.make(&gathered, &node);
            assert_eq!(lacks, Err(GraphRead::Room(vgp)));
            gathered.note(GraphRead::Room(vgp), Ok(Found::Room { next, bytes }));
        }
        let added = apart.make(&gathered, &node);
        assert_eq!(added, Ok(Answer::Applied(Applied::Added(vertex(1, 5)))));
        let seen = apart.into_intents(&gathered).unwrap();
        assert_eq!(seen.additions().count(), 1);
        assert!(
            !EdgeIntents::NONE
                .having_seen(gathered.sightings().unwrap())
                .reached()
                .any(|_| true)
        );
    }

    #[test]
    fn a_partition_out_of_numbers_takes_no_vertex() {
        let vgp = Vgp::new(1);
        let mut gathered = Gathered::default();
        let next = u32::MAX;
        gathered.note(GraphRead::Room(vgp), Ok(Found::Room { next, bytes: 0 }));
        let mut apart = Apart::default();
        apart.grown.push(vertex(1, 3));
        let labels = Vec::new();
        let full = apart.make(&gathered, &Change::AddNode { vgp, labels });
        let failure = Failure::Full;
        assert_eq!(full, Ok(Answer::Refused(Refusal::Failed { vgp, failure })));
    }

    #[test]
    fn a_value_read_as_another_type_is_not_taken_away() {
        let (here, property) = (vertex(1, 0), AnyProperty::new(0));
        let kept = PropertyValue::of(&1_u32).unwrap();
        let base = graph(&[Change::SetProperty {
            vertex: here,
            property,
            value: kept,
        }]);
        let mut gathered = Gathered::default();
        let mut apart = Apart::default();
        let of = PropertyType::of::<u64>().unwrap();
        let remove = |vertex| Change::RemoveProperty {
            vertex,
            property,
            of,
        };
        let answer = made((&base, &mut gathered), &mut apart, &remove(here));
        assert_eq!(answer, Answer::from(base.clone().apply(&remove(here))));
        let none = Answer::Applied(Applied::Valued(None));
        let beside = made((&base, &mut gathered), &mut apart, &remove(vertex(1, 1)));
        assert_eq!(beside, none, "one with none");
        let whole = apart.into_intents(&gathered).unwrap();
        assert!(whole.is_read_only() && !whole.is_empty());
    }

    #[test]
    fn a_value_of_another_type_is_refused_as_the_shard_prepares_it() {
        let property = AnyProperty::new(0);
        let set = |node, value| Change::SetProperty {
            vertex: vertex(1, node),
            property,
            value,
        };
        let long = PropertyValue::of(&1_u64).unwrap();
        let mut base = graph(&[set(0, PropertyValue::of(&1_u32).unwrap())]);
        let part = EdgeIntents::of(&set(1, long)).unwrap();
        let refused = base.check_part(&part, []);
        assert!(refused.is_err(), "of another type");
        assert_eq!(refused, base.apply(&set(1, long)).map(drop));
    }

    #[test]
    fn a_vertex_of_a_partition_not_held_is_missing() {
        let base = graph(&[]);
        let mut gathered = Gathered::default();
        let mut apart = Apart::default();
        let (here, away) = (vertex(1, 0), vertex(7, 0));
        let missing = Answer::Refused(Refusal::Failed {
            vgp: Vgp::new(7),
            failure: Failure::Missing,
        });
        for change in [
            Change::AddEdge(Ends::new(here, LABEL, away)),
            Change::RemoveEdge(Ends::new(away, LABEL, here)),
            Change::RemoveNode(away),
        ] {
            let answer = made((&base, &mut gathered), &mut apart, &change);
            assert_eq!(answer, missing, "{change:?}");
        }
        assert!(apart.into_intents(&gathered).unwrap().is_read_only());
    }

    #[test]
    fn a_vertex_of_too_many_edges_is_not_removed() {
        let here = vertex(1, 0);
        let answer = |edges: u32| {
            let mut gathered = Gathered::default();
            let to = |node| Ends::new(here, LABEL, vertex(2, node));
            let found = Found::Incident((0..edges).map(to).collect());
            let read = GraphRead::Incident(here, MOST_EDGES + 1);
            gathered.note(read, Ok(found));
            Apart::default().make(&gathered, &Change::RemoveNode(here))
        };
        assert_eq!(answer(MOST_EDGES), Ok(Answer::Applied(Applied::Removed)));
        let crowded = Answer::Refused(Refusal::Crowded(here));
        assert_eq!(answer(MOST_EDGES + 1), Ok(crowded));
    }

    #[test]
    fn the_edges_a_call_added_go_with_a_vertex_it_removes() {
        let (here, away) = (vertex(1, 0), vertex(2, 0));
        let base = graph(&[]);
        let mut gathered = Gathered::default();
        let mut run = |changes: &[Change]| {
            let mut apart = Apart::default();
            for change in changes {
                let answer = made((&base, &mut gathered), &mut apart, change);
                assert!(matches!(answer, Answer::Applied(_)), "{answer:?}");
            }
            apart.into_intents(&gathered).unwrap()
        };
        let remove = Change::RemoveNode(away);
        let into = Change::AddEdge(Ends::new(here, LABEL, away));
        let out = Change::AddEdge(Ends::new(away, LABEL, here));
        let after = run(&[into, out, remove.clone()]);
        assert_eq!(after, run(&[remove]), "as if it had added none");
    }

    #[test]
    fn an_edge_removed_before_its_vertex_is_lost_once() {
        let (here, away) = (vertex(1, 0), vertex(2, 0));
        let edge = |to| Ends::new(here, LABEL, to);
        let kept = Change::AddEdge(edge(vertex(2, 1)));
        let base = graph(&[Change::AddEdge(edge(away)), kept]);
        let mut gathered = Gathered::default();
        let mut apart = Apart::default();
        let degree = GraphRead::Degree(Neighbors::new(here, LABEL, Direction::Outgoing));
        for change in [Change::RemoveEdge(edge(away)), Change::RemoveNode(away)] {
            let answer = made((&base, &mut gathered), &mut apart, &change);
            assert!(matches!(answer, Answer::Applied(_)), "{answer:?}");
            let left = told(&base, &mut gathered, |known| apart.read(known, &degree));
            assert_eq!(left, Ok(Found::Degree(1)), "after {change:?}");
        }
    }

    #[test]
    fn some_of_the_edges_are_as_many_after_changes() {
        let edge = |to| Ends::new(vertex(1, 0), LABEL, vertex(2, to));
        let base = graph(&[Change::AddEdge(edge(0)), Change::AddEdge(edge(1))]);
        let mut gathered = Gathered::default();
        let mut apart = Apart::default();
        let some = GraphRead::Incident(vertex(1, 0), 1);
        let read =
            |by: &Apart, from: &mut Gathered| told(&base, from, |known| by.read(known, &some));
        let count = |finding: Finding| {
            let Ok(Found::Incident(edges)) = finding else {
                panic!("edges");
            };
            edges.len()
        };
        assert_eq!(count(read(&apart, &mut gathered)), 1);
        assert_eq!(gathered.reads().collect::<Vec<_>>(), [&some], "no more");
        let cut = Change::RemoveEdge(edge(0));
        let gone = Answer::Applied(Applied::Unlinked(Removed::Gone));
        assert_eq!(made((&base, &mut gathered), &mut apart, &cut), gone);
        assert_eq!(count(read(&apart, &mut gathered)), 1, "the other");
        let last = Change::RemoveNode(vertex(2, 1));
        let removed = Answer::Applied(Applied::Removed);
        assert_eq!(made((&base, &mut gathered), &mut apart, &last), removed);
        assert_eq!(count(read(&apart, &mut gathered)), 0);
        assert_ne!(apart.into_intents(&gathered), Ok(EdgeIntents::NONE));
    }
}
