//! The edges that a search for ways in order knows.

use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;

use super::tree::Tree;
use super::{Apart, Cost, Priced, Wanted};
use crate::Side;
use crate::held::{Held, bytes_in_order, bytes_of};

/// The edges that are known, each once, whichever end told of it.
#[derive(Debug)]
pub(super) struct Ground<V, E> {
    ahead: Priced<V, E>,
    /// What each edge to a vertex costs, by where it comes from.
    back: HashMap<V, Back<V, E>>,
    /// What the edges take.
    bytes: usize,
}

/// What each edge to a vertex costs, by where it comes from.
type Back<V, E> = BTreeMap<(E, V), Cost>;

impl<V, E> Default for Ground<V, E> {
    fn default() -> Self {
        Self {
            ahead: HashMap::new(),
            back: HashMap::new(),
            bytes: 0,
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
            let known = bytes_in_order::<((E, V), Cost)>(back.len());
            if back.insert((edge, from), cost).is_none() {
                let ahead = self.ahead.entry(from).or_default();
                let room = ahead.capacity();
                ahead.push((edge, cost, to));
                let more = ahead.capacity().saturating_sub(room);
                let more = bytes_of::<(E, Cost, V)>(more);
                let back = bytes_in_order::<((E, V), Cost)>(back.len());
                let more = more.saturating_add(back.saturating_sub(known));
                self.bytes = self.bytes.saturating_add(more);
            }
        }
    }

    /// How much they take.
    pub(super) fn held(&self) -> Held {
        let ahead = bytes_of::<(V, Vec<(E, Cost, V)>)>(self.ahead.capacity());
        let back = bytes_of::<(V, Back<V, E>)>(self.back.capacity());
        Held::new(0, self.bytes.saturating_add(ahead).saturating_add(back))
    }

    /// The edges that lead to `vertex`, each with where it comes from, and what each costs.
    pub(super) fn back(&self, vertex: V) -> impl Iterator<Item = ((E, V), Cost)> {
        let back = self.back.get(&vertex).into_iter().flatten();
        back.map(|(edge, cost)| (*edge, *cost))
    }

    /// What `edge` to `vertex` costs, with where it comes from; nothing if there is none.
    pub(super) fn cost(&self, vertex: V, edge: &(E, V)) -> Cost {
        let cost = self.back.get(&vertex).and_then(|back| back.get(edge));
        cost.copied().unwrap_or(Cost::NOTHING)
    }

    /// How near each vertex is to `start`, for ways that are `wanted`, as long as what it holds
    /// of that `fits`.
    pub(super) fn around<F>(
        &self,
        start: V,
        wanted: Wanted,
        fits: impl FnMut(Held) -> Result<(), F>,
    ) -> Result<Tree<V, E>, F> {
        let mut tree = Tree::at(start, Apart::Nothing, wanted);
        let all: Vec<_> = self.ahead.keys().copied().collect();
        tree.read(&all, &self.ahead, fits)?;
        Ok(tree)
    }
}
