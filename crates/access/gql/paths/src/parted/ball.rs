//! All that is some edges from one end of the ways.

use std::collections::{BTreeSet, HashMap};
use std::hash::Hash;
use std::mem;

use super::Turn;
use super::known::Known;
use super::part::{Along, At, May, Part, Parts, Read, Seen};
use crate::Side;
use crate::held::bytes_of;

/// A vertex, and how far along the parts a way to it is. Nothing is seen in it of
/// where parts ended.
pub(super) type Place<V, S> = (V, Along<S>);

/// A place that is come to next, and from where; from none at first.
#[derive(Debug)]
struct Arrival<V, S> {
    near: Option<Place<V, S>>,
    place: Place<V, S>,
}

/// The places that lead to one.
#[derive(Debug)]
struct Before<V, S> {
    /// By an edge.
    edge: Vec<Place<V, S>>,
    /// As a part ends there.
    end: BTreeSet<Along<S>>,
}

/// All places that are some edges from one end of the ways.
#[derive(Debug)]
pub(super) struct Ball<V, S> {
    side: Side,
    /// The parts as they come from that end, of which none reads another.
    parts: Parts,
    /// What is answered about each part, from the beginning.
    read: Vec<Read>,
    /// How far each place is.
    reached: HashMap<Place<V, S>, usize>,
    /// How far the outermost are.
    radius: usize,
    before: HashMap<Place<V, S>, Before<V, S>>,
    outermost: Vec<Place<V, S>>,
    /// The next places, but for those where a part ends at once.
    arrivals: Vec<Arrival<V, S>>,
    /// How many places lead to others.
    steps: usize,
}

impl<V: Copy + Ord + Hash, S: Seen> Ball<V, S> {
    pub(super) fn around(root: V, side: Side, parts: Parts, read: Vec<Read>) -> Self {
        Self {
            side,
            parts,
            read,
            reached: HashMap::new(),
            radius: 0,
            before: HashMap::new(),
            outermost: Vec::new(),
            arrivals: vec![Arrival {
                near: None,
                place: (root, Along::begun()),
            }],
            steps: 0,
        }
    }

    /// The question about `vertex` in `part`, for ways that go from `side`.
    pub(super) fn question(&self, side: Side, part: usize, vertex: V) -> At<V, S> {
        let read = self.read.get(part).copied().unwrap_or(Read::All);
        At::plain(side, part, vertex).reading(read)
    }

    /// The question which edges lead on from `place`.
    fn at(&self, (vertex, along): &Place<V, S>) -> At<V, S> {
        let part = match self.side {
            Side::Begin => along.part(),
            Side::End => self.mirrored(along.part()),
        };
        self.question(self.side, part, *vertex)
    }

    /// The question whether the part that `along` is in may end at `vertex`.
    fn end(&self, vertex: V, along: &Along<S>) -> At<V, S> {
        let part = match self.side {
            Side::Begin => along.part(),
            // It is the part before it that does.
            Side::End => self.mirrored(along.part()).saturating_sub(1),
        };
        self.question(Side::Begin, part, vertex)
    }

    /// The number from the other end of the part that has the number `part` from
    /// this one.
    const fn mirrored(&self, part: usize) -> usize {
        let after = part.saturating_add(1);
        self.parts.len().saturating_sub(after)
    }

    /// How far along one at `place` is, and may be once parts end at once, as far
    /// as they `may`, which is told what is asked for that.
    fn all(
        &self,
        (vertex, along): &Place<V, S>,
        mut may: impl FnMut(At<V, S>, Part) -> May<S>,
    ) -> Vec<Along<S>> {
        let mut all = self.parts.ending(along.clone(), |last, part| {
            may(self.end(*vertex, last), part)
        });
        // Whole ways are not gone on with: it is told where the balls meet.
        all.retain(|one| !self.parts.is_whole(one));
        all
    }

    /// Doubts whether parts end at the arrivals, unless that is `known`.
    pub(super) fn doubt<E: Copy + Ord>(&self, known: &mut Known<V, E, S>) {
        for arrival in &self.arrivals {
            let _all = self.all(&arrival.place, |at, part| known.might(at, part));
        }
    }

    /// Takes the steps from the outermost places, if there are any, but wants their
    /// edges if they are not `known`.
    pub(super) fn step<E: Copy + Ord>(&mut self, known: &mut Known<V, E, S>) -> Turn {
        for place in &self.outermost {
            known.want(self.at(place));
        }
        if !known.is_enough() {
            return Turn::Ends;
        }
        let outermost = mem::take(&mut self.outermost);
        if outermost.is_empty() {
            return Turn::Ends;
        }
        for place in outermost {
            let Some(along) = self.parts.further(&place.1) else {
                continue;
            };
            let edges = known.edges(&self.at(&place)).iter();
            let far: BTreeSet<_> = edges.map(|(_, far)| *far).collect();
            self.arrivals.extend(far.into_iter().map(|far| Arrival {
                near: Some(place.clone()),
                place: (far, along.clone()),
            }));
        }
        self.radius = self.radius.saturating_add(1);
        Turn::Steps
    }

    /// Comes to the arrivals, and to where parts end there at once if they may, as
    /// is `known`. Whether there were any.
    pub(super) fn arrive<E: Copy + Ord>(&mut self, known: &Known<V, E, S>) -> Turn {
        let arrivals = mem::take(&mut self.arrivals);
        if arrivals.is_empty() {
            return Turn::Ends;
        }
        for Arrival { mut near, place } in arrivals {
            let mut last = None;
            for along in self.all(&place, |at, part| known.may(&at, part)) {
                let one = (place.0, along.clone());
                let before = self.before.entry(one.clone()).or_insert_with(|| Before {
                    // Most are come to by one.
                    edge: Vec::with_capacity(1),
                    end: BTreeSet::new(),
                });
                let many = before.edge.len().saturating_add(before.end.len());
                before.edge.extend(near.take());
                before.end.extend(last.replace(along));
                let more = before.edge.len().saturating_add(before.end.len());
                let new = more.saturating_sub(many);
                self.steps = self.steps.saturating_add(new);
                self.reach(one);
            }
        }
        Turn::Steps
    }

    /// Has `place` be outermost if it was not come to before.
    fn reach(&mut self, place: Place<V, S>) {
        if !self.reached.contains_key(&place) {
            self.outermost.push(place.clone());
            let _new = self.reached.insert(place, self.radius);
        }
    }

    /// How many bytes it takes, but for what is read of where parts ended.
    pub(super) fn bytes(&self) -> usize {
        let reached = bytes_of::<(Place<V, S>, usize)>(self.reached.capacity());
        let before = bytes_of::<(Place<V, S>, Before<V, S>)>(self.before.capacity());
        let places = self.steps.saturating_add(self.outermost.len());
        let places = bytes_of::<Place<V, S>>(places);
        let arrivals = bytes_of::<Arrival<V, S>>(self.arrivals.len());
        let all = [reached, before, places, arrivals];
        all.into_iter().fold(0, usize::saturating_add)
    }

    pub(super) const fn radius(&self) -> usize {
        self.radius
    }

    /// How many places are outermost.
    pub(super) const fn breadth(&self) -> usize {
        self.outermost.len()
    }

    /// Its places, each with how far it is.
    pub(super) fn places(&self) -> impl ExactSizeIterator<Item = (&Place<V, S>, usize)> {
        self.reached.iter().map(|(place, far)| (place, *far))
    }

    /// The places that lead to `place`, each with how many edges are between.
    pub(super) fn before(&self, place: &Place<V, S>) -> impl Iterator<Item = (usize, Place<V, S>)> {
        let vertex = place.0;
        self.before.get(place).into_iter().flat_map(move |before| {
            let edge = before.edge.iter().map(|near| (1, near.clone()));
            let end = before.end.iter();
            edge.chain(end.map(move |along| (0, (vertex, along.clone()))))
        })
    }

    /// Whether some way of `parts` goes through an outermost place of it and one
    /// of `back`, which is around the other end.
    pub(super) fn touches(&self, back: &Self, parts: &Parts) -> bool {
        let mut there: HashMap<V, Vec<&Along<S>>> = HashMap::new();
        for (vertex, along) in &back.outermost {
            there.entry(*vertex).or_default().push(along);
        }
        self.outermost.iter().any(|(vertex, ahead)| {
            let mut met = there.get(vertex).into_iter().flatten();
            met.any(|met| parts.join(ahead, met))
        })
    }
}
