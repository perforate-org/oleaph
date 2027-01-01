//! How far it is to where the ways end.

use std::collections::{BTreeSet, HashMap};
use std::hash::Hash;

use super::ball::{Ball, Place};
use super::part::{Along, Parts, Seen};
use crate::held::bytes_of;

/// How far it is at least from a place to where the ways end, for ways of some
/// length.
#[derive(Debug)]
pub(super) struct Left<V, S> {
    end: V,
    /// The longest ways it is told for, if there is an end to that.
    most: Option<usize>,
    /// From the places that were come to from the beginning.
    ahead: HashMap<Place<V, S>, usize>,
    /// From those that were come to from the end, as far along as they are from
    /// there.
    back: HashMap<V, Vec<(Along<S>, usize)>>,
    /// How many these are.
    places: usize,
}

impl<V: Copy + Ord + Hash, S: Seen> Left<V, S> {
    /// From nowhere, as no way may end at `end`.
    pub(super) fn nowhere(end: V) -> Self {
        Self {
            end,
            most: None,
            ahead: HashMap::new(),
            back: HashMap::new(),
            places: 0,
        }
    }

    /// How far it is to `end` for ways of `parts` that have at most `most` edges,
    /// of what is around where they begin and `back`, which is around `end`.
    pub(super) fn to(
        (end, most): (V, Option<usize>),
        parts: &Parts,
        (ahead, back): (&Ball<V, S>, &Ball<V, S>),
    ) -> Self {
        let mut left = Self {
            most,
            places: back.places().len(),
            ..Self::nowhere(end)
        };
        for ((vertex, along), far) in back.places() {
            let there = left.back.entry(*vertex).or_default();
            there.push((along.clone(), far));
        }
        left.spread(parts, ahead);
        left
    }

    /// How many bytes it takes.
    pub(super) fn bytes(&self) -> usize {
        let ahead = bytes_of::<(Place<V, S>, usize)>(self.ahead.capacity());
        let back = bytes_of::<(V, Vec<(Along<S>, usize)>)>(self.back.capacity());
        let places = bytes_of::<(Along<S>, usize)>(self.places);
        ahead.saturating_add(back).saturating_add(places)
    }

    /// Whether there may be longer ways than it is told for.
    pub(super) const fn is_short(&self) -> bool {
        self.most.is_some()
    }

    /// Whether a way of `parts` that has `length` edges and is so far `along` at
    /// `vertex` may still come to the end in time.
    pub(super) fn is_near(
        &self,
        parts: &Parts,
        (vertex, along): (V, &Along<S>),
        length: usize,
    ) -> bool {
        let left = if parts.is_whole(along) {
            (vertex == self.end).then_some(0)
        } else {
            let ahead = self.ahead.get(&(vertex, along.loose())).copied();
            ahead.or_else(|| self.straight(parts, (vertex, along)))
        };
        let whole = left.map(|left| length.saturating_add(left));
        whole.is_some_and(|whole| self.most.is_none_or(|most| whole <= most))
    }

    /// How far it is from a place that was come to from the end.
    fn straight(&self, parts: &Parts, (vertex, along): (V, &Along<S>)) -> Option<usize> {
        let there = self.back.get(&vertex)?.iter();
        let there = there.filter(|(back, _)| parts.join(along, back));
        there.map(|(_, far)| *far).min()
    }

    /// Tells how far it is from the places of `ahead`, from which ways of `parts`
    /// come to where it is told.
    fn spread(&mut self, parts: &Parts, ahead: &Ball<V, S>) {
        let there = ahead.places().filter_map(|(place, _)| {
            let far = self.straight(parts, (place.0, &place.1))?;
            Some((far, place.clone()))
        });
        let mut open: BTreeSet<_> = there.collect();
        while let Some((far, place)) = open.pop_first() {
            if self.ahead.contains_key(&place) {
                continue;
            }
            let before = ahead.before(&place);
            open.extend(before.map(|(edges, near)| (far.saturating_add(edges), near)));
            let _new = self.ahead.insert(place, far);
        }
    }
}
