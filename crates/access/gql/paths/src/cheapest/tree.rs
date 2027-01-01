//! What is known of the graph around a vertex, by what it costs to come to each.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::Hash;
use std::mem;

use super::{Apart, Cost, Kept, Priced, Wanted};
use crate::held::{Held, bytes_of};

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
    spot: Spot<V, E>,
    cost: Cost,
    /// Their last edges, and the spots that these come from; none where the tree begins.
    from: Vec<(E, Spot<V, E>)>,
}

impl<V, E> Arrival<V, E> {
    /// What it takes beside itself.
    const fn bytes(&self) -> usize {
        bytes_of::<(E, Spot<V, E>)>(self.from.capacity())
    }
}

/// The ways to one vertex, in order of their spots. To most there is one, for which a map has
/// much too much room.
type Arrivals<V, E> = Vec<Arrival<V, E>>;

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
    /// How many ways it tells apart, and what these take.
    told: Held,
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
            spot,
            cost: Cost::NOTHING,
            from: Vec::new(),
        };
        Self {
            root,
            apart,
            wanted,
            places: HashMap::from([(root, vec![arrival])]),
            read: HashSet::new(),
            unread: BTreeSet::from([(Cost::NOTHING, root)]),
            changed: BTreeSet::from([root]),
            told: Held::new(1, bytes_of::<Arrival<V, E>>(1)),
        }
    }

    /// Goes on from `vertices` by the edges that are `known`, and from those that it read before
    /// where it comes to them for less, as long as what it holds `fits`.
    pub(super) fn read<F>(
        &mut self,
        vertices: &[V],
        known: &Priced<V, E>,
        mut fits: impl FnMut(Held) -> Result<(), F>,
    ) -> Result<(), F> {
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
            let ahead = bytes_of::<(Cost, Spot<V, E>)>(ahead.len());
            fits(self.held().and(Held::new(0, ahead)))?;
        }
        Ok(())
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
        let place = there.binary_search_by_key(&spot, |known| known.spot);
        let before = place.ok().and_then(|place| there.get_mut(place));
        if let Some(arrival) = before.filter(|known| known.cost <= cost) {
            if arrival.cost == cost && self.wanted.kept == Kept::All {
                let less = Held::new(0, arrival.bytes());
                arrival.from.push(from);
                let more = Held::new(0, arrival.bytes());
                self.told = self.told.without(less).and(more);
            }
            return false;
        }
        let cheaper = there.iter().filter(|known| {
            known.cost < cost && self.wanted.is_as_good(known.spot.long, spot.long)
        });
        let begun: BTreeSet<_> = cheaper.map(|known| known.spot.first).collect();
        if begun.contains(&spot.first) || begun.len() >= ENOUGH {
            return false;
        }
        let least = there.iter().map(|known| known.cost).min();
        let arrival = Arrival {
            spot,
            cost,
            from: vec![from],
        };
        let room = there.capacity();
        self.told = self.told.and(Held::new(0, arrival.bytes()));
        match place {
            Ok(place) => {
                if let Some(known) = there.get_mut(place) {
                    let dearer = mem::replace(known, arrival);
                    self.told = self.told.without(Held::new(0, dearer.bytes()));
                }
            }
            Err(place) => {
                if there.is_empty() {
                    there.reserve_exact(1);
                }
                there.insert(place, arrival);
                self.told = self.told.and(Held::new(1, 0));
            }
        }
        let more = there.capacity().saturating_sub(room);
        let more = bytes_of::<Arrival<V, E>>(more);
        self.told = self.told.and(Held::new(0, more));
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
        self.arrival(spot).map(|arrival| arrival.cost)
    }

    /// The cheapest ways to `spot`.
    fn arrival(&self, spot: &Spot<V, E>) -> Option<&Arrival<V, E>> {
        let there = self.places.get(&spot.vertex)?;
        let place = there.binary_search_by_key(spot, |known| known.spot).ok()?;
        there.get(place)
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
        there.map(|arrival| (arrival.spot, arrival.cost))
    }

    /// The spots that cost less than half of `whole`.
    pub(super) fn within(&self, whole: Cost) -> impl Iterator<Item = (Spot<V, E>, Cost)> {
        let all = self.places.values().flatten();
        let all = all.map(|arrival| (arrival.spot, arrival.cost));
        all.filter(move |(_, cost)| cost.is_below_half(whole))
    }

    /// The vertices that a way that is wanted leads to.
    pub(super) fn vertices(&self) -> impl Iterator<Item = V> {
        let spots = self.places.values().flatten().map(|known| known.spot);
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
            let from = self.arrival(&at).map_or(&[][..], |arrival| &arrival.from);
            if from.is_empty() {
                whole.push(way.into_iter().rev().collect());
                continue;
            }
            let longer = from.iter().take(left);
            ahead.extend(longer.map(|(edge, near)| ([way.as_slice(), &[*edge]].concat(), *near)));
        }
        whole
    }

    /// How much it holds: how many ways it tells apart, and what all takes.
    pub(super) fn held(&self) -> Held {
        let places = bytes_of::<(V, Arrivals<V, E>)>(self.places.capacity());
        let read = bytes_of::<V>(self.read.capacity());
        let unread = bytes_of::<(Cost, V)>(self.unread.len());
        let changed = bytes_of::<V>(self.changed.len());
        let all = [size_of::<Self>(), places, read, unread, changed];
        let all = all.into_iter().fold(0, usize::saturating_add);
        self.told.and(Held::new(0, all))
    }
}
