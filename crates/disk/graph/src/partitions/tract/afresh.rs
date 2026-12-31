//! The graph of a tract cut from another, written afresh while the tract goes
//! on with the graph of the whole.
//!
//! A tract has at once what it needs to go on: the graph of the whole, whose
//! pages the two sides of the cut share until one changes them. That holds
//! the vertices of the other side too, so beside it the tract writes a graph
//! of what is its own, some nodes at a time, and takes that in its place once
//! it has all.
//!
//! A node of the old graph is reached once it was copied. The fresh graph has
//! a vertex once its node is reached, and an edge once the nodes at both its
//! ends are, whoever's they are: so an edge is copied with the later of the
//! two. A change goes to the old graph, and to the fresh one if what it is of
//! was reached. A node added to the old graph since is reached from the
//! first, as nothing of it is left to copy.
//!
//! The nodes with many edges go first. Of theirs, few lead to one another,
//! and each of the others comes with the node at its far end: so however many
//! edges a node has, few are copied at a time.
//!
//! `specs/halves` is the protocol, and proves that the two graphs say alike.

use lara_graph::low_level::{LowLevel, NodeState};
use lara_graph::memory::Memory;
use lara_graph::{Direction, EdgeLabel, Graph, NodeId, OpenError};

use crate::id::{Ends, GlobalVertexId, Tract};
use crate::intent::EdgeIntent;
use crate::partitions::Error;
use crate::partitions::tract::contents::{self, Columns, Own};
use crate::partitions::tract::edges;
use crate::partitions::tract::named::Named;
use crate::partitions::tract::names::degree;
use crate::partitions::tract::reached::{Reached, Turn};
use crate::value::EdgeValue;

/// How many edges a node has that goes before those with fewer.
const MANY: u64 = 1 << 10;

/// How many edges looked at take as long as one written.
const LINKED: u32 = 1 << 5;

/// Whether a graph written afresh is whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a graph is whole or is not: there is no third"
)]
pub enum Writing {
    /// Some of it is left to write.
    On,
    /// It took the place of the one it was written from.
    Done,
}

/// What is copied at a time.
struct Step {
    /// The properties that vertices of the old graph may have.
    columns: Columns,
    /// The edges to add.
    links: Vec<EdgeIntent>,
}

/// A graph written afresh, and how far it got.
#[derive(Debug, Clone)]
pub(super) struct Afresh<M: Memory> {
    fresh: Named<M>,
    reached: Reached<M>,
}

impl<M: Memory + PartialEq> PartialEq for Afresh<M> {
    fn eq(&self, other: &Self) -> bool {
        self.reached == other.reached && self.fresh == other.fresh
    }
}

impl<M: Memory> Afresh<M> {
    /// `tract`'s, with nothing yet of the first `count` nodes of the old graph.
    ///
    /// # Errors
    ///
    /// [`Error::Graph`] when its memory cannot grow to hold an empty graph.
    pub(super) fn begin(tract: Tract, count: u32) -> Result<Self, Error>
    where
        M: Default,
    {
        let reached = Reached::begin(count).map_err(|_| Error::Graph {
            vgp: tract.first(),
            source: lara_graph::Error::AddressSpaceExhausted,
        })?;
        Ok(Self::new(Named::new(tract, empty(tract)?)?, reached))
    }

    /// `fresh`, which has what `reached` says.
    pub(super) const fn new(fresh: Named<M>, reached: Reached<M>) -> Self {
        Self { fresh, reached }
    }

    /// How far it got.
    pub(super) const fn reached(&self) -> &Reached<M> {
        &self.reached
    }

    /// The fresh graph, to add a vertex to.
    pub(super) const fn fresh_mut(&mut self) -> &mut Named<M> {
        &mut self.fresh
    }

    /// The fresh graph.
    pub(super) const fn fresh(&self) -> &Named<M> {
        &self.fresh
    }

    /// The fresh graph, if every one of `nodes` was reached.
    pub(super) fn reaching(&mut self, nodes: &[NodeId]) -> Option<&mut Named<M>> {
        let reached = nodes.iter().all(|node| self.reached.has(*node));
        reached.then_some(&mut self.fresh)
    }

    /// The fresh graph, once it has all.
    pub(super) fn into_fresh(self) -> Named<M> {
        self.fresh
    }

    /// Writes on from `old`, the graph of the whole that the tract goes by:
    /// about as much as it takes to look at `most` nodes and edges, and at
    /// least a node.
    ///
    /// # Errors
    ///
    /// [`Error::Graph`] when the old graph is damaged or the fresh one has no
    /// room.
    pub(super) fn write(&mut self, old: &Named<M>, most: u32) -> Result<Writing, Error> {
        let mut step = Step {
            columns: Columns::of(old.graph()),
            links: Vec::new(),
        };
        let mut work = 0_u32;
        let mut writing = Writing::On;
        while work < most {
            let Some(turn) = self.reached.turn() else {
                writing = Writing::Done;
                break;
            };
            let (node, copies) = match turn {
                Turn::Rest(node) => (node, !self.reached.is_many(node)),
                Turn::Many(node) => (node, degree(old.graph(), NodeId::new(node)) >= MANY),
            };
            if copies {
                let took = self.copy(old, NodeId::new(node), &mut step)?;
                work = work.saturating_add(took);
            }
            if copies && matches!(turn, Turn::Many(_)) {
                self.reached.reach(node);
            }
            self.reached.pass();
            work = work.saturating_add(1);
        }
        // Many at once take less than each by itself.
        let links: Vec<_> = step.links.iter().enumerate().collect();
        if self.fresh.link_all(&links).is_empty() {
            Ok(writing)
        } else {
            Err(Error::Graph {
                vgp: self.fresh.names().tract().first(),
                source: lara_graph::Error::AddressSpaceExhausted,
            })
        }
    }

    /// Copies `node` of `old`, and has its edges to those reached among
    /// the links of `step`: how much that took, by the edges looked at.
    fn copy(&mut self, old: &Named<M>, node: NodeId, step: &mut Step) -> Result<u32, Error> {
        let (view, graph) = (old.view(), old.graph());
        if LowLevel::new(graph).node_state(node) != Ok(NodeState::Live) {
            return Ok(0);
        }
        if old.holds(node) {
            let vertex = view.vertex(node)?;
            let here = view.check(vertex, node)?;
            let labels = contents::node_labels(graph, here)?;
            self.fresh.receive(vertex, &labels)?;
            self.fresh.mark(old.numbered(vertex.vgp()))?;
            for (property, value) in step.columns.values(graph, here)? {
                let _none = self.fresh.change(vertex, Own::Set(property, value))?;
            }
        } else if let Some(vertex) = old.bare(node) {
            // A partition's marker comes with the first node of it, so that
            // one kept is told from it.
            self.fresh.mark(old.numbered(vertex.vgp()))?;
            if old.names().is_kept(vertex) {
                self.fresh.keep(vertex)?;
            }
        }
        let before = step.links.len();
        let mut looked = 0_u32;
        for (label, direction) in edges::kinds(graph, node) {
            let to = |other, value| Ok::<_, Error>((other, value));
            let found = edges::directed(graph, node, label, direction, to)?;
            looked = looked.saturating_add(u32::try_from(found.len()).unwrap_or(u32::MAX));
            let copied = found.into_iter();
            for (other, value) in
                copied.filter(|(far, _)| self.comes_with(old, node, direction, *far))
            {
                let (one, other) = (view.vertex(node)?, view.vertex(other)?);
                step.links
                    .push(link(ends(one, label, direction, other), value));
            }
        }
        let linked = step.links.len().saturating_sub(before);
        let linked = u32::try_from(linked).unwrap_or(u32::MAX);
        Ok(looked.saturating_add(linked.saturating_mul(LINKED)))
    }

    /// Whether an edge in `direction` from `node` of `old`, which is copied
    /// now, to `other` is copied with it: one of a vertex that lives here,
    /// if `other` was reached. A loop goes as it leaves.
    fn comes_with(
        &self,
        old: &Named<M>,
        node: NodeId,
        direction: Direction,
        other: NodeId,
    ) -> bool {
        if other != node {
            return self.reached.has(other) && (old.holds(node) || old.holds(other));
        }
        match direction {
            Direction::Outgoing | Direction::Undirected => old.holds(node),
            Direction::Incoming => false,
        }
    }
}

/// The ends of an edge of `label` in `direction` from `one` to `other`.
const fn ends(
    one: GlobalVertexId,
    label: EdgeLabel,
    direction: Direction,
    other: GlobalVertexId,
) -> Ends {
    match direction {
        // No change adds one that goes neither way.
        Direction::Outgoing | Direction::Undirected => Ends::new(one, label, other),
        Direction::Incoming => Ends::new(other, label, one),
    }
}

/// Adds an edge `ends` that carries `value`.
fn link(ends: Ends, value: Option<EdgeValue>) -> EdgeIntent {
    value.map_or_else(
        || EdgeIntent::link(ends),
        |value| EdgeIntent::link_with_value(ends, value),
    )
}

/// An empty graph, for `tract`.
///
/// # Errors
///
/// [`Error::Graph`] when its memory cannot grow to hold one.
pub(in crate::partitions) fn empty<M: Memory + Default>(tract: Tract) -> Result<Graph<M>, Error> {
    Graph::init(M::default()).map_err(|error| Error::Graph {
        vgp: tract.first(),
        source: match error {
            OpenError::Format(source) => source,
            // Empty memory is always formatted, never read.
            OpenError::NotAGraph
            | OpenError::Corrupt
            | OpenError::Damaged
            | OpenError::UnsupportedVersion(_)
            | _ => lara_graph::Error::Corrupt,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::Vgp;
    use crate::partitions::memory::SharedMemory;

    const TRACT: Tract = Tract::of(Vgp::new(0));

    /// A graph with a vertex of so many edges for each of `degrees`, each
    /// edge to a vertex of another graph.
    fn old(degrees: &[u64]) -> Named<SharedMemory> {
        let mut old = Named::new(TRACT, empty(TRACT).unwrap()).unwrap();
        for degree in degrees {
            let from = old.add(Vgp::new(0), &[]).unwrap();
            for number in 0..*degree {
                let number = NodeId::new(u32::try_from(number).unwrap());
                let to = GlobalVertexId::new(Vgp::new(1), number);
                old.link(Ends::new(from, EdgeLabel::new(1), to), None)
                    .unwrap();
            }
        }
        old
    }

    /// Nothing written yet of `old`.
    fn begun(old: &Named<SharedMemory>) -> Afresh<SharedMemory> {
        let count = u32::try_from(old.graph().node_count()).unwrap();
        Afresh::begin(TRACT, count).unwrap()
    }

    #[test]
    fn a_node_is_looked_at_twice_at_a_time() {
        let old = old(&[0, 0, 0]);
        let mut afresh = begun(&old);
        // Each of the three, and the marker of their partition.
        for step in 0..8 {
            assert_eq!(afresh.write(&old, 1), Ok(Writing::On), "step {step}");
        }
        assert_eq!(afresh.write(&old, 1), Ok(Writing::Done));
    }

    #[test]
    fn those_with_many_edges_go_first() {
        let old = old(&[1, MANY - 1, MANY, MANY + 1]);
        let mut afresh = begun(&old);
        while matches!(afresh.reached().turn(), Some(Turn::Many(_))) {
            let _on: Writing = afresh.write(&old, 1).unwrap();
        }
        let first = (0..4).map(|number| {
            let vertex = GlobalVertexId::new(Vgp::new(0), NodeId::new(number));
            afresh.fresh().names().node(vertex).is_some()
        });
        assert_eq!(first.collect::<Vec<_>>(), [false, false, true, true]);
    }

    #[test]
    fn two_are_the_same_that_got_as_far_and_have_the_same() {
        let old = old(&[0]);
        let none = begun(&old);
        let mut further = none.clone();
        let _on: Writing = further.write(&old, 1).unwrap();
        assert_eq!(none, none.clone());
        assert_ne!(none, further, "one looked at a node");
        let mut more = none.clone();
        let _vertex = more.fresh_mut().add(Vgp::new(0), &[]).unwrap();
        assert_ne!(none, more, "one has a vertex");
    }
}
