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
use crate::dag::{Laned, Member};
use crate::replica::Settled;
use crate::view::Time;

/// Whoever waits for a command to run.
#[derive(Debug)]
pub(super) enum Waiter {
    /// One, for all that became of it.
    One(oneshot::Sender<Settled>),
    /// One for each ingress of a batch, in their order.
    Each(Vec<oneshot::Sender<Settled>>),
}

impl Waiter {
    /// Tells whoever waits that the command settled as `settled`: each of
    /// a batch what became of its own, or, when the batch settled as one,
    /// all the same. One who gave up no longer listens.
    pub(super) fn tell(self, settled: &Settled) {
        match (self, settled) {
            (Self::One(sender), _) => {
                let _gone = sender.send(settled.clone());
            }
            (Self::Each(senders), Settled::Batch(each)) => {
                for (sender, own) in senders.into_iter().zip(each) {
                    let _gone = sender.send(own.clone());
                }
            }
            (Self::Each(senders), _) => {
                for sender in senders {
                    let _gone = sender.send(settled.clone());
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
