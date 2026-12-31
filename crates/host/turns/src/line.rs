//! Those who wait, and whose turn it is among them.

use std::collections::BTreeMap;

use oleaph_shares::Portion;

use crate::level::Level;
use crate::room::Room;
use crate::whose::{Sender, Whose};

/// How much of the room the requests to one party have under way.
const OF_PARTY: Portion = Portion::Twice;

/// How much of it those of one party's that come from one place do: less, so
/// that what the party may have beyond that is for others who ask it.
const OF_SENDER: Portion = Portion::HalfMore;

/// Those who wait for room, each with a `T`.
#[derive(Debug)]
pub(crate) struct Line<T> {
    most: Room,
    left: Room,
    parties: Level<u64, Party<T>>,
    /// The number the next that comes gets.
    next: u64,
}

/// What a party has waiting.
#[derive(Debug)]
struct Party<T> {
    senders: Level<Option<Sender>, BTreeMap<u64, Waiting<T>>>,
    /// What the last of its requests that ended cost.
    usual: u64,
}

impl<T> Default for Party<T> {
    fn default() -> Self {
        Self {
            senders: Level::default(),
            usual: 0,
        }
    }
}

/// One that waits.
#[derive(Debug)]
struct Waiting<T> {
    wants: Room,
    waiter: T,
}

/// One that waits, as it is known to the line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Ticket {
    whose: Whose,
    number: u64,
}

/// Room that was given to one that waited.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Grant {
    whose: Whose,
    room: Room,
    /// What it was charged ahead of time.
    charged: u64,
}

/// How the first of someone's requests fits as its turn comes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fit {
    /// It has its turn, which leaves so much.
    Leaving(Room),
    /// There is not enough room. What comes back is kept for it, so that small
    /// ones do not keep a large one waiting for good.
    Kept,
    /// The others are to go on: whoever asks has much under way.
    Passed,
}

impl<T> Line<T> {
    /// A line for `most` room.
    pub(crate) fn new(most: Room) -> Self {
        Self {
            most,
            left: most,
            parties: Level::default(),
            next: 0,
        }
    }

    /// `waiter` waits for room for `wants`, or for all there is if that is
    /// less.
    pub(crate) fn wait(&mut self, whose: Whose, wants: Room, waiter: T) -> Ticket {
        let number = self.next;
        self.next = number.wrapping_add(1);
        let wants = wants.within(self.most);
        let (party, from) = whose.parts();
        let party = self.parties.wait(party, number);
        let waiting = party.senders.wait(from, number);
        let _none = waiting.insert(number, Waiting { wants, waiter });
        Ticket { whose, number }
    }

    /// The one of `ticket` waits no longer.
    pub(crate) fn leave(&mut self, ticket: Ticket) {
        drop(self.take(ticket));
    }

    /// Takes the one of `ticket` out of the line, if it is there still.
    fn take(&mut self, ticket: Ticket) -> Option<Waiting<T>> {
        let (party, from) = ticket.whose.parts();
        let senders = &mut self.parties.waiting_of(party)?.senders;
        let waiting = senders.waiting_of(from)?;
        let taken = waiting.remove(&ticket.number);
        if waiting.is_empty() {
            senders.rest(from);
        }
        if senders.in_turn().next().is_none() {
            self.parties.rest(party);
        }
        taken
    }

    /// The next that has its turn, if there is room for it.
    pub(crate) fn next(&mut self) -> Option<(Grant, T)> {
        let (ticket, left) = self.first()?;
        let Waiting { wants, waiter } = self.take(ticket)?;
        self.left = left;
        let whose = ticket.whose;
        let (party, from) = whose.parts();
        self.parties.turn(party, wants);
        let of = self.parties.waiting_of(party)?;
        let charged = of.usual;
        of.senders.turn(from, wants);
        self.charge(whose, (charged, 0));
        let grant = Grant {
            whose,
            room: wants,
            charged,
        };
        Some((grant, waiter))
    }

    /// Whose turn it is, and what that leaves.
    fn first(&self) -> Option<(Ticket, Room)> {
        let parties = self.parties.in_turn();
        let mut each = parties.flat_map(|(party, of)| {
            let senders = of.waiting().senders.in_turn();
            senders.filter_map(move |(from, sender)| {
                let (number, waiting) = sender.waiting().first_key_value()?;
                let whose = Whose::known(party, from);
                let ticket = Ticket {
                    whose,
                    number: *number,
                };
                Some((ticket, self.fit((of.held(), sender.held()), waiting.wants)))
            })
        });
        let (ticket, fit) = each.find(|(_, fit)| *fit != Fit::Passed)?;
        match fit {
            Fit::Leaving(left) => Some((ticket, left)),
            Fit::Kept | Fit::Passed => None,
        }
    }

    /// How `wants` fits, for one whose turn it is if it does, whose party holds
    /// `party` and whose sender holds `sender`.
    fn fit(&self, (party, sender): (Room, Room), wants: Room) -> Fit {
        let Some(left) = self.left.minus(wants) else {
            return if party.is_none() {
                Fit::Kept
            } else {
                Fit::Passed
            };
        };
        let lets =
            |held: Room, portion| held.is_none() || held.plus(wants).is_within(portion, left);
        if lets(party, OF_PARTY) && lets(sender, OF_SENDER) {
            Fit::Leaving(left)
        } else {
            Fit::Passed
        }
    }

    /// Takes back the room of `grant`, which was had for `took`, in whatever
    /// time is measured in.
    pub(crate) fn end(&mut self, grant: &Grant, took: u64) {
        let (party, from) = grant.whose.parts();
        self.left = self.left.plus(grant.room).within(self.most);
        let cost = took.saturating_mul(grant.room.share_of(self.most));
        self.parties.give_back(party, grant.room, cost);
        if let Some(of) = self.parties.waiting_of(party) {
            of.usual = cost;
            of.senders.give_back(from, grant.room, cost);
        }
        self.charge(grant.whose, (cost, grant.charged));
    }

    /// Moves the clocks of `whose` on by the first of `by`, and back by the
    /// second.
    fn charge(&mut self, whose: Whose, by: (u64, u64)) {
        let (party, from) = whose.parts();
        self.parties.charge(party, by);
        if let Some(of) = self.parties.waiting_of(party) {
            of.senders.charge(from, by);
        }
    }
}

#[cfg(test)]
mod tests;
