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

use std::collections::{BTreeMap, BTreeSet};

use crate::change::Change;
use crate::id::{Ends, GlobalVertexId, Vgp};
use crate::intent::{EdgeIntent, EdgeIntents};
use crate::partitions::answer::Answer;
use crate::partitions::past::{Done, undone};
use crate::partitions::removal::{MOST_EDGES, Side};
use crate::partitions::{Applied, Removed};
use crate::read::GraphRead;
use crate::read::found::{Finding, Found, TooMany};
use crate::read::gathered::Gathered;
use crate::refusal::{Failure, Refusal};
use crate::removal::Removal;
use crate::value::EdgeValue;

/// The changes a call made to a graph it runs away from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Apart {
    /// The edges it added and did not remove since.
    added: Vec<Edge>,
    /// Those it removed that were there before it.
    cut: Vec<Edge>,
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
    /// ones it had not removed already.
    edges: Vec<Ends>,
}

/// Why a call could not make a change away from the graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "whoever runs the call makes the read, or stops"
)]
pub enum Unmade {
    /// It takes this read, not made yet.
    Lacks(GraphRead),
    /// It is no change to an edge, nor the removal of a vertex: those alone
    /// can be made away from the graph.
    Beyond,
}

impl Apart {
    /// What `read` finds after the changes made, of a graph `gathered` tells
    /// of.
    ///
    /// # Errors
    ///
    /// The read to make first.
    pub fn read(&self, gathered: &Gathered, read: &GraphRead) -> Result<Finding, GraphRead> {
        let vertex = read.vertex();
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
        let mut finding = gathered.get(&whole).cloned().ok_or(whole)?;
        if let Ok(found) = &mut finding {
            self.drop_gone(read, found);
            undone(read, found, changes.iter());
        }
        Ok(finding)
    }

    /// Makes `change`: what the graph would answer. A change the graph has no
    /// room for, or of an edge that carries a value of another type than
    /// those like it, is found out only as the shards prepare it.
    ///
    /// # Errors
    ///
    /// Why it could not be made; nothing changed then.
    pub fn make(&mut self, gathered: &Gathered, change: &Change) -> Result<Answer, Unmade> {
        let made = match change {
            Change::AddEdge(ends) => self.add(gathered, (*ends, None)),
            Change::AddEdgeWithValue { ends, value } => self.add(gathered, (*ends, Some(*value))),
            Change::RemoveEdge(ends) => self.cut(gathered, *ends),
            Change::RemoveNode(vertex) => self.remove(gathered, *vertex),
            Change::AddNode { .. }
            | Change::PlaceNode { .. }
            | Change::SetProperty { .. }
            | Change::RemoveProperty { .. }
            | Change::AddNodeLabel { .. }
            | Change::RemoveNodeLabel { .. } => return Err(Unmade::Beyond),
        };
        made.map(|made| made.map_or_else(Answer::Refused, Answer::Applied))
            .map_err(Unmade::Lacks)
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
        let cut = cut.map(|(ends, _)| EdgeIntent::unlink(*ends));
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
        Ok(intents.having_seen(seen))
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

    /// Removes the edge `ends` that carries the least.
    fn cut(
        &mut self,
        gathered: &Gathered,
        ends: Ends,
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
        let Some(least) = values.into_iter().next() else {
            return Ok(Ok(Applied::Unlinked(Removed::Absent)));
        };
        let edge = (ends, least);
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
        let read = GraphRead::Incident(vertex, MOST_EDGES.saturating_add(1));
        let before = match gathered.get(&read).ok_or(read)? {
            Ok(Found::Incident(edges)) => edges,
            Ok(_) => return Ok(Err(missing(vertex))),
            Err(refusal) => return Ok(Err(known(*refusal))),
        };
        if u32::try_from(before.len()).map_or(true, |count| count > MOST_EDGES) {
            return Ok(Err(Refusal::Crowded(vertex)));
        }
        let others = |ends: &Ends| [ends.from().vgp(), ends.to().vgp()];
        let reach = before.iter().flat_map(others).collect();
        let mut cut: Vec<Ends> = self.cut.iter().map(|(ends, _)| *ends).collect();
        let edges = before.iter().copied().filter(|ends| {
            let already = cut.iter().position(|cut| cut == ends);
            already.map(|at| cut.swap_remove(at)).is_none() && self.touched_by_gone(*ends).is_none()
        });
        let gone = Gone {
            reach,
            edges: edges.collect(),
        };
        self.added
            .retain(|(ends, _)| ends.from() != vertex && ends.to() != vertex);
        let _new = self.gone.insert(vertex, gone);
        Ok(Ok(Applied::Removed))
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
        let at = |(ends, value): &Edge| {
            let sides = Side::of(&EdgeIntent::link(*ends), *value);
            sides.filter(|(vertex, _)| *vertex == read.vertex())
        };
        let added = self.added.iter().flat_map(at);
        let cut = self.cut.iter().flat_map(at);
        added
            .map(|(_, side)| Done::Removed(side))
            .chain(cut.map(|(_, side)| Done::Added(side)))
            .collect()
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

    use super::{Apart, Unmade};
    use crate::change::Change;
    use crate::id::{Ends, GlobalVertexId, Vgp};
    use crate::intent::EdgeIntents;
    use crate::partitions::answer::Answer;
    use crate::partitions::removal::MOST_EDGES;
    use crate::partitions::{Applied, Partitions, Removed};
    use crate::read::found::{Finding, Found};
    use crate::read::gathered::Gathered;
    use crate::read::{GraphRead, Neighbors};
    use crate::refusal::{Failure, Refusal};
    use crate::value::EdgeValue;

    const LABEL: EdgeLabel = EdgeLabel::new(3);

    fn vertex(vgp: u16, node: u32) -> GlobalVertexId {
        GlobalVertexId::new(Vgp::new(vgp), NodeId::new(node))
    }

    fn weighed(weight: u8) -> EdgeValue {
        EdgeValue::of(&u32::from(weight)).unwrap()
    }

    /// Two vertices in each of two partitions, and one that is not there.
    const VERTICES: [(u16, u32); 5] = [(1, 0), (1, 1), (2, 0), (2, 1), (2, 9)];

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
        told(graph, gathered, |gathered| {
            apart.make(gathered, change).map_err(|unmade| match unmade {
                Unmade::Lacks(read) => read,
                Unmade::Beyond => panic!("a change to an edge"),
            })
        })
    }

    /// `finding`, whatever order it is in.
    fn sorted(finding: Finding) -> Finding {
        finding.map(|found| match found {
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
            other @ (Found::Degree(_)
            | Found::Between(_)
            | Found::Property(_)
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
            reads.extend([GraphRead::Labels(of), GraphRead::Incident(of, u32::MAX)]);
            reads.extend(vertices.map(|to| GraphRead::Between(Ends::new(of, LABEL, to))));
        }
        reads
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

    fn changes() -> impl Strategy<Value = Change> {
        prop_oneof![
            4 => links(),
            4 => ends().prop_map(Change::RemoveEdge),
            1 => ends().prop_map(|ends| Change::RemoveNode(ends.from())),
        ]
    }

    proptest! {
        /// A call away from the graph is told what one beside it is, reads
        /// what it does, and leaves it so once its parts are carried out,
        /// each on its shard.
        #[test]
        fn a_call_apart_makes_what_one_beside_the_graph_does(
            before in vec(links(), 0..10),
            changes in vec(changes(), 0..8),
        ) {
            let base = graph(&before);
            let mut beside = base.clone();
            let mut gathered = Gathered::default();
            let mut apart = Apart::default();
            for change in &changes {
                let answer = made((&base, &mut gathered), &mut apart, change);
                prop_assert_eq!(answer, Answer::from(beside.apply(change)), "{:?}", change);
            }
            for read in reads() {
                let finding = told(&base, &mut gathered, |gathered| apart.read(gathered, &read));
                prop_assert_eq!(sorted(finding), sorted(beside.read(&read)), "{:?}", read);
            }
            let whole = apart.into_intents(&gathered).unwrap();
            prop_assert!(base.bears_out(&whole), "what it read");
            let mut shards = [(1, 2), (2, 1)].map(|(kept, other)| {
                let mut shard = base.clone();
                drop(shard.release(Vgp::new(other)));
                (Vgp::new(kept), shard)
            });
            for (held, shard) in &mut shards {
                let part = whole.share(|vgp| vgp == *held);
                prop_assert!(shard.bears_out(&part), "of its own");
                prop_assert_eq!(shard.check_part(&part, []), Ok(()));
                for removal in part.removals() {
                    prop_assert!(shard.remove(removal).is_ok(), "checked");
                }
                for edge in part.iter() {
                    prop_assert!(shard.carry_out(edge).is_ok(), "checked");
                }
                for read in reads().iter().filter(|read| read.vgp() == *held) {
                    prop_assert_eq!(sorted(shard.read(read)), sorted(beside.read(read)));
                }
            }
        }
    }

    #[test]
    fn a_change_to_what_a_vertex_has_is_beyond_a_call_apart() {
        let node = Change::AddNode {
            vgp: Vgp::new(1),
            labels: Vec::new(),
        };
        let made = Apart::default().make(&Gathered::default(), &node);
        assert_eq!(made, Err(Unmade::Beyond));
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
