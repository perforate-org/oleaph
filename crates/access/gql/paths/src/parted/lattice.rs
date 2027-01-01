//! Ways that have their beginnings in common.

use crate::held::bytes_of;

/// A way that was found.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Way<E> {
    edges: Vec<E>,
    ends: Vec<usize>,
}

impl<E> Way<E> {
    /// Its edges in order.
    #[must_use]
    pub fn edges(&self) -> &[E] {
        &self.edges
    }

    /// For each part but the last whose end is told apart, in order, after how
    /// many of the edges it ends.
    #[must_use]
    pub fn ends(&self) -> &[usize] {
        &self.ends
    }
}

/// What a way does next.
#[derive(Debug, Clone, Copy)]
pub(super) enum Step<E> {
    /// It takes an edge.
    Edge(E),
    /// It ends a part where that is told apart.
    End,
}

/// The number of a knot.
pub(super) type Knot = usize;

/// Knots, each with the steps that lead to it from others. Every way back to
/// the first is a different way.
#[derive(Debug)]
pub(super) struct Lattice<E> {
    knots: Vec<Vec<(Knot, Step<E>)>>,
    steps: usize,
}

impl<E: Copy + PartialEq> Lattice<E> {
    pub(super) const fn new() -> Self {
        Self {
            knots: Vec::new(),
            steps: 0,
        }
    }

    /// Adds a knot that `steps` lead to.
    pub(super) fn tie(&mut self, steps: Vec<(Knot, Step<E>)>) -> Knot {
        let knot = self.knots.len();
        self.steps = self.steps.saturating_add(steps.len());
        self.knots.push(steps);
        knot
    }

    /// How many knots and steps it holds.
    pub(super) const fn len(&self) -> usize {
        self.knots.len().saturating_add(self.steps)
    }

    /// How many bytes it takes.
    pub(super) const fn bytes(&self) -> usize {
        let knots = bytes_of::<Vec<(Knot, Step<E>)>>(self.knots.capacity());
        knots.saturating_add(bytes_of::<(Knot, Step<E>)>(self.steps))
    }

    fn back(&self, knot: Knot) -> &[(Knot, Step<E>)] {
        self.knots.get(knot).map_or(&[], Vec::as_slice)
    }

    /// The knots on the way to `last`, the last first, each with the edge that
    /// it was left by, if it is the only way.
    pub(super) fn only(&self, last: Knot) -> impl Iterator<Item = (Knot, Option<E>)> {
        let before = |knot: Knot| {
            let (near, step) = self.back(knot).first()?;
            let edge = match step {
                Step::Edge(edge) => Some(*edge),
                Step::End => None,
            };
            Some((*near, edge))
        };
        std::iter::successors(before(last), move |(knot, _)| before(*knot))
    }

    /// The ways to `knots`, those to the first before the others, but no more
    /// than `most`.
    pub(super) fn ways(&self, knots: &[Knot], most: usize) -> Vec<Way<E>> {
        let whole = |knot| (knot, Vec::new(), Vec::new());
        let mut open: Vec<_> = knots.iter().rev().copied().map(whole).collect();
        let mut ways = Vec::new();
        while ways.len() < most
            && let Some((knot, edges, ends)) = open.pop()
        {
            let back = self.back(knot);
            for (before, step) in back.iter().rev() {
                let (mut edges, mut ends) = (edges.clone(), ends.clone());
                match step {
                    Step::Edge(edge) => edges.push(*edge),
                    Step::End => ends.push(edges.len()),
                }
                open.push((*before, edges, ends));
            }
            if back.is_empty() {
                let length = edges.len();
                let ends = ends.into_iter().rev();
                ways.push(Way {
                    edges: edges.into_iter().rev().collect(),
                    ends: ends.map(|end| length.saturating_sub(end)).collect(),
                });
            }
        }
        ways
    }
}
