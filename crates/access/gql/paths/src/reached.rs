//! How a search came to where it is.

use std::collections::HashMap;
use std::hash::Hash;

use super::Kept;

/// Edges, the last of a way first, and the place that the first of the way sets
/// out from.
pub(super) type Rest<P, E> = (Vec<E>, P);

/// The places a search reached, each with the edges that it was reached by
/// first and the places that these come from.
#[derive(Debug)]
pub(super) struct Reached<P, E>(HashMap<P, Vec<(E, P)>>);

impl<P: Clone + Ord + Hash, E: Copy> Reached<P, E> {
    /// Nothing but `root`, which no edge led to.
    pub(super) fn at(root: P) -> Self {
        Self::of([root])
    }

    /// Nothing but `roots`, which no edge led to.
    pub(super) fn of(roots: impl IntoIterator<Item = P>) -> Self {
        Self(roots.into_iter().map(|root| (root, Vec::new())).collect())
    }

    /// Those that `steps` lead to and nothing did before: an edge, the place
    /// it comes from and the one it leads to. Of several edges to one, those
    /// stay that are `kept`. They are in order.
    pub(super) fn grow(
        &mut self,
        kept: Kept,
        steps: impl IntoIterator<Item = (E, P, P)>,
    ) -> Vec<P> {
        let mut new: HashMap<P, Vec<(E, P)>> = HashMap::new();
        for (edge, near, far) in steps.into_iter().filter(|(.., far)| !self.has(far)) {
            let to = new.entry(far).or_default();
            if kept == Kept::All || to.is_empty() {
                to.push((edge, near));
            }
        }
        let mut places: Vec<_> = new.keys().cloned().collect();
        places.sort_unstable();
        self.0.extend(new);
        places
    }

    /// Whether it has `place`.
    pub(super) fn has(&self, place: &P) -> bool {
        self.0.contains_key(place)
    }

    /// How many it has.
    pub(super) fn len(&self) -> usize {
        self.0.len()
    }

    /// All of them.
    pub(super) fn places(&self) -> impl Iterator<Item = P> {
        self.0.keys().cloned()
    }

    /// The ways from the root that end like one of `rests`, each as its edges
    /// in order, but no more than `most`. The rests are as long as each other
    /// and of places at one distance.
    pub(super) fn ways(&self, rests: Vec<Rest<P, E>>, most: usize) -> Vec<Vec<E>> {
        let mut ways = rests;
        ways.truncate(most);
        loop {
            let longer = ways.iter().flat_map(|(way, place)| {
                let steps = self.0.get(place).into_iter().flatten();
                steps.map(|(edge, near)| ([way.as_slice(), &[*edge]].concat(), near.clone()))
            });
            let longer: Vec<_> = longer.take(most).collect();
            // They all come to the root together.
            if longer.is_empty() {
                let whole = ways.into_iter().map(|(way, _)| way.into_iter().rev());
                return whole.map(Iterator::collect).collect();
            }
            ways = longer;
        }
    }
}
