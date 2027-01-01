//! The ways of several pairs of vertices in order, as far as the edges are known.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::hash::Hash;

use super::ground::Ground;
use super::ranked::{Found, Ranked};
use super::tree::Tree;
use super::{Cost, Priced, Wanted};
use crate::Side;
use crate::held::{Held, bytes_of};
use crate::parted::{Chosen, Once};

/// The ways that were found in order of each two vertices, over the edges known so far.
#[derive(Debug)]
pub(super) struct Ordered<V, E> {
    wanted: Wanted,
    chosen: Chosen,
    once: Once,
    ground: Ground<V, E>,
    found: BTreeMap<(V, V), Found<E>>,
}

impl<V: Copy + Ord + Hash, E: Copy + Ord + Hash> Ordered<V, E> {
    /// Nothing yet of the ways that are `wanted`, if they are in order.
    pub(super) fn new(wanted: Wanted) -> Option<Self> {
        let (chosen, once) = wanted.order()?;
        Some(Self {
            wanted,
            chosen,
            once,
            ground: Ground::default(),
            found: BTreeMap::new(),
        })
    }

    /// Adds the edges that were `told` of on `side`.
    pub(super) fn add(&mut self, side: Side, told: &Priced<V, E>) {
        self.ground.add(side, told);
    }

    /// Looks anew for the ways from the first to the second of each of `ends`, as long as what it
    /// holds `fits`.
    pub(super) fn look<F>(
        &mut self,
        ends: impl IntoIterator<Item = (V, V)>,
        mut fits: impl FnMut(Held) -> Result<(), F>,
    ) -> Result<(), F> {
        let mut near: BTreeMap<V, Tree<V, E>> = BTreeMap::new();
        let mut held = self.held();
        for (begin, end) in ends {
            let near = match near.entry(begin) {
                Entry::Occupied(near) => near.into_mut(),
                Entry::Vacant(entry) => {
                    let fits = |tree| fits(held.and(tree));
                    let tree = self.ground.around(begin, self.wanted, fits)?;
                    held = held.and(tree.held());
                    entry.insert(tree)
                }
            };
            held = self.between(near, (begin, end), (held, &mut fits))?;
        }
        Ok(())
    }

    /// Looks for the ways from `start` to all that `near`, the tree around it, came to, as long
    /// as what it holds `fits`.
    pub(super) fn look_around<F>(
        &mut self,
        start: V,
        near: &Tree<V, E>,
        mut fits: impl FnMut(Held) -> Result<(), F>,
    ) -> Result<(), F> {
        let all: BTreeSet<_> = near.vertices().map(|end| (start, end)).collect();
        let mut held = self.held();
        for pair in all {
            if !self.found.contains_key(&pair) {
                held = self.between(near, pair, (held, &mut fits))?;
            }
        }
        Ok(())
    }

    /// Looks for the ways between `ends`, where `near` is around the first of them, as long as
    /// that `fits` beside what is `held`. What is held then.
    fn between<F>(
        &mut self,
        near: &Tree<V, E>,
        ends: (V, V),
        (held, mut fits): (Held, impl FnMut(Held) -> Result<(), F>),
    ) -> Result<Held, F> {
        let ranked = Ranked::new((&self.ground, near), (self.wanted, self.once), ends);
        let found = ranked.ways(self.chosen, |more| fits(held.and(more)))?;
        let now = found.held();
        let before = self.found.insert(ends, found);
        let before = before.map_or_else(Held::default, |before| before.held());
        let held = held.without(before).and(now);
        fits(held)?;
        Ok(held)
    }

    /// What the last of the ways between `ends` costs, if there are as many as are chosen.
    pub(super) fn whole(&self, ends: (V, V)) -> Option<Cost> {
        self.found.get(&ends)?.whole(self.chosen)
    }

    /// The ways between `ends`, but no more than `most`.
    pub(super) fn ways(&self, ends: (V, V), most: usize) -> Vec<Vec<E>> {
        let found = self.found.get(&ends).map_or(&[][..], Found::ways);
        let ways = found.iter().map(|(_, way)| way.clone());
        ways.take(most).collect()
    }

    /// How much it holds: how many ways were found, and what all takes.
    pub(super) fn held(&self) -> Held {
        let pairs = bytes_of::<((V, V), Found<E>)>(self.found.len());
        let held = self.found.values().map(Found::held);
        held.fold(self.ground.held().and(Held::new(0, pairs)), Held::and)
    }
}
