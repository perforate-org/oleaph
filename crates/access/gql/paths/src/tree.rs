//! What is known of the graph around a vertex.

use std::hash::Hash;

use super::held::{Held, bytes_of};
use super::reached::Reached;
use super::{Kept, Lead};

/// The vertices around one, by how many edges away they are.
#[derive(Debug)]
pub(super) struct Tree<V, E> {
    /// Those at each distance, in order.
    layers: Vec<Vec<V>>,
    reached: Reached<V, E>,
}

impl<V: Copy + Ord + Hash, E: Copy> Tree<V, E> {
    /// Nothing but `root`.
    pub(super) fn at(root: V) -> Self {
        Self {
            layers: vec![vec![root]],
            reached: Reached::at(root),
        }
    }

    /// How far it reaches.
    pub(super) const fn radius(&self) -> usize {
        self.layers.len().saturating_sub(1)
    }

    /// Those at `distance`, in order; none that it did not reach yet.
    pub(super) fn layer(&self, distance: usize) -> &[V] {
        self.layers.get(distance).map_or(&[], Vec::as_slice)
    }

    /// Those whose edges lead on.
    pub(super) fn frontier(&self) -> &[V] {
        self.layer(self.radius())
    }

    /// Reaches one edge further, by the edges `lead`.
    pub(super) fn grow(&mut self, kept: Kept, lead: &Lead<V, E>) {
        let frontier = self.layers.last().into_iter().flatten();
        let steps = frontier.flat_map(|near| {
            let steps = lead.get(near).into_iter().flatten();
            steps.map(|(edge, far)| (*edge, *near, *far))
        });
        let layer = self.reached.grow(kept, steps, |_| true);
        self.layers.push(layer);
    }

    /// The ways from the root to `vertex`, but no more than `most`.
    pub(super) fn ways(&self, vertex: V, most: usize) -> Vec<Vec<E>> {
        self.reached.ways(vec![(Vec::new(), vertex)], most)
    }

    /// How much it holds.
    pub(super) fn held(&self) -> Held {
        let reached = self.reached.held();
        // Each is in a layer as well.
        reached.and(Held::new(0, bytes_of::<V>(reached.vertices())))
    }

    /// Whether it reaches `vertex`.
    pub(super) fn has(&self, vertex: V) -> bool {
        self.reached.has(&vertex)
    }

    /// Every vertex that it reaches.
    pub(super) fn vertices(&self) -> impl Iterator<Item = V> {
        self.reached.places()
    }
}
