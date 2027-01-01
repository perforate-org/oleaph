//! A search from where the ways begin.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::Hash;
use std::mem;

use super::known::Known;
use super::lattice::{Knot, Lattice, Step, Way};
use super::left::Left;
use super::part::{Along, May, Part, Parts, Seen};
use super::tally::Tally;
use super::{Once, Sought, Turn};
use crate::held::bytes_of;

/// The end of the ways that a knot stands for.
#[derive(Debug)]
struct Tip<V, S> {
    knot: Knot,
    vertex: V,
    ways: usize,
    /// How far along the parts they are, in order, without what is whole.
    along: Vec<Along<S>>,
}

/// A step from a knot, or the beginning, to a vertex, and how far along the ways
/// may be then.
#[derive(Debug)]
struct Arrival<V, E, S> {
    step: Option<(Knot, E)>,
    /// How many ways it is a step of.
    ways: usize,
    vertex: V,
    along: Vec<Along<S>>,
}

/// A knot that is not tied yet.
#[derive(Debug)]
struct Loose<V, E, S> {
    vertex: V,
    along: Vec<Along<S>>,
    steps: Vec<(Knot, Step<E>)>,
    ways: usize,
}

/// The loose knots of one length, by how many ends of parts are told in them.
#[derive(Debug)]
struct Layer<V, E, S> {
    loose: BTreeMap<usize, Vec<Loose<V, E, S>>>,
    /// Where those are that others may join.
    places: HashMap<(V, Vec<Along<S>>), usize>,
}

impl<V: Copy + Ord + Hash, E, S: Seen> Layer<V, E, S> {
    /// Adds `loose`, in which `told` ends are told.
    fn add(&mut self, told: usize, loose: Loose<V, E, S>) {
        self.loose.entry(told).or_default().push(loose);
    }

    /// Adds `loose`, or has it be one with another that goes on alike. That stays
    /// as it is if it has as many ways as `most` already.
    fn join(&mut self, told: usize, loose: Loose<V, E, S>, most: usize) {
        let all = self.loose.entry(told).or_default();
        let next = all.len();
        let place = self.places.entry((loose.vertex, loose.along.clone()));
        match all.get_mut(*place.or_insert(next)) {
            Some(same) if same.ways >= most => {}
            Some(same) => {
                same.steps.extend(loose.steps);
                same.ways = same.ways.saturating_add(loose.ways);
            }
            None => all.push(loose),
        }
    }
}

/// A search from where the ways begin.
#[derive(Debug)]
pub(super) struct Onward<V, E, S: Seen> {
    parts: Parts,
    sought: Sought<V>,
    lattice: Lattice<E>,
    /// The vertex of each knot, where that matters.
    vertices: Vec<V>,
    tally: Tally<V, S>,
    length: usize,
    tips: Vec<Tip<V, S>>,
    /// The next layer, while something is to be known of its vertices.
    arrivals: Vec<Arrival<V, E, S>>,
    /// The knots of whole ways, the short before the long, by where they end.
    whole: BTreeMap<V, Vec<Knot>>,
    /// How far it is at least to where the ways end, if that is told.
    left: Option<Left<V, S>>,
}

impl<V: Copy + Ord + Hash, E: Copy + Ord, S: Seen> Onward<V, E, S> {
    /// A search for what is `sought`, of ways of `parts`.
    pub(super) fn new(
        parts: impl IntoIterator<Item = Part>,
        sought: Sought<V>,
        left: Option<Left<V, S>>,
    ) -> Self {
        Self {
            left,
            parts: Parts::of(parts),
            lattice: Lattice::new(),
            vertices: Vec::new(),
            tally: Tally::new(sought.chosen),
            length: 0,
            tips: Vec::new(),
            arrivals: vec![Arrival {
                step: None,
                ways: 1,
                vertex: sought.start,
                along: vec![Along::begun()],
            }],
            whole: BTreeMap::new(),
            sought,
        }
    }

    /// How much it holds, in knots and the steps between them.
    pub(super) const fn held(&self) -> usize {
        self.lattice.len()
    }

    /// How many bytes it takes, but for what is read of where parts ended.
    pub(super) fn bytes(&self) -> usize {
        let along = |all: &[Along<S>]| all.iter().map(Along::bytes).fold(0, usize::saturating_add);
        let tips = self.tips.iter();
        let tips = tips.map(|tip| size_of::<Tip<V, S>>().saturating_add(along(&tip.along)));
        let arrivals = self.arrivals.iter();
        let arrivals =
            arrivals.map(|one| size_of::<Arrival<V, E, S>>().saturating_add(along(&one.along)));
        let whole = bytes_of::<(V, Vec<Knot>, Knot)>(self.whole.len());
        let all = [
            self.lattice.bytes(),
            bytes_of::<V>(self.vertices.capacity()),
            self.tally.bytes(),
            whole,
            self.left.as_ref().map_or(0, Left::bytes),
        ];
        let all = all.into_iter().chain(tips).chain(arrivals);
        all.fold(0, usize::saturating_add)
    }

    /// The vertices that a way was found to, in order.
    pub(super) fn reached(&self) -> impl Iterator<Item = V> {
        self.whole.keys().copied()
    }

    /// The ways that were found to `end`, the short before the long, but no
    /// more than `most`.
    pub(super) fn ways(&self, end: V, most: usize) -> Vec<Way<E>> {
        let knots = self.whole.get(&end).map_or(&[][..], Vec::as_slice);
        self.lattice.ways(knots, most.min(self.tally.most()))
    }

    /// Goes on as far as what is `known` allows, and asks for the rest.
    pub(super) fn go_on(&mut self, known: &mut Known<V, E, S>) {
        loop {
            self.doubt(known);
            if !known.is_enough() {
                return;
            }
            self.tie(known);
            if matches!(self.step(known), Turn::Ends) {
                return;
            }
        }
    }

    /// Takes the steps from the tips, but wants their edges if they are not known.
    fn step(&mut self, known: &mut Known<V, E, S>) -> Turn {
        if self.is_enough() {
            self.tips.clear();
        }
        let tips = self.tips.iter();
        let tips = tips.flat_map(|tip| tip.along.iter().map(|along| along.at(tip.vertex)));
        // Of the others, those near enough were found from the other end.
        for at in tips.filter(|at| self.left.is_none() || !at.is_plain()) {
            known.want(at);
        }
        if !known.is_enough() {
            return Turn::Ends;
        }
        self.arrivals = self.arrive(known);
        self.tips.clear();
        self.length = self.length.saturating_add(1);
        if self.arrivals.is_empty() {
            Turn::Ends
        } else {
            Turn::Steps
        }
    }

    /// Whether all ways that are sought were found.
    pub(super) fn is_enough(&self) -> bool {
        let next = self.length.saturating_add(1);
        let whole = self.parts.whole();
        let is_open = |aim: &V| self.tally.is_open(*aim, &whole, next);
        let aims = self.sought.aims.as_ref();
        aims.is_some_and(|aims| !aims.iter().any(is_open))
    }

    /// Every step from the tips, by the edges that are `known`.
    fn arrive(&self, known: &Known<V, E, S>) -> Vec<Arrival<V, E, S>> {
        let arrivals = self.tips.iter().flat_map(|tip| {
            let steps = self.steps(tip, known);
            let steps = steps.chunk_by(|one, other| (one.0, one.1) == (other.0, other.1));
            let arrivals = steps.filter_map(|steps| {
                let (edge, vertex, _) = steps.first()?;
                Some(Arrival {
                    step: Some((tip.knot, *edge)),
                    ways: tip.ways,
                    vertex: *vertex,
                    along: steps.iter().map(|(.., along)| along.clone()).collect(),
                })
            });
            arrivals.collect::<Vec<_>>()
        });
        let is_free = |arrival: &Arrival<V, E, S>| self.is_free(arrival);
        arrivals.filter(is_free).collect()
    }

    /// The edges from `tip` in order, with the vertices they lead to and how far
    /// along that is.
    fn steps(&self, tip: &Tip<V, S>, known: &Known<V, E, S>) -> Vec<(E, V, Along<S>)> {
        let steps = tip.along.iter().filter_map(|along| {
            let further = self.parts.further(along)?;
            let next = self.length.saturating_add(1);
            let edges = known.edges(&along.at(tip.vertex)).iter();
            let edges = edges.filter(|(_, far)| self.is_near(*far, &further, next));
            let edges = edges.map(|(edge, far)| (*edge, *far, further.clone()));
            Some(edges.collect::<Vec<_>>())
        });
        let mut steps: Vec<_> = steps.flatten().collect();
        steps.sort_unstable();
        steps
    }

    /// Whether the way of `arrival` comes to nothing again that it may come to
    /// only once.
    fn is_free(&self, arrival: &Arrival<V, E, S>) -> bool {
        let Some((knot, edge)) = arrival.step else {
            return true;
        };
        let start = self.sought.start;
        let at = |on_way: Knot| self.vertices.get(on_way).copied();
        let before = || self.lattice.only(knot);
        let is_new = || {
            at(knot) != Some(arrival.vertex)
                && before().all(|(earlier, _)| at(earlier) != Some(arrival.vertex))
        };
        match self.sought.once {
            Once::Nothing => true,
            Once::Edges => before().all(|(_, taken)| taken != Some(edge)),
            Once::Vertices => is_new(),
            Once::Inner => {
                let is_back = at(knot) == Some(start) && before().any(|(_, taken)| taken.is_some());
                !is_back && (arrival.vertex == start || is_new())
            }
        }
    }

    /// Doubts each vertex of the arrivals that a part may end at if it is asked
    /// for, unless that is known.
    fn doubt(&self, known: &mut Known<V, E, S>) {
        let arrivals = self.arrivals.iter();
        let along = arrivals.flat_map(|one| one.along.iter().map(|far| (one.vertex, far)));
        for (vertex, one) in along {
            let _all = self.parts.ending(one.clone(), |last, part| {
                self.might(known, (vertex, last), part)
            });
        }
    }

    /// Whether `part` may end when a way is so far `along` at a vertex, which is
    /// asked if it is not `known`; not if that is of no use.
    fn might(
        &self,
        known: &mut Known<V, E, S>,
        (vertex, along): (V, &Along<S>),
        part: Part,
    ) -> May<S> {
        let ended = self.parts.ended(along, None);
        if ended.is_some_and(|(ended, _)| self.is_near(vertex, &ended, self.length)) {
            known.might(along.at(vertex), part)
        } else {
            May::Not
        }
    }

    /// Whether it is counted how many ways are so far `along` at a vertex. Where
    /// a way may not come to something again, one may go on where others that
    /// are no longer do not, so only whole ones are.
    fn is_counted(&self, along: &Along<S>) -> bool {
        self.sought.once == Once::Nothing || self.parts.is_whole(along)
    }

    /// Whether a way of `length` that is so far `along` at `vertex` may come to
    /// where it is to end in time.
    fn is_near(&self, vertex: V, along: &Along<S>, length: usize) -> bool {
        let left = self.left.as_ref();
        left.is_none_or(|left| left.is_near(&self.parts, (vertex, along), length))
    }

    /// Whether longer ways than it looks for may be sought.
    pub(super) fn is_short(&self) -> bool {
        self.left.as_ref().is_some_and(Left::is_short) && !self.is_enough()
    }

    /// Whether a way that is so far `along` at `vertex` may be of use.
    fn is_open(&self, vertex: V, along: &Along<S>) -> bool {
        if !self.is_near(vertex, along, self.length) {
            return false;
        }
        !self.is_counted(along) || self.tally.is_open(vertex, along, self.length)
    }

    /// All that one at `vertex` may be that is so far as one of `along`, in
    /// order, of those that may be of use.
    fn all(&self, known: &Known<V, E, S>, vertex: V, along: Vec<Along<S>>) -> Vec<Along<S>> {
        let all = along.into_iter().flat_map(|one| {
            self.parts.ending(one, |last, part| match part {
                part if part.is_told() => May::Not,
                part => known.may(&last.at(vertex), part),
            })
        });
        let mut all: Vec<_> = all.filter(|one| self.is_open(vertex, one)).collect();
        all.sort_unstable();
        all.dedup();
        all
    }

    /// Ties the knots that the arrivals come to.
    fn tie(&mut self, known: &Known<V, E, S>) {
        let mut layer = Layer {
            loose: BTreeMap::new(),
            places: HashMap::new(),
        };
        for arrival in mem::take(&mut self.arrivals) {
            let step = arrival.step.map(|(knot, edge)| (knot, Step::Edge(edge)));
            let along = self.all(known, arrival.vertex, arrival.along);
            self.join(&mut layer, (arrival.vertex, along), (step, arrival.ways));
        }
        // Those in which more ends are told follow from the others.
        while let Some((_, loose)) = layer.loose.pop_first() {
            for one in loose {
                self.knot(known, &mut layer, one);
            }
        }
    }

    /// Has `ways` that come by `step` to a vertex, where they may be so far
    /// along, join those of `layer` that are as far, if any are.
    fn join(
        &self,
        layer: &mut Layer<V, E, S>,
        (vertex, along): (V, Vec<Along<S>>),
        (step, ways): (Option<(Knot, Step<E>)>, usize),
    ) {
        let Some(first) = along.first() else {
            return;
        };
        let told = self.parts.told_before(first);
        let loose = Loose {
            vertex,
            along,
            steps: step.into_iter().collect(),
            ways,
        };
        if self.sought.once == Once::Nothing {
            layer.join(told, loose, self.tally.most());
        } else {
            layer.add(told, loose);
        }
    }

    /// Ties `loose`, and has those of its ways that are told to end a part there
    /// join `layer`.
    fn knot(&mut self, known: &Known<V, E, S>, layer: &mut Layer<V, E, S>, loose: Loose<V, E, S>) {
        let Loose {
            vertex,
            mut along,
            steps,
            ways,
        } = loose;
        along.retain(|one| self.is_open(vertex, one));
        if along.is_empty() {
            return;
        }
        let knot = self.lattice.tie(steps);
        self.vertices.push(vertex);
        for one in &along {
            if self.is_counted(one) {
                self.tally.add(vertex, one, (ways, self.length));
            }
        }
        let ended = along.iter().filter_map(|one| {
            let (_, part) = self.parts.ended(one, None)?;
            let seen = match known.may(&one.at(vertex), part) {
                May::Leaving(seen) if part.is_told() => Some(seen),
                May::End if part.is_told() => None,
                May::Not | May::End | May::Leaving(_) => return None,
            };
            self.parts.ended(one, seen).map(|(ended, _)| ended)
        });
        let ended = self.all(known, vertex, ended.collect());
        self.join(layer, (vertex, ended), (Some((knot, Step::End)), ways));
        let before = along.len();
        along.retain(|one| !self.parts.is_whole(one));
        let is_aim = |aims: &BTreeSet<V>| aims.contains(&vertex);
        if along.len() < before && self.sought.aims.as_ref().is_none_or(is_aim) {
            self.whole.entry(vertex).or_default().push(knot);
        }
        if !along.is_empty() {
            self.tips.push(Tip {
                knot,
                vertex,
                ways,
                along,
            });
        }
    }
}
