//! The commands handed to a replica while it is at work.
//!
//! A replica takes one step at a time, and a step that makes a block takes
//! milliseconds: it signs the block and writes it down. Were each command a
//! step of its own, those that come one by one would wait for one another's
//! blocks. So they gather here, and the next step takes them all: the first
//! to put one waits for the step under way and starts the next, and those
//! after it need not wait to hand theirs in.

use std::mem::take;
use std::sync::Arc;

use futures_channel::oneshot;
use parking_lot::Mutex;

use super::foresight::Foresight;
use super::room::Place;
#[cfg(test)]
use super::room::Room;
#[cfg(test)]
use crate::dag::Lane;
use crate::dag::{Laned, Member};
use crate::replica::Settled;
use crate::view::Time;

/// Someone who waits for a command to run, with the room the command takes
/// until then, whether or not they still listen.
#[derive(Debug)]
pub(super) struct Listener {
    sender: oneshot::Sender<Settled>,
    _place: Place,
}

impl Listener {
    /// Who hears by `sender` of the command that takes `place`.
    pub(super) const fn new(sender: oneshot::Sender<Settled>, place: Place) -> Self {
        Self {
            sender,
            _place: place,
        }
    }

    /// Who hears by `sender` of a command that takes hardly any room.
    #[cfg(test)]
    pub(super) fn alone(sender: oneshot::Sender<Settled>) -> Self {
        let room = Room::of(&crate::fixture::shard());
        Self::new(sender, room.place(Lane::Node, 0).unwrap())
    }

    /// Tells them of `settled`. One who gave up no longer listens.
    fn tell(self, settled: Settled) {
        let _gone = self.sender.send(settled);
    }
}

/// Whoever waits for a command to run.
#[derive(Debug)]
pub(super) enum Waiter {
    /// One, for all that became of it.
    One(Listener),
    /// One for each ingress of a batch, in their order.
    Each(Vec<Listener>),
}

impl Waiter {
    /// Tells whoever waits that the command settled as `settled`: each of
    /// a batch what became of its own, or, when the batch settled as one,
    /// all the same.
    pub(super) fn tell(self, settled: &Settled) {
        match (self, settled) {
            (Self::One(listener), _) => listener.tell(settled.clone()),
            (Self::Each(listeners), Settled::Batch(each)) => {
                for (listener, own) in listeners.into_iter().zip(each) {
                    listener.tell(own.clone());
                }
            }
            (Self::Each(listeners), _) => {
                for listener in listeners {
                    listener.tell(settled.clone());
                }
            }
        }
    }
}

/// A command handed in, with whoever waits for it to run.
#[derive(Debug)]
pub(super) struct Handed {
    /// Its bytes.
    command: Vec<u8>,
    given: Laned,
    waiter: Waiter,
}

impl Handed {
    /// The command of the bytes `command`, `given` as the member takes it.
    pub(super) const fn new(command: Vec<u8>, given: Laned, waiter: Waiter) -> Self {
        Self {
            command,
            given,
            waiter,
        }
    }

    pub(super) fn into_parts(self) -> (Vec<u8>, Laned, Waiter) {
        (self.command, self.given, self.waiter)
    }
}

/// Whose turn it is to have the member take in what was handed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Charge {
    /// Whoever put this one: there was none.
    First,
    /// Whoever put the first of those before it.
    After,
}

/// The commands handed in that the member is yet to be given.
#[derive(Debug)]
pub(super) struct Intake {
    handed: Mutex<Vec<Handed>>,
    /// What checks their signatures before the member does.
    foresight: Mutex<Arc<Foresight>>,
}

impl Intake {
    /// None yet, for `member`, at `now`.
    pub(super) fn of(member: &Member, now: Time) -> Self {
        Self {
            handed: Mutex::default(),
            foresight: Mutex::new(Arc::new(Foresight::of(member, now))),
        }
    }

    /// What checks signatures as the member did when it last took some in.
    pub(super) fn foresight(&self) -> Arc<Foresight> {
        Arc::clone(&self.foresight.lock())
    }

    /// Checks signatures as `member` does at `now` from here on.
    pub(super) fn look(&self, member: &Member, now: Time) {
        let foresight = Arc::new(Foresight::of(member, now));
        *self.foresight.lock() = foresight;
    }

    /// Hands `handed` in after the others. Whose turn it is then has to
    /// [take](Self::take) them all.
    pub(super) fn put(&self, handed: Handed) -> Charge {
        let mut all = self.handed.lock();
        all.push(handed);
        match all.len() {
            1 => Charge::First,
            _ => Charge::After,
        }
    }

    /// All that were handed in, in that order, for `member` to take in
    /// at `now`.
    pub(super) fn take(&self, member: &Member, now: Time) -> Vec<Handed> {
        self.look(member, now);
        take(&mut self.handed.lock())
    }
}
