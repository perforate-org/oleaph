//! A search from both ends of the ways, for how far it is from anywhere to
//! where they end.

use std::hash::Hash;

use super::Turn;
use super::ball::Ball;
use super::known::Known;
use super::left::Left;
use super::part::{At, May, Part, Parts, Seen};
use crate::Side;

/// When a search from both ends tells how far it is.
#[derive(Debug, Clone, Copy)]
enum Tells {
    /// Once the balls meet.
    Met,
    /// Once they hold so much.
    Holding(usize),
    /// Not any more, as it told all.
    Nothing,
}

/// A search from both ends.
#[derive(Debug)]
pub(super) struct Both<V, S> {
    parts: Parts,
    end: V,
    ahead: Ball<V, S>,
    back: Ball<V, S>,
    /// The question whether the ways may end where they are to, with the last part.
    aim: Option<(At<V, S>, Part)>,
    tells: Tells,
}

impl<V: Copy + Ord + Hash, S: Seen> Both<V, S> {
    /// A search for ways of `parts` between two vertices.
    pub(super) fn new(parts: &[Part], (start, end): (V, V)) -> Self {
        let parts = Parts::of(parts.iter().copied());
        let read = parts.read();
        let parts = parts.loose();
        let ahead = Ball::around(start, Side::Begin, parts.clone(), read.clone());
        let back = Ball::around(end, Side::End, parts.reversed(), read);
        let last = parts.len().saturating_sub(1);
        let aim = ahead.question(Side::Begin, last, end);
        Self {
            aim: parts.last().map(|part| (aim, part)),
            ahead,
            back,
            end,
            parts,
            tells: Tells::Met,
        }
    }

    /// How much it holds, in places.
    pub(super) fn held(&self) -> usize {
        let ahead = self.ahead.places().len();
        ahead.saturating_add(self.back.places().len())
    }

    /// How many bytes it takes.
    pub(super) fn bytes(&self) -> usize {
        self.ahead.bytes().saturating_add(self.back.bytes())
    }

    /// Has it tell no more before it holds somewhat more than it does, as what it
    /// told last was in vain and had something hold `had`. So there is an end to
    /// how often anything is looked at in vain. That is a few times, as to read
    /// more than is needed costs more.
    pub(super) fn outgrow(&mut self, had: usize) {
        if let Tells::Holding(_) = self.tells {
            let held = self.held();
            let more = held.saturating_add(had).div_ceil(8);
            self.tells = Tells::Holding(held.saturating_add(more));
        }
    }

    /// Goes on as far as what is `known` allows, and asks for the rest. Tells how
    /// far it is to the end once there may be ways, for longer ones each time.
    pub(super) fn go_on<E: Copy + Ord>(
        &mut self,
        known: &mut Known<V, E, S>,
    ) -> Option<Left<V, S>> {
        if matches!(self.tells, Tells::Nothing) {
            return None;
        }
        loop {
            self.doubt(known);
            if !known.is_enough() {
                return None;
            }
            if self.is_refused(known) {
                self.tells = Tells::Nothing;
                return Some(Left::nowhere(self.end));
            }
            let turns = [self.ahead.arrive(known), self.back.arrive(known)];
            let is_new = turns.iter().any(|turn| matches!(turn, Turn::Steps));
            if is_new && self.has_grown() {
                self.tells = Tells::Holding(self.held());
                let most = self.ahead.radius().saturating_add(self.back.radius());
                return Some(self.left(Some(most)));
            }
            if matches!(self.few().step(known), Turn::Steps) {
                continue;
            }
            if !known.is_enough() {
                return None;
            }
            // There is nothing further around one of the ends.
            self.tells = Tells::Nothing;
            return Some(self.left(None));
        }
    }

    /// The ball that has fewer places outermost.
    const fn few(&mut self) -> &mut Ball<V, S> {
        if self.ahead.breadth() <= self.back.breadth() {
            &mut self.ahead
        } else {
            &mut self.back
        }
    }

    /// Doubts what is asked for the arrivals and is not known.
    fn doubt<E: Copy + Ord>(&self, known: &mut Known<V, E, S>) {
        if let Some((aim, part)) = &self.aim {
            let _may = known.might(aim.clone(), *part);
        }
        self.ahead.doubt(known);
        self.back.doubt(known);
    }

    /// Whether no way may end where it is to.
    fn is_refused<E: Copy + Ord>(&self, known: &Known<V, E, S>) -> bool {
        let aim = self.aim.as_ref();
        aim.is_some_and(|(aim, part)| matches!(known.may(aim, *part), May::Not))
    }

    /// Whether the balls hold as much as they are to for it to tell something.
    fn has_grown(&self) -> bool {
        match self.tells {
            Tells::Met => self.ahead.touches(&self.back, &self.parts),
            Tells::Holding(least) => self.held() >= least,
            Tells::Nothing => false,
        }
    }

    /// How far it is at least from what the balls have to the end, for ways of at
    /// most `most` edges.
    fn left(&self, most: Option<usize>) -> Left<V, S> {
        Left::to((self.end, most), &self.parts, (&self.ahead, &self.back))
    }
}
