//! The edges that a search for ways in order knows.

use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;

use super::tree::Tree;
use super::{Apart, Cost, Priced, Wanted};
use crate::Side;

/// The edges that are known, each once, whichever end told of it.
#[derive(Debug)]
pub(super) struct Ground<V, E> {
    ahead: Priced<V, E>,
    /// What each edge to a vertex costs, by where it comes from.
    back: HashMap<V, BTreeMap<(E, V), Cost>>,
}

impl<V, E> Default for Ground<V, E> {
    fn default() -> Self {
        Self {
            ahead: HashMap::new(),
            back: HashMap::new(),
        }
    }
}

impl<V: Copy + Ord + Hash, E: Copy + Ord + Hash> Ground<V, E> {
    /// Adds the edges that were `told` of on `side`.
    pub(super) fn add(&mut self, side: Side, told: &Priced<V, E>) {
        let told = told
            .iter()
            .flat_map(|(vertex, steps)| steps.iter().map(move |step| (*vertex, *step)));
        for (vertex, (edge, cost, far)) in told {
            let (from, to) = match side {
                Side::Begin => (vertex, far),
                Side::End => (far, vertex),
            };
            let back = self.back.entry(to).or_default();
            if back.insert((edge, from), cost).is_none() {
                self.ahead.entry(from).or_default().push((edge, cost, to));
            }
        }
    }

    /// The edges that lead to `vertex`, each with where it comes from, and what each costs.
    pub(super) fn back(&self, vertex: V) -> impl Iterator<Item = ((E, V), Cost)> {
        let back = self.back.get(&vertex).into_iter().flatten();
        back.map(|(edge, cost)| (*edge, *cost))
    }

    /// How many edges lead to `vertex`.
    pub(super) fn degree(&self, vertex: V) -> usize {
        self.back.get(&vertex).map_or(0, BTreeMap::len)
    }

    /// What `edge` to `vertex` costs, with where it comes from; nothing if there is none.
    pub(super) fn cost(&self, vertex: V, edge: &(E, V)) -> Cost {
        let cost = self.back.get(&vertex).and_then(|back| back.get(edge));
        cost.copied().unwrap_or(Cost::NOTHING)
    }

    /// How near each vertex is to `start`, for ways that are `wanted`.
    pub(super) fn around(&self, start: V, wanted: Wanted) -> Tree<V, E> {
        let mut tree = Tree::at(start, Apart::Nothing, wanted);
        let all: Vec<_> = self.ahead.keys().copied().collect();
        tree.read(&all, &self.ahead);
        tree
    }
}
