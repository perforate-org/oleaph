//! Room that those who wait are given as their turns come.

use std::sync::Arc;
use std::time::Instant;

use parking_lot::Mutex;

use crate::line::{Grant, Line, Ticket};
use crate::room::Room;
use crate::whose::Whose;

/// What tells one who waits that it has its place.
type Told = Box<dyn FnOnce(Place) + Send>;

/// Room for work, which those who want some take turns at.
#[derive(Clone)]
pub struct Gate(Arc<Mutex<Line<Told>>>);

impl std::fmt::Debug for Gate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Gate").finish_non_exhaustive()
    }
}

/// One who waits at a [`Gate`]: it stops waiting when this is dropped, and
/// keeps its place if it has it.
#[derive(Debug)]
#[must_use = "whoever drops it does not wait"]
pub struct Asked {
    gate: Gate,
    ticket: Ticket,
}

/// Room of a [`Gate`], given back when dropped. How long it was had is how
/// much whoever had it is behind the others.
#[derive(Debug)]
#[must_use = "whoever drops it has no room"]
pub struct Place {
    gate: Gate,
    grant: Grant,
    since: Instant,
}

impl Gate {
    /// A gate to `most` room.
    #[must_use]
    pub fn new(most: Room) -> Self {
        Self(Arc::new(Mutex::new(Line::new(most))))
    }

    /// Asks for room for `wants`, or for all there is if that is less, for
    /// work that is `whose`: `told` is given the place once its turn comes, by
    /// whoever gave the room back, so it is to do little; or before this
    /// returns.
    pub fn ask(
        &self,
        whose: Whose,
        wants: Room,
        told: impl FnOnce(Place) + Send + 'static,
    ) -> Asked {
        let ticket = self.0.lock().wait(whose, wants, Box::new(told));
        self.call();
        Asked {
            gate: self.clone(),
            ticket,
        }
    }

    /// Tells all those whose turn it is.
    fn call(&self) {
        // One at a time, as each is told without the lock: one that no longer
        // wants its place gives it back at once.
        while let Some((grant, told)) = self.next() {
            told(Place {
                gate: self.clone(),
                grant,
                since: Instant::now(),
            });
        }
    }

    fn next(&self) -> Option<(Grant, Told)> {
        self.0.lock().next()
    }
}

impl Drop for Asked {
    fn drop(&mut self) {
        self.gate.0.lock().leave(self.ticket);
        // It may have been the one that the room was kept for.
        self.gate.call();
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let took = u64::try_from(self.since.elapsed().as_micros()).unwrap_or(u64::MAX);
        self.gate.0.lock().end(&self.grant, took);
        self.gate.call();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{self, Receiver};

    use super::{Asked, Gate, Place};
    use crate::{Room, Whose};

    fn ask(gate: &Gate, party: &str) -> (Asked, Receiver<Place>) {
        let (sent, place) = mpsc::channel();
        let asked = gate.ask(Whose::of(party), Room::new(1, 0), move |had| {
            let _gone = sent.send(had);
        });
        (asked, place)
    }

    #[test]
    fn a_gate_does_not_show_who_waits() {
        let gate = Gate::new(Room::new(1, 0));
        assert_eq!(format!("{gate:?}"), "Gate { .. }");
    }

    #[test]
    fn a_place_goes_to_the_next_once_it_is_dropped() {
        let gate = Gate::new(Room::new(1, 0));
        let (_first, first) = ask(&gate, "a");
        let place = first.try_recv().unwrap();
        let (_second, second) = ask(&gate, "b");
        assert!(second.try_recv().is_err(), "it waits");
        drop(place);
        assert!(second.try_recv().is_ok());
    }

    #[test]
    fn whoever_is_gone_keeps_nobody_waiting() {
        let gate = Gate::new(Room::new(1, 0));
        let (_first, first) = ask(&gate, "a");
        let (gone, _never) = ask(&gate, "b");
        let (_last, last) = ask(&gate, "c");
        drop(gone);
        // One that has its place as it goes gives it back as well.
        let (_deaf, unheard) = ask(&gate, "d");
        drop(unheard);
        drop(first);
        assert!(last.try_recv().is_ok());
    }

    #[test]
    fn one_that_needs_much_and_leaves_lets_the_others_in() {
        let gate = Gate::new(Room::new(4, 4));
        let (sent, places) = mpsc::channel();
        let mut waiting = Vec::new();
        for (party, wants) in [("a", 1), ("b", 4), ("c", 1)] {
            let sent = sent.clone();
            waiting.push(
                gate.ask(Whose::of(party), Room::new(1, wants), move |place| {
                    sent.send((party, place)).unwrap();
                }),
            );
        }
        let first: Vec<_> = places.try_iter().collect();
        assert_eq!(
            first.iter().map(|(party, _)| *party).collect::<Vec<_>>(),
            ["a"]
        );
        drop(waiting.remove(1));
        assert_eq!(places.try_recv().unwrap().0, "c");
    }
}
