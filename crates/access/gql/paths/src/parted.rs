//! The shortest ways that have several parts, each of which takes edges of its
//! own kind.
//!
//! The parts are of one way: which way is the shortest is told of all edges
//! together. A way is at a vertex and so far along the parts, and from there
//! it goes on in the same ways however it came. So a search needs no more ways
//! to such a place than are wanted to where they end, and there is an end to it
//! even where there is none to the edges of a part (the product of the graph
//! and the pattern, as in arXiv 2204.11137; which ways are the same, as in
//! arXiv 2112.06217).
//!
//! One way through the graph may be parted in several ways. Where nothing tells
//! them apart it is to be found once, so a knot of the search stands for all
//! that a way may be so far along at once.
//!
//! Where all ways are to end at one vertex, a search from both ends goes first,
//! which leaves aside what parts ask of where others ended. It tells how many
//! edges are left at least from anywhere, and a way that has too many left to be
//! one of the shortest is not gone on with (as in arXiv 2408.08227, and arXiv
//! 2412.13888 where conditions are left aside). If there are too few ways of the
//! length that this was told for, it is told for longer ones.
//!
//! Where a part reads where another ended, whoever answers tells what it reads
//! ([`Seen`]): ways that differ in the vertex but not in that go on alike, and one
//! with which the later parts do wherever they do with another, and which is no
//! longer, serves for that.

mod ball;
mod both;
mod known;
mod lattice;
mod left;
mod onward;
mod part;
mod tally;

use std::collections::{BTreeSet, HashMap};
use std::hash::Hash;

use self::both::Both;
use self::known::Known;
pub use self::lattice::Way;
use self::onward::Onward;
pub use self::part::{Asked, At, Part, Read, Seen, Told};
pub use self::tally::Chosen;
use crate::Held;

/// What a way may come to only once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "the modes of a path in GQL")]
pub enum Once {
    /// Nothing: it may come to anything again.
    Nothing,
    /// Each edge.
    Edges,
    /// Each vertex, but it may end where it began.
    Inner,
    /// Each vertex.
    Vertices,
}

/// Where ways are looked for, and which.
#[derive(Debug, Clone)]
pub struct Sought<V> {
    start: V,
    aims: Option<BTreeSet<V>>,
    chosen: Chosen,
    once: Once,
}

impl<V: Copy + Ord> Sought<V> {
    /// The ways that are `chosen` of those from `start` to each vertex.
    #[must_use]
    pub const fn from(start: V, chosen: Chosen) -> Self {
        Self {
            start,
            aims: None,
            chosen,
            once: Once::Nothing,
        }
    }

    /// Those to `aims` alone.
    #[must_use]
    pub fn to(self, aims: impl IntoIterator<Item = V>) -> Self {
        Self {
            aims: Some(aims.into_iter().collect()),
            ..self
        }
    }

    /// Those that come only `once` to some things.
    #[must_use]
    pub fn coming(self, once: Once) -> Self {
        Self { once, ..self }
    }

    /// Where the ways begin and end, if they all do so at one vertex.
    fn ends(&self) -> Option<(V, V)> {
        let mut aims = self.aims.iter().flatten();
        let aim = aims.next()?;
        aims.next().is_none().then_some((self.start, *aim))
    }
}

/// What a search does when it is to go on.
#[derive(Debug, Clone, Copy)]
enum Turn {
    Steps,
    /// It has no steps to take, or does not know them yet.
    Ends,
}

/// A search for ways of several parts from one vertex.
#[derive(Debug)]
pub struct Parted<V, E, S: Seen> {
    known: Known<V, E, S>,
    /// The search from both ends, which tells how far it is to where all ways end,
    /// if they end at one vertex.
    both: Option<Both<V, S>>,
    /// The search for the ways, once that is told.
    onward: Option<Onward<V, E, S>>,
    parts: Vec<Part>,
    sought: Sought<V>,
}

impl<V: Copy + Ord + Hash, E: Copy + Ord, S: Seen> Parted<V, E, S> {
    /// A search for what is `sought`, of ways of `parts`.
    #[must_use]
    pub fn new(parts: impl IntoIterator<Item = Part>, sought: Sought<V>) -> Self {
        let parts: Vec<_> = parts.into_iter().collect();
        let both = sought.ends().map(|ends| Both::new(&parts, ends));
        let onward = both.is_none();
        let onward = onward.then(|| Onward::new(parts.clone(), sought.clone(), None));
        let mut search = Self {
            known: Known::new(),
            both,
            onward,
            parts,
            sought,
        };
        search.go_on();
        search
    }

    /// Where the edges that a part takes are to be known next.
    #[must_use]
    pub const fn wanted(&self) -> &BTreeSet<At<V, S>> {
        self.known.wanted()
    }

    /// Of which vertices it is to be known next whether a part may end there.
    #[must_use]
    pub const fn doubted(&self) -> &BTreeSet<At<V, S>> {
        self.known.doubted()
    }

    /// Whether nothing is to be known any more.
    #[must_use]
    pub fn is_over(&self) -> bool {
        self.known.is_enough()
    }

    /// How much it holds: its vertices and the steps between them, and the bytes
    /// of these and of all that it knows of the graph.
    #[must_use]
    pub fn held(&self) -> Held {
        let both = self.both.as_ref();
        let both = both.map(|both| Held::new(both.held(), both.bytes()));
        let onward = self.onward.as_ref();
        let onward = onward.map(|onward| Held::new(onward.held(), onward.bytes()));
        let known = Held::new(0, self.known.bytes());
        known
            .and(both.unwrap_or_default())
            .and(onward.unwrap_or_default())
    }

    /// Goes on with the `edges` where they were wanted, each with the vertex at
    /// its other end, and what later parts read of the vertex where a part `ends`
    /// that was in doubt. No edges are where none are told, and no part ends there.
    pub fn found(&mut self, edges: HashMap<At<V, S>, Vec<(E, V)>>, ends: HashMap<At<V, S>, S>) {
        self.known.learn(edges, ends);
        self.go_on();
    }

    /// Goes on as far as what is known allows.
    fn go_on(&mut self) {
        while matches!(self.look(), Turn::Ends) {
            let both = self.both.as_mut();
            let left = both.and_then(|both| both.go_on(&mut self.known));
            if left.is_none() {
                return;
            }
            let onward = Onward::new(self.parts.clone(), self.sought.clone(), left);
            self.onward = Some(onward);
        }
    }

    /// Goes on with the search for the ways, which ends in vain if it is not told
    /// yet how far it is to go for them.
    fn look(&mut self) -> Turn {
        let Some(onward) = &mut self.onward else {
            return Turn::Ends;
        };
        onward.go_on(&mut self.known);
        if !self.known.is_enough() || !onward.is_short() {
            return Turn::Steps;
        }
        // What was sought in vain is not to be sought again for little more.
        let had = onward.held();
        self.onward = None;
        if let Some(both) = &mut self.both {
            both.outgrow(had);
        }
        Turn::Ends
    }

    /// The vertices that a way was found to, in order.
    #[must_use]
    pub fn reached(&self) -> Vec<V> {
        self.onward.iter().flat_map(Onward::reached).collect()
    }

    /// The ways that were found to `end`, the short before the long, but no
    /// more than `most`.
    #[must_use]
    pub fn ways(&self, end: V, most: usize) -> Vec<Way<E>> {
        let onward = self.onward.as_ref();
        onward.map_or_else(Vec::new, |onward| onward.ways(end, most))
    }
}

#[cfg(test)]
mod tests;
