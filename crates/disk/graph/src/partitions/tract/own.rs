//! The vertices of one partition in the graph of its tract: which node each
//! is, by its number, and what number the next one has.

use std::collections::BTreeSet;
use std::ops::RangeInclusive;

use lara_graph::NodeId;

use crate::partitions::tract::dense::Dense;

/// What a vertex weighs, in bytes, and what each edge at it does.
///
/// A graph of a million vertices and ten million edges between them, each at
/// two, takes 141 MiB.
const VERTEX: u64 = 64;
const END: u64 = 4;

/// The vertices of a partition.
///
/// Its numbers are given in turn, and none is given twice, whichever vertices
/// went since. The graph says which is next by a node of its own, the marker.
#[derive(Debug, Clone, Default)]
pub(super) struct Own {
    /// The node of each vertex, and of each kept for one, by its number.
    nodes: Dense<NodeId>,
    /// The numbers kept for vertices of parts not decided yet.
    kept: BTreeSet<u32>,
    /// The number of the vertex added next, and the node that says so.
    next: u32,
    marker: Option<NodeId>,
    /// How many vertices there are, and how many ends of edges are at them.
    vertices: u32,
    ends: u64,
}

impl Own {
    /// The number of the vertex added next.
    pub(super) const fn next(&self) -> u32 {
        self.next
    }

    /// The node that says which number is next.
    pub(super) const fn marker(&self) -> Option<NodeId> {
        self.marker
    }

    /// Whether it is said already that `next` is next, or one after it.
    pub(super) const fn is_past(&self, next: u32) -> bool {
        self.marker.is_some() && next <= self.next
    }

    /// Has `marker` say that `next` is next, unless one is said to be that is
    /// past it.
    pub(super) const fn mark(&mut self, next: u32, marker: NodeId) {
        if !self.is_past(next) {
            self.next = next;
            self.marker = Some(marker);
        }
    }

    /// Has `node` be for `number`, which no node is: the last of those says
    /// which is next, and those before it are kept.
    pub(super) fn bare(&mut self, number: u32, node: NodeId) {
        if self.is_past(number) {
            self.keep(number, node);
        } else {
            let before = self.marker.map(|marker| (self.next, marker));
            self.mark(number, node);
            if let Some((one, marker)) = before {
                self.keep(one, marker);
            }
        }
    }

    /// Whether its marker is past every vertex, and every number kept.
    pub(super) fn is_numbered(&self) -> bool {
        let past = self.nodes.range(self.next..=u32::MAX).next();
        self.marker.is_some() && past.is_none()
    }

    /// The node of the vertex `number`, or the one kept for it.
    pub(super) fn node(&self, number: u32) -> Option<NodeId> {
        self.nodes.get(number)
    }

    /// Whether `number` is kept for a vertex.
    pub(super) fn is_kept(&self, number: u32) -> bool {
        self.kept.contains(&number)
    }

    /// Has `node` be the vertex `number`, whether or not it was kept for it.
    pub(super) fn settle(&mut self, number: u32, node: NodeId) {
        self.nodes.insert(number, node);
        let _was: bool = self.kept.remove(&number);
        self.vertices = self.vertices.saturating_add(1);
    }

    /// Keeps `node` for the vertex `number`.
    pub(super) fn keep(&mut self, number: u32, node: NodeId) {
        self.nodes.insert(number, node);
        let _new: bool = self.kept.insert(number);
    }

    /// Has no node be the vertex `number`, nor be kept for it.
    pub(super) fn remove(&mut self, number: u32) {
        if self.nodes.get(number).is_none() {
            return;
        }
        self.nodes.remove(number);
        if !self.kept.remove(&number) {
            self.vertices = self.vertices.saturating_sub(1);
        }
    }

    /// Notes that `count` ends of edges came to its vertices.
    pub(super) const fn meet(&mut self, count: u64) {
        self.ends = self.ends.saturating_add(count);
    }

    /// Notes that `count` ends of edges left its vertices.
    pub(super) const fn part(&mut self, count: u64) {
        self.ends = self.ends.saturating_sub(count);
    }

    /// How many vertices there are.
    pub(super) const fn vertices(&self) -> u32 {
        self.vertices
    }

    /// The bytes that its vertices and their edges take, about: as each copy
    /// of the graph counts them alike.
    pub(super) fn weight(&self) -> u64 {
        let vertices = u64::from(self.vertices).saturating_mul(VERTEX);
        vertices.saturating_add(self.ends.saturating_mul(END))
    }

    /// Whether nothing is left that says it ever had a vertex.
    pub(super) fn is_empty(&self) -> bool {
        self.vertices == 0 && self.marker.is_none() && self.kept.is_empty()
    }

    /// The vertices among `numbers`, ascending, each with its node.
    pub(super) fn vertices_in(
        &self,
        numbers: RangeInclusive<u32>,
    ) -> impl Iterator<Item = (u32, NodeId)> + '_ {
        let nodes = self.nodes.range(numbers);
        nodes.filter(|(number, _)| !self.is_kept(*number))
    }

    /// Lets go of the node that says which number is next, and of those kept:
    /// each with the number it stands for.
    pub(super) fn unmark(&mut self) -> Vec<(u32, NodeId)> {
        let kept = std::mem::take(&mut self.kept).into_iter();
        let mut bare = Vec::new();
        for number in kept {
            bare.extend(self.nodes.get(number).map(|node| (number, node)));
            self.nodes.remove(number);
        }
        bare.extend(self.marker.take().map(|marker| (self.next, marker)));
        self.next = 0;
        bare
    }
}

#[cfg(test)]
mod tests {
    use super::Own;
    use lara_graph::NodeId;

    #[test]
    fn its_marker_is_past_every_vertex_or_it_is_damaged() {
        let mut own = Own::default();
        own.settle(3, NodeId::new(1));
        assert!(!own.is_numbered(), "no marker");
        own.mark(4, NodeId::new(2));
        assert!(own.is_numbered());
        own.settle(4, NodeId::new(3));
        assert!(!own.is_numbered(), "one where the next would be");
    }

    #[test]
    fn it_is_empty_until_a_vertex_a_marker_or_a_number_is_in_it() {
        let node = NodeId::new(1);
        assert!(Own::default().is_empty());
        let fills: [fn(&mut Own, NodeId); 3] = [
            |own, at| own.settle(0, at),
            |own, at| own.mark(1, at),
            |own, at| own.keep(0, at),
        ];
        for fill in fills {
            let mut own = Own::default();
            fill(&mut own, node);
            assert!(!own.is_empty());
        }
    }
}
