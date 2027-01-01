//! The ways of several pairs of vertices in order, as far as the edges are known.

use std::collections::{BTreeMap, BTreeSet};
use std::hash::Hash;

use super::ground::Ground;
use super::ranked::{Found, Ranked};
use super::tree::Tree;
use super::{Cost, Priced, Wanted};
use crate::Side;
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

    /// Looks anew for the ways from the first to the second of each of `ends`.
    pub(super) fn look(&mut self, ends: impl IntoIterator<Item = (V, V)>) {
        let mut near: BTreeMap<V, Tree<V, E>> = BTreeMap::new();
        for (begin, end) in ends {
            let around = || self.ground.around(begin, self.wanted);
            let near = near.entry(begin).or_insert_with(around);
            let found = self.between(near, (begin, end));
            let _before = self.found.insert((begin, end), found);
        }
    }

    /// Looks for the ways from `start` to all that `near`, the tree around it, came to.
    pub(super) fn look_around(&mut self, start: V, near: &Tree<V, E>) {
        let all: BTreeSet<_> = near.vertices().map(|end| (start, end)).collect();
        let unknown = all
            .into_iter()
            .filter(|pair| !self.found.contains_key(pair));
        let found = unknown.map(|pair| (pair, self.between(near, pair)));
        let found: Vec<_> = found.collect();
        self.found.extend(found);
    }

    /// The ways between `ends`, where `near` is around the first of them.
    fn between(&self, near: &Tree<V, E>, ends: (V, V)) -> Found<E> {
        Ranked::new((&self.ground, near), (self.wanted, self.once), ends).ways(self.chosen)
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

    /// How much was found.
    pub(super) fn held(&self) -> usize {
        let held = self.found.values().map(Found::held);
        held.fold(0, usize::saturating_add)
    }
}
