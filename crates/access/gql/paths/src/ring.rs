//! The shortest ways from a vertex back to itself.

use std::collections::HashMap;
use std::hash::Hash;
use std::mem;

use super::held::{Held, bytes_of};
use super::reached::Reached;
use super::{Kept, Lead};

/// Which edges a way back may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "edges have a direction or not")]
pub enum Taking {
    /// Edges one way only, so none leads straight back.
    OneWay,
    /// Edges either way, each of them once.
    EitherWay,
}

/// A vertex, and where edges are taken either way, the first edge of the way
/// to it: whoever comes back must not do so by the same.
type Place<V, E> = (V, Option<E>);

/// Of how many ways to a vertex, no two of which begin alike, it is enough to
/// know to find one ring: whichever edge leads back, one of them began with
/// another.
const ENOUGH: usize = 2;

/// A search for the shortest ways from a vertex back to it that take at least
/// one edge.
#[derive(Debug)]
pub struct Ring<V, E> {
    root: V,
    taking: Taking,
    kept: Kept,
    most: Option<usize>,
    length: usize,
    outermost: Vec<Place<V, E>>,
    reached: Reached<Place<V, E>, E>,
    /// How many places there are at each vertex, where only some are kept.
    places: HashMap<V, usize>,
    /// The edges that lead back, and from where.
    closing: Vec<(E, Place<V, E>)>,
}

impl<V: Copy + Ord + Hash, E: Copy + Ord + Hash> Ring<V, E> {
    /// A search from `root`, for ways of at most `most` edges.
    #[must_use]
    pub fn new(root: V, taking: Taking, kept: Kept, most: Option<usize>) -> Self {
        Self {
            root,
            taking,
            kept,
            most,
            length: 0,
            outermost: vec![(root, None)],
            reached: Reached::at((root, None)),
            places: HashMap::new(),
            closing: Vec::new(),
        }
    }

    /// The vertices whose edges are to be known next, in order; none when it
    /// is over.
    pub fn wanted(&self) -> impl Iterator<Item = V> {
        let is_over = !self.closing.is_empty() || self.most.is_some_and(|most| self.length >= most);
        let wanted = self.outermost.iter().filter(move |_| !is_over);
        wanted.map(|(vertex, _)| *vertex)
    }

    /// How much it holds.
    #[must_use]
    pub fn held(&self) -> Held {
        let outermost = bytes_of::<Place<V, E>>(self.outermost.len());
        let places = bytes_of::<(V, usize)>(self.places.capacity());
        let closing = bytes_of::<(E, Place<V, E>)>(self.closing.len());
        let beside = outermost.saturating_add(places).saturating_add(closing);
        self.reached.held().and(Held::new(0, beside))
    }

    /// Goes on with the edges that lead from each vertex that was wanted, and
    /// the vertices at their other ends.
    pub fn found(&mut self, lead: &Lead<V, E>) {
        let Self {
            root,
            taking,
            kept,
            places,
            closing,
            ..
        } = self;
        let outermost = mem::take(&mut self.outermost);
        let steps = outermost.iter().flat_map(|near| {
            let steps = lead.get(&near.0).into_iter().flatten();
            // The first edge leads back to the root only the way it came.
            let steps = steps.filter(|(edge, _)| near.1 != Some(*edge));
            steps.map(|(edge, far)| (*edge, *near, *far))
        });
        let on = steps.filter_map(|(edge, near, far)| {
            if far == *root {
                closing.push((edge, near));
                return None;
            }
            let first = match taking {
                Taking::OneWay => None,
                Taking::EitherWay => near.1.or(Some(edge)),
            };
            Some((edge, near, (far, first)))
        });
        let is_wanted = |(vertex, _): &Place<V, E>| {
            if *kept == Kept::All {
                return true;
            }
            let times = places.entry(*vertex).or_default();
            let is_wanted = *times < ENOUGH;
            if is_wanted {
                *times = times.saturating_add(1);
            }
            is_wanted
        };
        self.outermost = self.reached.grow(*kept, on, is_wanted);
        self.length = self.length.saturating_add(1);
    }

    /// The shortest ways back, each as its edges in order, but no more than
    /// `most` of them.
    #[must_use]
    pub fn ways(&self, most: usize) -> Vec<Vec<E>> {
        let closing = self.closing.iter();
        let rests = closing.map(|(edge, place)| (vec![*edge], *place)).collect();
        self.reached.ways(rests, self.kept.of(most))
    }
}
