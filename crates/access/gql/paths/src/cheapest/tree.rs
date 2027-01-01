//! What is known of the graph around a vertex, by what it costs to come to each.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::Hash;

use super::{Apart, Cost, Kept, Priced, Wanted};

/// Of how many ways to a vertex, no two of which begin alike, it is enough to know to find a
/// way back: whichever edge that ends with, one of them began with another.
const ENOUGH: usize = 2;

/// A vertex, and by which of the ways to it that are told apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct Spot<V, E> {
    vertex: V,
    /// How many edges the ways to it have, as far as that counts.
    long: usize,
    /// The edge that they begin with, where that counts.
    first: Option<E>,
}

impl<V: Copy + Eq, E: Copy + Eq> Spot<V, E> {
    pub(super) const fn vertex(&self) -> V {
        self.vertex
    }

    /// How many edges the ways here have, as far as that counts.
    pub(super) const fn long(&self) -> usize {
        self.long
    }

    /// Whether it is where its tree begins, which is at `root`.
    pub(super) fn is_root(&self, root: V) -> bool {
        self.vertex == root && self.long == 0 && self.first.is_none()
    }

    /// Whether a way here and one to `other`, at the same vertex, make one.
    pub(super) fn goes_with(&self, other: &Self) -> bool {
        self.first.is_none() || self.first != other.first
    }

    /// Whether a way here, `edge`, and then one to `other` the other way round make one: a way
    /// back to where it began does not end with the edge that it began with.
    pub(super) fn goes_on(&self, edge: E, other: &Self) -> bool {
        let is_one_edge = self.first.is_none() && other.first.is_none();
        is_one_edge || self.first.unwrap_or(edge) != other.first.unwrap_or(edge)
    }
}

/// The cheapest ways to a spot.
#[derive(Debug)]
struct Arrival<V, E> {
    cost: Cost,
    /// Their last edges, and the spots that these come from; none where the tree begins.
    from: Vec<(E, Spot<V, E>)>,
}

/// The ways to one vertex, by how many edges they have and the first of them.
type Arrivals<V, E> = BTreeMap<Spot<V, E>, Arrival<V, E>>;

/// The vertices around one, with the cheapest ways to each by those that were read.
#[derive(Debug)]
pub(super) struct Tree<V, E> {
    root: V,
    apart: Apart,
    wanted: Wanted,
    places: HashMap<V, Arrivals<V, E>>,
    read: HashSet<V>,
    /// Those that were come to but not read, the cheapest first.
    unread: BTreeSet<(Cost, V)>,
    /// Those that were come to, or for less, since they were last seen.
    changed: BTreeSet<V>,
}

impl<V: Copy + Ord + Hash, E: Copy + Ord + Hash> Tree<V, E> {
    /// Nothing but `root`.
    pub(super) fn at(root: V, apart: Apart, wanted: Wanted) -> Self {
        let spot = Spot {
            vertex: root,
            long: 0,
            first: None,
        };
        let arrival = Arrival {
            cost: Cost::NOTHING,
            from: Vec::new(),
        };
        Self {
            root,
            apart,
            wanted,
            places: HashMap::from([(root, BTreeMap::from([(spot, arrival)]))]),
            read: HashSet::new(),
            unread: BTreeSet::from([(Cost::NOTHING, root)]),
            changed: BTreeSet::from([root]),
        }
    }

    /// Goes on from `vertices` by the edges that are `known`, and from those that it read before
    /// where it comes to them for less.
    pub(super) fn read(&mut self, vertices: &[V], known: &Priced<V, E>) {
        self.read.extend(vertices);
        let spots = vertices.iter().flat_map(|vertex| self.spots(*vertex));
        let mut ahead: BTreeSet<_> = spots.map(|(spot, cost)| (cost, spot)).collect();
        for vertex in vertices {
            if let Some(least) = self.least(*vertex) {
                let _was = self.unread.remove(&(least, *vertex));
            }
        }
        while let Some((cost, spot)) = ahead.pop_first() {
            // It may have been come to for less since.
            if self.cost(&spot) != Some(cost) {
                continue;
            }
            let edges = known.get(&spot.vertex).into_iter().flatten();
            let nearer = edges.filter_map(|(edge, more, far)| {
                let next = self.next(&spot, *edge, *far)?;
                let whole = cost.and(*more);
                let is_nearer = self.comes(next, whole, (*edge, spot));
                (is_nearer && self.read.contains(far)).then_some((whole, next))
            });
            ahead.extend(nearer);
        }
    }

    /// The spot that `edge` leads to from `spot`, at the vertex `far`, if a way that is wanted
    /// may go there.
    fn next(&self, spot: &Spot<V, E>, edge: E, far: V) -> Option<Spot<V, E>> {
        let first = match self.apart {
            Apart::Nothing => None,
            // Where it is back, the search ends.
            Apart::Begun if far == self.root => return None,
            Apart::Begun => spot.first.or(Some(edge)),
        };
        let long = self.wanted.longer(spot.long)?;
        Some(Spot {
            vertex: far,
            long,
            first,
        })
    }

    /// Comes to `spot` for `cost` by an edge from another. Whether that is less than before.
    fn comes(&mut self, spot: Spot<V, E>, cost: Cost, from: (E, Spot<V, E>)) -> bool {
        let there = self.places.entry(spot.vertex).or_default();
        if let Some(arrival) = there.get_mut(&spot).filter(|known| known.cost <= cost) {
            if arrival.cost == cost && self.wanted.kept == Kept::All {
                arrival.from.push(from);
            }
            return false;
        }
        let cheaper = there.iter().filter(|(other, known)| {
            known.cost < cost && self.wanted.is_as_good(other.long, spot.long)
        });
        let begun: BTreeSet<_> = cheaper.map(|(other, _)| other.first).collect();
        if begun.contains(&spot.first) || begun.len() >= ENOUGH {
            return false;
        }
        let least = there.values().map(|known| known.cost).min();
        let arrival = Arrival {
            cost,
            from: vec![from],
        };
        let _dearer = there.insert(spot, arrival);
        self.changed.extend([spot.vertex]);
        if !self.read.contains(&spot.vertex) && least.is_none_or(|least| cost < least) {
            if let Some(least) = least {
                let _was = self.unread.remove(&(least, spot.vertex));
            }
            self.unread.extend([(cost, spot.vertex)]);
        }
        true
    }

    /// What the cheapest of all ways to `vertex` costs.
    fn least(&self, vertex: V) -> Option<Cost> {
        self.spots(vertex).map(|(_, cost)| cost).min()
    }

    /// What the cheapest way to `spot` costs.
    fn cost(&self, spot: &Spot<V, E>) -> Option<Cost> {
        let there = self.places.get(&spot.vertex)?;
        there.get(spot).map(|arrival| arrival.cost)
    }

    /// Those that were not read, the cheapest first: of them, all that cost less than half of
    /// `whole`, if there is such a cost.
    pub(super) fn nearest(&self, whole: Option<Cost>) -> impl Iterator<Item = V> {
        let near = self
            .unread
            .iter()
            .take_while(move |(cost, _)| whole.is_none_or(|whole| cost.is_below_half(whole)));
        near.map(|(_, vertex)| *vertex)
    }

    /// The vertices that were come to, or for less, since [`Tree::seen`].
    pub(super) fn changed(&self) -> impl Iterator<Item = V> {
        self.changed.iter().copied()
    }

    /// Takes what changed so far as seen.
    pub(super) fn seen(&mut self) {
        self.changed.clear();
    }

    /// The spots at `vertex`, and what it costs to come to each.
    pub(super) fn spots(&self, vertex: V) -> impl Iterator<Item = (Spot<V, E>, Cost)> {
        let there = self.places.get(&vertex).into_iter().flatten();
        there.map(|(spot, arrival)| (*spot, arrival.cost))
    }

    /// The spots that cost less than half of `whole`.
    pub(super) fn within(&self, whole: Cost) -> impl Iterator<Item = (Spot<V, E>, Cost)> {
        let all = self.places.values().flatten();
        let all = all.map(|(spot, arrival)| (*spot, arrival.cost));
        all.filter(move |(_, cost)| cost.is_below_half(whole))
    }

    /// The vertices that a way that is wanted leads to.
    pub(super) fn vertices(&self) -> impl Iterator<Item = V> {
        let spots = self.places.values().flat_map(BTreeMap::keys);
        let whole = spots.filter(|spot| self.wanted.allows(spot.long, 0));
        whole.map(|spot| spot.vertex)
    }

    /// The cheapest of the ways to `vertex` that are wanted, but no more than `most`.
    pub(super) fn cheapest(&self, vertex: V, most: usize) -> Vec<Vec<E>> {
        let whole = || {
            let spots = self.spots(vertex);
            spots.filter(|(spot, _)| self.wanted.allows(spot.long, 0))
        };
        let least = whole().map(|(_, cost)| cost).min();
        let cheapest = whole().filter(|(_, cost)| Some(*cost) == least);
        let ways = cheapest.flat_map(|(spot, _)| self.ways(spot, most));
        ways.take(most).collect()
    }

    /// The ways from the root to `spot`, each as its edges in order, but no more than `most`.
    pub(super) fn ways(&self, spot: Spot<V, E>, most: usize) -> Vec<Vec<E>> {
        let mut whole = Vec::new();
        // Each of them leads to the root, so more than are wanted are never needed.
        let mut ahead = vec![(Vec::new(), spot)];
        while let Some((way, at)) = ahead.pop() {
            let left = most.saturating_sub(whole.len());
            if left == 0 {
                break;
            }
            let there = self.places.get(&at.vertex).and_then(|there| there.get(&at));
            let from = there.map_or(&[][..], |arrival| &arrival.from);
            if from.is_empty() {
                whole.push(way.into_iter().rev().collect());
                continue;
            }
            let longer = from.iter().take(left);
            ahead.extend(longer.map(|(edge, near)| ([way.as_slice(), &[*edge]].concat(), *near)));
        }
        whole
    }

    /// How many ways it tells apart.
    pub(super) fn len(&self) -> usize {
        let held = self.places.values().map(BTreeMap::len);
        held.fold(0, usize::saturating_add)
    }
}
