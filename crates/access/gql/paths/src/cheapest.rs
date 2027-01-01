//! The cheapest ways from vertices to others, looked for from both ends.
//!
//! As a [`Shortest`](super::Shortest) does, a [`Cheapest`] says which vertices it wants the
//! edges of and is told them, until it wants none. Each edge adds its [`Cost`] to that of a
//! way.
//!
//! What it knows of the graph around a vertex is a [`Tree`], from which it goes on at the
//! vertices that cost the least to come to. It reads many of these at once, and more with each
//! turn, so that it asks the graph about as often as a way has edges, and reads little that it
//! need not.
//!
//! Where a way of cost `c` is known, neither end goes on from a vertex that costs half of that
//! or more: of each edge on a way as cheap, one end is nearer than half to where the way begins
//! or to where it ends, so either tree comes to it (as in Orionet, arXiv 2506.16488).

mod cost;
mod ground;
mod ordered;
mod ranked;
mod tree;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::convert::Infallible;
use std::hash::Hash;

pub use self::cost::Cost;
use self::ordered::Ordered;
use self::tree::Tree;
use super::held::bytes_of;
use super::parted::{Chosen, Once};
use super::{Held, Kept, Side, Taking};

/// The edges that lead from each vertex, what each costs, and the vertices at their other ends.
pub type Priced<V, E> = HashMap<V, Vec<(E, Cost, V)>>;

/// How many vertices are read for a tree at most at first, and how many times as many with each
/// turn. Between two of 50 000 vertices, a few of which have most of the edges, that takes some
/// 10 turns and reads 5 % more vertices than 16 each time, which takes some 250 turns.
const FIRST: usize = 64;
const MORE: usize = 2;

/// Which ways a search looks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wanted {
    kept: Kept,
    least: usize,
    most: Option<usize>,
    taking: Taking,
    back: Back,
    ranked: Option<(Chosen, Once)>,
}

/// How the edges that lead to a vertex are known, where edges are taken either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Back {
    /// By themselves, as a way may take an edge in one direction and not in the other.
    Apart,
    /// As those that lead from it.
    Mirrored,
}

impl Wanted {
    /// Those of any length, of which as many as `kept` of the cheapest are wanted. Where edges
    /// are taken [`Taking::EitherWay`], a way of one or more back to where it began takes none
    /// twice. No other does either unless it is to be longer than it would be, as that only makes
    /// it dearer.
    #[must_use]
    pub const fn new(kept: Kept, taking: Taking) -> Self {
        Self {
            kept,
            least: 0,
            most: None,
            taking,
            back: Back::Apart,
            ranked: None,
        }
    }

    /// Those of them where each edge that may be taken either way may be taken the other way too,
    /// so that less is to be read for a way back to where it began.
    #[must_use]
    pub const fn mirrored(self) -> Self {
        Self {
            back: Back::Mirrored,
            ..self
        }
    }

    /// Those of them with at least `least` edges, and at most `most`.
    #[must_use]
    pub const fn long(self, least: usize, most: Option<usize>) -> Self {
        Self {
            least,
            most,
            ..self
        }
    }

    /// The ways that are `chosen`, not only the cheapest, of those that come `once` to some
    /// things. What ways cost counts here where [`Chosen`] tells of how long they are.
    #[must_use]
    pub const fn ranked(self, chosen: Chosen, once: Once) -> Self {
        Self {
            ranked: Some((chosen, once)),
            ..self
        }
    }

    /// Which of them are chosen, and what they come to once, if they are wanted in order.
    const fn order(self) -> Option<(Chosen, Once)> {
        self.ranked
    }

    /// Whether ways back to where they began are to be told apart by their first edge, as one
    /// may take no edge twice.
    fn are_told_apart(self) -> bool {
        let is_taken_twice = self.taking == Taking::EitherWay && self.least == 1;
        is_taken_twice && self.ranked.is_none()
    }

    /// How many of `many` ways are wanted.
    fn at_most(self, many: usize) -> usize {
        self.kept.of(many)
    }

    /// How many edges of a way are counted to tell that it is long enough. Whether it has any is
    /// plain without.
    const fn counted(self) -> usize {
        if self.least > 1 { self.least } else { 0 }
    }

    /// How many edges a way has, as far as that counts, with one more than `long`; `None` if that
    /// is too many.
    fn longer(self, long: usize) -> Option<usize> {
        let longer = long.saturating_add(1);
        let counted = self.most.map_or_else(|| self.counted(), |_| longer);
        let is_short_enough = self.most.is_none_or(|most| longer <= most);
        is_short_enough.then(|| longer.min(counted))
    }

    /// Whether a way of `one` edges may take the place of one of `other`, as it is long enough
    /// and short enough wherever that is.
    const fn is_as_good(self, one: usize, other: usize) -> bool {
        match (self.counted(), self.most) {
            (0, None) => true,
            (0, Some(_)) => one <= other,
            (_, None) => one >= other,
            (_, Some(_)) => one == other,
        }
    }

    /// Whether ways of `one` edges and then `other` ones are long enough, and short enough.
    fn allows(self, one: usize, other: usize) -> bool {
        let whole = one.saturating_add(other);
        whole >= self.counted() && self.most.is_none_or(|most| whole <= most)
    }
}

/// A tree: which way it takes edges, where it begins, and whether it tells ways apart by the
/// edge that they begin with, as it does where a way comes back to it by another.
type Root<V> = (Side, V, Apart);

/// What a tree tells ways to one vertex apart by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Apart {
    /// Nothing but how long they are, where that counts.
    Nothing,
    /// The first edge too.
    Begun,
}

/// The trees that are to meet for the ways from one vertex to another.
type Pair<V> = (Root<V>, Root<V>);

/// Whether any tree went on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Went {
    On,
    Nowhere,
}

/// Several searches for cheapest ways, as far as they are.
#[derive(Debug)]
pub struct Cheapest<V, E> {
    wanted: Wanted,
    trees: BTreeMap<Root<V>, Tree<V, E>>,
    /// The edges that are known, on each side.
    known: BTreeMap<Side, Priced<V, E>>,
    /// How many edges these are, and what they take.
    told: Held,
    open: BTreeSet<Pair<V>>,
    /// What the cheapest way of each costs that there is one of so far.
    best: BTreeMap<Pair<V>, Cost>,
    /// Where searches begin that end anywhere.
    around: BTreeSet<V>,
    /// How many vertices are read next for a tree.
    batch: usize,
    /// The vertices from which each tree goes on next.
    reading: BTreeMap<Root<V>, Vec<V>>,
    /// The ways in order, if they are wanted so.
    ordered: Option<Ordered<V, E>>,
}

impl<V: Copy + Ord + Hash, E: Copy + Ord + Hash> Cheapest<V, E> {
    /// Searches for the ways that are `wanted` between `ends`, each from the first of two to the
    /// second, and from each of `around` to every vertex that one leads to.
    #[must_use]
    pub fn new(
        wanted: Wanted,
        ends: impl IntoIterator<Item = (V, V)>,
        around: impl IntoIterator<Item = V>,
    ) -> Self {
        let around: BTreeSet<_> = around.into_iter().collect();
        let open: BTreeSet<_> = ends.into_iter().map(|ends| pair(wanted, ends)).collect();
        let roots = open.iter().flat_map(|(begin, end)| [*begin, *end]);
        let roots = roots.chain(around.iter().map(|start| ahead(*start)));
        let trees = roots.map(|root| (root, Tree::at(root.1, root.2, wanted)));
        let mut search = Self {
            wanted,
            trees: trees.collect(),
            known: BTreeMap::new(),
            told: Held::default(),
            open,
            best: BTreeMap::new(),
            around,
            batch: FIRST,
            reading: BTreeMap::new(),
            ordered: Ordered::new(wanted),
        };
        let Ok(()) = search.settle(|_| Ok::<_, Infallible>(()));
        search
    }

    /// The vertices whose edges on `side` are to be known next.
    #[must_use]
    pub fn wanted(&self, side: Side) -> BTreeSet<V> {
        let known = self.known.get(&side);
        let reading = self.reading.iter().filter(|(root, _)| root.0 == side);
        let all = reading.flat_map(|(_, vertices)| vertices.iter().copied());
        all.filter(|vertex| known.is_none_or(|known| !known.contains_key(vertex)))
            .collect()
    }

    /// Whether nothing is wanted any more.
    #[must_use]
    pub fn is_over(&self) -> bool {
        self.reading.is_empty()
    }

    /// How much it holds, what is in several trees as often.
    #[must_use]
    pub fn held(&self) -> Held {
        let trees = self.trees.values().map(Tree::held);
        let known = self.known.values();
        let known = known.map(|known| bytes_of::<(V, Vec<(E, Cost, V)>)>(known.capacity()));
        let known = known.map(|bytes| Held::new(0, bytes));
        let ways = self.ordered.iter().map(Ordered::held);
        trees.chain(known).chain(ways).fold(self.told, Held::and)
    }

    /// Goes on with the edges that lead from each vertex that was wanted on each side, what each
    /// costs, and the vertices at their other ends. As it goes on it asks over and over whether
    /// what it holds `fits`.
    ///
    /// # Errors
    ///
    /// What `fits` says. The search is of no use then.
    pub fn found<F>(
        &mut self,
        begin: Priced<V, E>,
        end: Priced<V, E>,
        mut fits: impl FnMut(Held) -> Result<(), F>,
    ) -> Result<(), F> {
        for (side, mut told) in [(Side::Begin, begin), (Side::End, end)] {
            let wanted = self.wanted(side).into_iter();
            let edges = wanted.map(|vertex| (vertex, told.remove(&vertex).unwrap_or_default()));
            let edges: Priced<V, E> = edges.collect();
            if let Some(ordered) = &mut self.ordered {
                ordered.add(side, &edges);
            }
            let many = edges.values().map(Vec::len);
            let room = edges.values().map(Vec::capacity);
            let many = many.fold(0, usize::saturating_add);
            let room = bytes_of::<(E, Cost, V)>(room.fold(0, usize::saturating_add));
            self.told = self.told.and(Held::new(many, room));
            self.known.entry(side).or_default().extend(edges);
        }
        fits(self.held())?;
        self.batch = self.batch.saturating_mul(MORE);
        // On as far as the edges that are known lead.
        while self.read(&mut fits)? == Went::On {
            self.settle(&mut fits)?;
        }
        Ok(())
    }

    /// Goes on with those of the trees from which all edges are known that it needs next.
    fn read<F>(&mut self, mut fits: impl FnMut(Held) -> Result<(), F>) -> Result<Went, F> {
        let mut went = Went::Nowhere;
        let mut held = self.held();
        for (root, vertices) in &self.reading {
            let Some(known) = self.known.get(&root.0) else {
                continue;
            };
            let tree = self.trees.get_mut(root);
            let is_known = vertices.iter().all(|vertex| known.contains_key(vertex));
            if let Some(tree) = tree.filter(|_| is_known) {
                let others = held.without(tree.held());
                tree.read(vertices, known, |tree| fits(others.and(tree)))?;
                held = others.and(tree.held());
                went = Went::On;
            }
        }
        Ok(went)
    }

    /// Takes the cheapest ways that the trees meet for now, ends the searches that find none
    /// cheaper, and says which vertices are read next for the others.
    fn settle<F>(&mut self, mut fits: impl FnMut(Held) -> Result<(), F>) -> Result<(), F> {
        for pair in &self.open {
            if let Some(cost) = self.meeting(pair) {
                let best = self.best.entry(*pair).or_insert(cost);
                *best = (*best).min(cost);
            }
        }
        for tree in self.trees.values_mut() {
            tree.seen();
        }
        let held = self.held();
        if let Some(ordered) = &mut self.ordered {
            let others = held.without(ordered.held());
            let met = self.open.iter().filter(|pair| self.best.contains_key(pair));
            ordered.look(met.map(ends), |ordered| fits(others.and(ordered)))?;
        }
        let enough: BTreeMap<_, _> = self
            .open
            .iter()
            .filter_map(|pair| Some((*pair, self.enough(pair)?)))
            .collect();
        let Self { trees, open, .. } = self;
        open.retain(|pair| {
            let cost = enough.get(pair).copied();
            let goes_on = |root| {
                let tree = trees.get(root);
                tree.is_some_and(|tree| tree.nearest(cost).next().is_some())
            };
            let (begin, end) = (goes_on(&pair.0), goes_on(&pair.1));
            // One that knows all around it would have met the other.
            (begin && end) || (cost.is_some() && (begin || end))
        });
        // The most that a way for which a tree goes on may cost; `None` where that is anything.
        let mut within: BTreeMap<Root<V>, Option<Cost>> = BTreeMap::new();
        let roots = open.iter().flat_map(|pair| {
            let cost = enough.get(pair).copied();
            [(pair.0, cost), (pair.1, cost)]
        });
        for (root, cost) in roots {
            let most = within.entry(root).or_insert(cost);
            *most = (*most).zip(cost).map(|(one, other)| one.max(other));
        }
        within.extend(self.around.iter().map(|start| (ahead(*start), None)));
        let batch = self.batch;
        let reading = within.into_iter().filter_map(|(root, cost)| {
            let nearest = self.trees.get(&root)?.nearest(cost).take(batch);
            let nearest: Vec<_> = nearest.collect();
            (!nearest.is_empty()).then_some((root, nearest))
        });
        self.reading = reading.collect();
        if self.reading.is_empty() {
            self.look_around(fits)?;
        }
        Ok(())
    }

    /// What is enough for the ways of `pair` to cost, as far as that is known.
    fn enough(&self, pair: &Pair<V>) -> Option<Cost> {
        let best = || self.best.get(pair).copied();
        let ordered = self.ordered.as_ref();
        ordered.map_or_else(best, |ordered| ordered.whole(ends(pair)))
    }

    /// Looks for the ways in order to all that were come to from where searches begin that end
    /// anywhere, if they are wanted so. All edges around are known.
    fn look_around<F>(&mut self, mut fits: impl FnMut(Held) -> Result<(), F>) -> Result<(), F> {
        let held = self.held();
        if let Some(ordered) = &mut self.ordered {
            let others = held.without(ordered.held());
            let starts = self.around.iter();
            let trees = starts.filter_map(|start| Some((*start, self.trees.get(&ahead(*start))?)));
            for (start, near) in trees {
                ordered.look_around(start, near, |ordered| fits(others.and(ordered)))?;
            }
        }
        Ok(())
    }

    /// What the cheapest of the ways of `pair` costs by a vertex that either tree came to just
    /// now.
    fn meeting(&self, pair: &Pair<V>) -> Option<Cost> {
        let (ahead, back) = (self.trees.get(&pair.0)?, self.trees.get(&pair.1)?);
        let is_ring = self.is_ring(pair);
        let changed: BTreeSet<_> = ahead.changed().chain(back.changed()).collect();
        let there = changed.into_iter().flat_map(|vertex| {
            let others: Vec<_> = back.spots(vertex).collect();
            let halves = ahead.spots(vertex);
            halves.flat_map(move |half| others.clone().into_iter().map(move |other| (half, other)))
        });
        let met = there.filter_map(|((one, cost), (other, more))| {
            let is_whole = one.goes_with(&other) && self.wanted.allows(one.long(), other.long());
            let is_nothing = is_ring && one.is_root(pair.0.1) && other.is_root(pair.1.1);
            (is_whole && !is_nothing).then(|| cost.and(more))
        });
        let edges = self.known.get(&Side::Begin).filter(|_| is_ring);
        let edges = edges.and_then(|known| known.get(&pair.0.1));
        let loops = edges.into_iter().flatten().filter_map(|(_, cost, far)| {
            let is_one = *far == pair.0.1 && self.wanted.allows(1, 0);
            is_one.then_some(*cost)
        });
        met.chain(loops).min()
    }

    /// Whether the ways of `pair` come back to where they began, and may not stay there.
    fn is_ring(&self, pair: &Pair<V>) -> bool {
        pair.0.1 == pair.1.1 && self.wanted.least > 0
    }

    /// The vertices that a way was found to from `start`, one that searches go around, in order;
    /// `start` is among them.
    #[must_use]
    pub fn reached(&self, start: V) -> Vec<V> {
        let tree = self.trees.get(&ahead(start)).into_iter();
        let reached: BTreeSet<_> = tree.flat_map(Tree::vertices).collect();
        reached.into_iter().collect()
    }

    /// The cheapest ways from `begin` to `end`, each as its edges in order, but no more than
    /// `most` of them.
    #[must_use]
    pub fn ways(&self, (begin, end): (V, V), most: usize) -> Vec<Vec<E>> {
        if let Some(ordered) = &self.ordered {
            return ordered.ways((begin, end), most);
        }
        let pair = pair(self.wanted, (begin, end));
        let most = self.wanted.at_most(most);
        let Some(cost) = self.best.get(&pair).copied() else {
            let is_around = self.around.contains(&begin) && !self.is_ring(&pair);
            let tree = self.trees.get(&ahead(begin)).filter(|_| is_around);
            return tree.map_or_else(Vec::new, |tree| tree.cheapest(end, most));
        };
        let (Some(ahead), Some(back)) = (self.trees.get(&pair.0), self.trees.get(&pair.1)) else {
            return Vec::new();
        };
        if cost == Cost::NOTHING {
            return vec![Vec::new()];
        }
        self.crossing((ahead, back), cost, most)
    }

    /// Every way of `cost` between the roots of two trees. Each takes one edge from less than
    /// half of that to half or more, which the tree ahead knows.
    fn crossing(
        &self,
        (ahead, back): (&Tree<V, E>, &Tree<V, E>),
        cost: Cost,
        most: usize,
    ) -> Vec<Vec<E>> {
        let Some(known) = self.known.get(&Side::Begin) else {
            return Vec::new();
        };
        let edges = ahead.within(cost).flat_map(|(spot, near)| {
            let edges = known.get(&spot.vertex()).into_iter().flatten();
            edges.map(move |(edge, more, far)| (spot, *edge, near.and(*more), *far))
        });
        let crossing = edges.filter(|(_, _, reached, _)| !reached.is_below_half(cost));
        let whole = crossing.flat_map(|(spot, edge, reached, far)| {
            let others = back.spots(far).filter(move |(other, rest)| {
                let is_whole = self
                    .wanted
                    .allows(spot.long().saturating_add(1), other.long());
                reached.and(*rest) == cost && is_whole && spot.goes_on(edge, other)
            });
            others.map(move |(other, _)| (spot, edge, other))
        });
        let ways = whole.flat_map(|(spot, edge, other)| {
            joined(&ahead.ways(spot, most), edge, &back.ways(other, most))
        });
        ways.take(most).collect()
    }
}

/// The tree around `start`, of edges that lead from it.
const fn ahead<V>(start: V) -> Root<V> {
    (Side::Begin, start, Apart::Nothing)
}

/// Where the ways begin and end that two trees are to meet for.
const fn ends<V: Copy>(pair: &Pair<V>) -> (V, V) {
    (pair.0.1, pair.1.1)
}

/// The trees for the ways that are `wanted` from `begin` to `end`.
fn pair<V: Copy + Eq>(wanted: Wanted, (begin, end): (V, V)) -> Pair<V> {
    if begin == end && wanted.are_told_apart() {
        let root = (Side::Begin, begin, Apart::Begun);
        match wanted.back {
            Back::Apart => (root, (Side::End, end, Apart::Begun)),
            // One tree is both.
            Back::Mirrored => (root, root),
        }
    } else {
        (ahead(begin), (Side::End, end, Apart::Nothing))
    }
}

/// Each of `ways`, then `edge`, and then each of `back`, the other way round.
fn joined<E: Copy>(ways: &[Vec<E>], edge: E, back: &[Vec<E>]) -> Vec<Vec<E>> {
    let pairs = ways
        .iter()
        .flat_map(|way| back.iter().map(move |on| (way, on)));
    let whole = pairs.map(|(way, on)| {
        let on = on.iter().rev();
        way.iter().chain([&edge]).chain(on).copied().collect()
    });
    whole.collect()
}

#[cfg(test)]
mod tests;
