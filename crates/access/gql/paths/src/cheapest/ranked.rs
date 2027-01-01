//! The ways from one vertex to another, the cheapest first, over edges that are all known.
//!
//! A share of the ways are those that end with the same [`Tail`], with some left out for what
//! comes before that. The cheapest of a share is looked for, and the others of it are shared out anew by where
//! they part from it, so that no way is in two shares (Lawler 1972). What the cheapest of a share
//! may cost is told by how near each vertex is to where the ways begin, and it is looked for only
//! once it is its turn by that.
//!
//! The one that is found may come twice to what a way may come to once, where that is not only
//! due to how the share ends. Then it is none, but the others are shared out just so.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::Hash;

use super::ground::Ground;
use super::tree::Tree;
use super::{Cost, Wanted};
use crate::held::{Held, bytes_in_order, bytes_of};
use crate::parted::{Chosen, Once};

/// How many edges may be looked at for the ways between two vertices. They are as good as
/// endless where few of very many ways are allowed, and nothing tells which.
const MOST: usize = 1 << 26;

/// As how many that are looked at each edge counts that is held of a way, found or still to be
/// looked for.
const HELD: usize = 16;

/// How ways come to where their tail begins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Step<V, E> {
    /// Not at all: they begin there.
    Stop,
    /// By an edge, from a vertex.
    By(E, V),
}

/// The edges that some ways end with, the last first, each with the vertex that it comes from.
type Tail<V, E> = Vec<(E, V)>;

/// The cheapest of some ways, and what it costs.
type Best<V, E> = (Cost, Tail<V, E>);

/// Ways that end with the same tail, but for those that come there by some steps.
#[derive(Debug)]
struct Share<V, E> {
    tail: Tail<V, E>,
    without: BTreeSet<Step<V, E>>,
}

/// Some ways whose turn is to come.
#[derive(Debug)]
enum Next<V, E> {
    /// None of them costs less than this.
    Unsought(Share<V, E>),
    /// The cheapest of them, with the share that it is of.
    Best(Tail<V, E>, Share<V, E>),
}

impl<V, E> Next<V, E> {
    /// What it takes, itself among that.
    fn bytes(&self) -> usize {
        let (best, share) = match self {
            Self::Unsought(share) => (0, share),
            Self::Best(best, share) => (best.capacity(), share),
        };
        let tails = bytes_of::<(E, V)>(best.saturating_add(share.tail.capacity()));
        let without = bytes_in_order::<Step<V, E>>(share.without.len());
        let itself = size_of::<((Cost, usize), Self)>();
        itself.saturating_add(tails).saturating_add(without)
    }
}

/// What was found of ways in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Found<E> {
    /// Each way as its edges, with what it costs.
    Ways(Vec<(Cost, Vec<E>)>),
    /// There is too much to look at.
    TooMany,
}

impl<E> Found<E> {
    /// The ways, each as its edges, with what it costs.
    pub(super) fn ways(&self) -> &[(Cost, Vec<E>)] {
        match self {
            Self::Ways(ways) => ways,
            Self::TooMany => &[],
        }
    }

    /// How much they hold: what was too much is more than there may be.
    pub(super) fn held(&self) -> Held {
        match self {
            Self::Ways(ways) => {
                let edges = ways.iter().map(|(_, way)| way.capacity());
                let edges = bytes_of::<E>(edges.fold(0, usize::saturating_add));
                let all = bytes_of::<(Cost, Vec<E>)>(ways.capacity());
                Held::new(ways.len(), all.saturating_add(edges))
            }
            Self::TooMany => Held::new(usize::MAX, 0),
        }
    }

    /// What the last of the ways costs, if they are as many as are `chosen`.
    pub(super) fn whole(&self, chosen: Chosen) -> Option<Cost> {
        let ways = self.ways();
        let last = ways.last().map(|(cost, _)| *cost);
        last.filter(|_| has_all(ways, chosen))
    }
}

/// Whether `ways` are as many as are `chosen`, but for others that cost as much as the last.
fn has_all<E>(ways: &[(Cost, Vec<E>)], chosen: Chosen) -> bool {
    match chosen {
        Chosen::Ways(most) => ways.len() >= most,
        Chosen::Lengths(most) => {
            let costs: BTreeSet<_> = ways.iter().map(|(cost, _)| *cost).collect();
            costs.len() >= most
        }
    }
}

/// A search for ways from one vertex to another in order.
pub(super) struct Ranked<'g, V, E> {
    ground: &'g Ground<V, E>,
    /// How near each vertex is to where the ways begin.
    near: &'g Tree<V, E>,
    wanted: Wanted,
    once: Once,
    begin: V,
    end: V,
    /// How many edges may still be looked at; `None` if that were too many.
    left: Option<usize>,
    /// What is to come, by what it costs at least, and of what costs as much the last that was found
    /// first, as that has most of a way.
    ahead: BTreeMap<(Cost, usize), Next<V, E>>,
    /// What that takes, and the ways that were found.
    held: Held,
}

impl<'g, V: Copy + Ord + Hash, E: Copy + Ord + Hash> Ranked<'g, V, E> {
    /// A search over `ground` for the ways that are `wanted` between `ends` and come `once` to
    /// some things, where `near` is around the first of these.
    pub(super) const fn new(
        (ground, near): (&'g Ground<V, E>, &'g Tree<V, E>),
        (wanted, once): (Wanted, Once),
        (begin, end): (V, V),
    ) -> Self {
        Self {
            ground,
            near,
            wanted,
            once,
            begin,
            end,
            left: Some(MOST),
            ahead: BTreeMap::new(),
            held: Held::new(0, 0),
        }
    }

    /// The ways that are `chosen`, as long as what it holds to find them `fits`.
    pub(super) fn ways<F>(
        mut self,
        chosen: Chosen,
        mut fits: impl FnMut(Held) -> Result<(), F>,
    ) -> Result<Found<E>, F> {
        let mut ways: Vec<(Cost, Vec<E>)> = Vec::new();
        self.share(Share {
            tail: Vec::new(),
            without: BTreeSet::new(),
        });
        while let Some(((cost, _), next)) = self.ahead.pop_first() {
            self.held = self.held.without(Held::new(0, next.bytes()));
            let last = ways.last().map(|(last, _)| *last);
            let is_over = match chosen {
                Chosen::Ways(_) => true,
                Chosen::Lengths(_) => last.is_none_or(|last| last < cost),
            };
            if is_over && has_all(&ways, chosen) {
                break;
            }
            if self.left.is_none() {
                return Ok(Found::TooMany);
            }
            if let Some(way) = self.go_by(next, &mut fits)? {
                let bytes = bytes_of::<E>(way.capacity());
                let bytes = bytes.saturating_add(size_of::<(Cost, Vec<E>)>());
                self.held = self.held.and(Held::new(1, bytes));
                ways.push((cost, way));
            }
            fits(self.held)?;
        }
        Ok(Found::Ways(ways))
    }

    /// Does what has its turn. The edges of the way that it found, if that is wanted.
    fn go_by<F>(
        &mut self,
        next: Next<V, E>,
        fits: impl FnMut(Held) -> Result<(), F>,
    ) -> Result<Option<Vec<E>>, F> {
        match next {
            Next::Unsought(share) => {
                if let Some((whole, best)) = self.best(&share, fits)? {
                    self.comes(whole, Next::Best(best, share));
                }
                Ok(None)
            }
            Next::Best(best, share) => {
                let is_wanted = self.is_wanted(&best);
                let way = is_wanted.then(|| best.iter().rev().map(|(edge, _)| *edge).collect());
                self.part(&best, share);
                Ok(way)
            }
        }
    }

    /// Has `next` come when it is the turn of `cost`.
    fn comes(&mut self, cost: Cost, next: Next<V, E>) {
        let (Next::Unsought(Share { tail, .. }) | Next::Best(tail, _)) = &next;
        // One of no edges is held too, and no two come at once.
        let held = tail.len().saturating_add(1);
        self.looked(held.saturating_mul(HELD));
        self.held = self.held.and(Held::new(0, next.bytes()));
        let turn = (cost, self.left.unwrap_or_default());
        let _none = self.ahead.insert(turn, next);
    }

    /// Counts `edges` more that were looked at.
    fn looked(&mut self, edges: usize) {
        self.left = self.left.and_then(|left| left.checked_sub(edges));
    }

    /// Shares out the ways of `share` but for `best`, by where they part from it.
    fn part(&mut self, best: &[(E, V)], share: Share<V, E>) {
        let Share {
            tail: shared,
            mut without,
        } = share;
        for long in shared.len()..=best.len() {
            let (tail, rest) = best.split_at_checked(long).unwrap_or((best, &[]));
            let next = rest.first().map(|(edge, from)| Step::By(*edge, *from));
            without.extend([next.unwrap_or(Step::Stop)]);
            self.share(Share {
                tail: tail.to_vec(),
                without: std::mem::take(&mut without),
            });
            let is_allowed = |step: &(E, V)| self.may_take(tail, self.at(tail), *step);
            if !rest.first().is_some_and(is_allowed) {
                break;
            }
        }
    }

    /// Adds `share` to what is to come, if it may have any way.
    fn share(&mut self, share: Share<V, E>) {
        let (at, long, so_far) = self.reckoned(&share.tail);
        let mut looked = 0_usize;
        let by = self
            .steps(&share, (at, None))
            .filter_map(|(_, cost, from)| {
                looked = looked.saturating_add(1);
                let rest = self.rest((from, self.wanted.longer(long)?))?;
                Some(so_far.and(cost).and(rest))
            });
        let stop = self.may_stop(&share, (at, long)).then_some(so_far);
        let least = by.chain(stop).min();
        self.looked(looked);
        if let Some(least) = least {
            self.comes(least, Next::Unsought(share));
        }
    }

    /// The cheapest of the ways of `share`, which come `once` to what is in its tail, and what it
    /// costs, if there is one.
    fn best<F>(
        &mut self,
        share: &Share<V, E>,
        mut fits: impl FnMut(Held) -> Result<(), F>,
    ) -> Result<Option<Best<V, E>>, F> {
        let (at, long, so_far) = self.reckoned(&share.tail);
        if self.may_stop(share, (at, long)) {
            return Ok(Some((so_far, share.tail.clone())));
        }
        let mut hunt = Hunt::new();
        self.go_on(&mut hunt, share, ((at, long), so_far, None));
        while let Some((place, cost)) = hunt.nearest() {
            if place.0 == self.begin && self.wanted.allows(0, place.1) {
                let ahead = hunt.way(place).into_iter();
                let whole = share.tail.iter().copied().chain(ahead);
                return Ok(Some((cost, whole.collect())));
            }
            self.go_on(&mut hunt, share, (place, cost, Some(place)));
            fits(self.held.and(hunt.held()))?;
        }
        Ok(None)
    }

    /// Takes the edges that lead to a place which ways of `share` come from for a cost, and by
    /// which the `hunt` came there; by none, if it begins there.
    fn go_on(
        &mut self,
        hunt: &mut Hunt<V, E>,
        share: &Share<V, E>,
        ((at, long), cost, by): (Place<V>, Cost, Option<Place<V>>),
    ) {
        let Some(longer) = self.wanted.longer(long) else {
            return;
        };
        let mut looked = 0_usize;
        for (edge, more, from) in self.steps(share, (at, by)) {
            looked = looked.saturating_add(1);
            let place = (from, longer);
            if let Some(rest) = self.rest(place) {
                hunt.comes(place, (cost.and(more), rest), (edge, by));
            }
        }
        self.looked(looked);
    }

    /// The edges to `at` that ways of `share` may take, what each costs, and where it comes from,
    /// where a way comes to `at` `by` a place beyond its tail or else begins with that.
    fn steps(
        &self,
        share: &Share<V, E>,
        (at, by): (V, Option<Place<V>>),
    ) -> impl Iterator<Item = (E, Cost, V)> {
        let back = self.ground.back(at);
        let steps = back.map(|((edge, from), cost)| (edge, cost, from));
        steps.filter(move |(edge, _, from)| {
            let is_left_out = by.is_none() && share.without.contains(&Step::By(*edge, *from));
            !is_left_out && self.may_take(&share.tail, at, (*edge, *from))
        })
    }

    /// Whether a way that ends with `tail` may come to `at` by `edge` from a vertex, as far as
    /// the tail tells.
    fn may_take(&self, tail: &[(E, V)], at: V, (edge, from): (E, V)) -> bool {
        let is_ring = self.begin == self.end;
        // Where a way is back that may be there once, it began.
        let has_begun = at == self.begin && (!is_ring || !tail.is_empty());
        let is_new = || from != self.end && tail.iter().all(|(_, vertex)| *vertex != from);
        match self.once {
            Once::Nothing => true,
            Once::Edges => tail.iter().all(|(taken, _)| *taken != edge),
            Once::Inner => !has_begun && (is_new() || (is_ring && from == self.begin)),
            Once::Vertices => !has_begun && is_new(),
        }
    }

    /// Whether a way is the tail of `share` and nothing more, where that begins at a place.
    fn may_stop(&self, share: &Share<V, E>, (at, long): Place<V>) -> bool {
        at == self.begin && self.wanted.allows(0, long) && !share.without.contains(&Step::Stop)
    }

    /// Whether a way is one of those that are wanted, each step of which may be taken by what is
    /// after it.
    fn is_wanted(&self, way: &[(E, V)]) -> bool {
        let mut steps = way.iter().enumerate();
        let may = |(long, step): (usize, &(E, V))| {
            let tail = way.get(..long).unwrap_or(way);
            self.may_take(tail, self.at(tail), *step)
        };
        way.len() >= self.wanted.least && steps.all(may)
    }

    /// Where `tail` begins.
    fn at(&self, tail: &[(E, V)]) -> V {
        tail.last().map_or(self.end, |(_, vertex)| *vertex)
    }

    /// Where `tail` begins, how many edges it has as far as that counts, and what it costs.
    fn reckoned(&self, tail: &[(E, V)]) -> (V, usize, Cost) {
        let begun = (self.end, 0, Cost::NOTHING);
        tail.iter().fold(begun, |(to, long, cost), step| {
            let longer = self.wanted.longer(long).unwrap_or(long);
            (step.1, longer, cost.and(self.ground.cost(to, step)))
        })
    }

    /// What ways cost at least that come from where they begin to a place, so many edges before
    /// the end; `None` if there are none.
    fn rest(&self, (vertex, long): Place<V>) -> Option<Cost> {
        let there = self.near.spots(vertex);
        let fit = there.filter(|(spot, _)| self.wanted.allows(spot.long(), long));
        fit.map(|(_, cost)| cost).min()
    }
}

/// A vertex, and how many edges there are from it to the end as far as that counts.
type Place<V> = (V, usize);

/// What it costs to come from a place, the edge to take there, and where that leads, if that is
/// not where the tail begins.
type Came<V, E> = (Cost, E, Option<Place<V>>);

/// A hunt for the cheapest way from where a tail begins back to where ways do.
struct Hunt<V, E> {
    /// How each place was come to.
    came: HashMap<Place<V>, Came<V, E>>,
    /// Where it may go on: what whole ways by there cost at least, and what it costs so far.
    open: BTreeSet<(Cost, Cost, Place<V>)>,
}

impl<V: Copy + Ord + Hash, E: Copy> Hunt<V, E> {
    fn new() -> Self {
        Self {
            came: HashMap::new(),
            open: BTreeSet::new(),
        }
    }

    /// Comes to `place` for `cost`, from where the `rest` of a way costs that at least, by an
    /// edge that leads on to another place.
    fn comes(
        &mut self,
        place: Place<V>,
        (cost, rest): (Cost, Cost),
        (edge, to): (E, Option<Place<V>>),
    ) {
        let known = self.came.get(&place);
        if known.is_none_or(|(known, ..)| cost.cmp(known).is_lt()) {
            let _dearer = self.came.insert(place, (cost, edge, to));
            self.open.extend([(cost.and(rest), cost, place)]);
        }
    }

    /// How much it holds.
    fn held(&self) -> Held {
        let came = bytes_of::<(Place<V>, Came<V, E>)>(self.came.capacity());
        let open = bytes_of::<(Cost, Cost, Place<V>)>(self.open.len());
        Held::new(0, came.saturating_add(open))
    }

    /// The place to go on from next, and what it cost to come there.
    fn nearest(&mut self) -> Option<(Place<V>, Cost)> {
        loop {
            let (_, cost, place) = self.open.pop_first()?;
            // It may have been come to for less since.
            if self
                .came
                .get(&place)
                .is_some_and(|(known, ..)| *known == cost)
            {
                return Some((place, cost));
            }
        }
    }

    /// The edges from `place` to where the tail begins, the last first, each with the vertex that
    /// it comes from.
    fn way(&self, place: Place<V>) -> Tail<V, E> {
        let mut way = Vec::new();
        let mut next = Some(place);
        while let Some((at, (_, edge, to))) = next.and_then(|at| Some((at, self.came.get(&at)?))) {
            way.push((*edge, at.0));
            next = *to;
        }
        way.reverse();
        way
    }
}
