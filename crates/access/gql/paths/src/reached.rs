//! How a search came to where it is.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::hash::Hash;
use std::mem;

use super::Kept;
use super::held::{Held, bytes_of};

/// Edges, the last of a way first, and the place that the first of the way sets
/// out from.
pub(super) type Rest<P, E> = (Vec<E>, P);

/// The places a search reached, each with the edges that it was reached by
/// first and the places that these come from.
#[derive(Debug)]
pub(super) struct Reached<P, E> {
    places: HashMap<P, Vec<(E, P)>>,
    /// How many edges these were reached by, all together.
    steps: usize,
}

impl<P: Clone + Ord + Hash, E: Copy> Reached<P, E> {
    /// Nothing but `root`, which no edge led to.
    pub(super) fn at(root: P) -> Self {
        Self::of([root])
    }

    /// Nothing but `roots`, which no edge led to.
    pub(super) fn of(roots: impl IntoIterator<Item = P>) -> Self {
        let places = roots.into_iter().map(|root| (root, Vec::new()));
        Self {
            places: places.collect(),
            steps: 0,
        }
    }

    /// Those that `steps` lead to and nothing did before: an edge, the place
    /// it comes from and the one it leads to. Only those stay that are `wanted`,
    /// which is asked of each until it is, and of several edges to one those that
    /// are `kept`. They are in order.
    pub(super) fn grow(
        &mut self,
        kept: Kept,
        steps: impl IntoIterator<Item = (E, P, P)>,
        mut wanted: impl FnMut(&P) -> bool,
    ) -> Vec<P> {
        let mut new: HashMap<P, Vec<(E, P)>> = HashMap::new();
        for (edge, near, far) in steps {
            if self.has(&far) {
                continue;
            }
            let to = match new.entry(far) {
                Entry::Occupied(_) if kept == Kept::One => continue,
                Entry::Occupied(to) => to.into_mut(),
                Entry::Vacant(to) if wanted(to.key()) => {
                    // Most are reached by one.
                    to.insert(Vec::with_capacity(1))
                }
                Entry::Vacant(_) => continue,
            };
            to.push((edge, near));
            self.steps = self.steps.saturating_add(1);
        }
        let mut places: Vec<_> = new.keys().cloned().collect();
        places.sort_unstable();
        // The last of them are often most of them.
        let mut both = [mem::take(&mut self.places), new];
        both.sort_by_key(HashMap::len);
        let [fewer, mut most] = both;
        most.extend(fewer);
        self.places = most;
        places
    }

    /// Whether it has `place`.
    pub(super) fn has(&self, place: &P) -> bool {
        self.places.contains_key(place)
    }

    /// How much it holds.
    pub(super) fn held(&self) -> Held {
        let places = bytes_of::<(P, Vec<(E, P)>)>(self.places.capacity());
        let steps = bytes_of::<(E, P)>(self.steps);
        Held::new(self.places.len(), places.saturating_add(steps))
    }

    /// All of them.
    pub(super) fn places(&self) -> impl Iterator<Item = P> {
        self.places.keys().cloned()
    }

    /// The ways from the root that end like one of `rests`, each as its edges
    /// in order, but no more than `most`. The rests are as long as each other
    /// and of places at one distance.
    pub(super) fn ways(&self, rests: Vec<Rest<P, E>>, most: usize) -> Vec<Vec<E>> {
        let mut ways = rests;
        ways.truncate(most);
        loop {
            let longer = ways.iter().flat_map(|(way, place)| {
                let steps = self.places.get(place).into_iter().flatten();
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
