//! What a search knows of the graph, and what it is to know next.

use std::collections::{BTreeSet, HashMap};
use std::hash::Hash;
use std::mem;

use super::part::{At, May, Part, Seen};
use crate::Side;
use crate::held::bytes_of;

/// Edges by where they are taken, each with the vertex at its other end.
pub(super) type Lead<V, E, S> = HashMap<At<V, S>, Vec<(E, V)>>;

/// The edges at vertices, and whether parts may end there, as far as that was
/// asked; and what else is.
#[derive(Debug)]
pub(super) struct Known<V, E, S> {
    edges: Lead<V, E, S>,
    /// Those that were taken against the ways, by the part and the vertex that
    /// the ways take them from.
    turned: HashMap<(usize, V), Vec<(E, V)>>,
    /// What is read of a vertex by later parts where one may end; nothing where
    /// none may.
    ends: HashMap<At<V, S>, Option<S>>,
    wanted: BTreeSet<At<V, S>>,
    doubted: BTreeSet<At<V, S>>,
    /// How many bytes the edges take, and what is asked and read, beside the
    /// places for them.
    beside: usize,
}

impl<V: Copy + Ord + Hash, E: Copy + Ord, S: Seen> Known<V, E, S> {
    pub(super) fn new() -> Self {
        Self {
            edges: HashMap::new(),
            turned: HashMap::new(),
            ends: HashMap::new(),
            wanted: BTreeSet::new(),
            doubted: BTreeSet::new(),
            beside: 0,
        }
    }

    /// How many bytes it takes.
    pub(super) fn bytes(&self) -> usize {
        let edges = bytes_of::<(At<V, S>, Vec<(E, V)>)>(self.edges.capacity());
        let turned = bytes_of::<((usize, V), Vec<(E, V)>)>(self.turned.capacity());
        let ends = bytes_of::<(At<V, S>, Option<S>)>(self.ends.capacity());
        let asked = self.wanted.len().saturating_add(self.doubted.len());
        let all = [edges, turned, ends, bytes_of::<At<V, S>>(asked)];
        all.into_iter().fold(self.beside, usize::saturating_add)
    }

    /// Asks for the edges where `at` says, unless they are known.
    pub(super) fn want(&mut self, at: At<V, S>) {
        if !self.edges.contains_key(&at) {
            let _new = self.wanted.insert(at);
        }
    }

    /// The edges where `at` says, as far as they are known. If they were not
    /// asked for, those are that came to light from their other ends.
    pub(super) fn edges(&self, at: &At<V, S>) -> &[(E, V)] {
        let turned = || self.turned.get(&(at.part(), at.vertex()));
        let edges = self.edges.get(at).or_else(turned);
        edges.map_or(&[], Vec::as_slice)
    }

    /// Whether `part` may end where `at` says; it may not if nothing is known.
    pub(super) fn may(&self, at: &At<V, S>, part: Part) -> May<S> {
        if !part.is_asked() {
            return May::End;
        }
        let seen = self.ends.get(at).cloned().flatten();
        seen.map_or(May::Not, May::Leaving)
    }

    /// Whether `part` may end where `at` says. If that is not known it is asked,
    /// and the part may unless something later hangs on the answer.
    pub(super) fn might(&mut self, at: At<V, S>, part: Part) -> May<S> {
        if !part.is_asked() || self.ends.contains_key(&at) {
            return self.may(&at, part);
        }
        let _new = self.doubted.insert(at);
        if part.is_apart() { May::End } else { May::Not }
    }

    /// Where edges are asked for.
    pub(super) const fn wanted(&self) -> &BTreeSet<At<V, S>> {
        &self.wanted
    }

    /// Where it is asked whether a part may end.
    pub(super) const fn doubted(&self) -> &BTreeSet<At<V, S>> {
        &self.doubted
    }

    /// Whether nothing is asked.
    pub(super) fn is_enough(&self) -> bool {
        self.wanted.is_empty() && self.doubted.is_empty()
    }

    /// Has the `edges` that were found where `at` says be known from their other
    /// ends too, if they were taken against the ways.
    fn turn(&mut self, at: &At<V, S>, edges: &[(E, V)]) {
        if at.side() == Side::Begin || !at.is_plain() {
            return;
        }
        self.beside = self.beside.saturating_add(size_of_val(edges));
        for (edge, near) in edges {
            let turned = self.turned.entry((at.part(), *near)).or_default();
            turned.push((*edge, at.vertex()));
        }
    }

    /// Learns the answers to all that is asked: no edges, and no, where none are
    /// told.
    pub(super) fn learn(&mut self, mut edges: Lead<V, E, S>, mut ends: HashMap<At<V, S>, S>) {
        for at in mem::take(&mut self.wanted) {
            let found = edges.remove(&at).unwrap_or_default();
            self.turn(&at, &found);
            let bytes = size_of_val(found.as_slice()).saturating_add(at.beside());
            self.beside = self.beside.saturating_add(bytes);
            let _none = self.edges.insert(at, found);
        }
        for at in mem::take(&mut self.doubted) {
            let may = ends.remove(&at);
            let bytes = may.as_ref().map_or(0, Seen::bytes);
            let bytes = bytes.saturating_add(at.beside());
            self.beside = self.beside.saturating_add(bytes);
            let _none = self.ends.insert(at, may);
        }
    }
}
