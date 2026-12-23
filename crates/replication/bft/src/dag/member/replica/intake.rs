//! The commands handed to a replica while it is at work.
//!
//! A replica takes one step at a time, and a step that makes a block takes
//! milliseconds: it signs the block and writes it down. Were each command a
//! step of its own, those that come one by one would wait for one another's
//! blocks. So they gather here, and the next step takes them all: the first
//! to put one waits for the step under way and starts the next, and those
//! after it need not wait to hand theirs in.

use std::mem::take;

use futures_channel::oneshot;
use parking_lot::Mutex;

use super::foresight::Foresight;
use crate::dag::{Given, Member};
use crate::replica::Settled;

/// A command handed in, with whoever waits for it to run.
#[derive(Debug)]
pub(super) struct Handed {
    /// Its bytes.
    command: Vec<u8>,
    given: Given,
    sender: oneshot::Sender<Settled>,
}

impl Handed {
    /// The command of the bytes `command`, `given` as the member takes it.
    pub(super) const fn new(
        command: Vec<u8>,
        given: Given,
        sender: oneshot::Sender<Settled>,
    ) -> Self {
        Self {
            command,
            given,
            sender,
        }
    }

    pub(super) fn into_parts(self) -> (Vec<u8>, Given, oneshot::Sender<Settled>) {
        (self.command, self.given, self.sender)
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
    foresight: Mutex<Foresight>,
}

impl Intake {
    /// None yet, for `member`.
    pub(super) fn of(member: &Member) -> Self {
        Self {
            handed: Mutex::default(),
            foresight: Mutex::new(Foresight::of(member)),
        }
    }

    /// What checks signatures as the member did when it last took some in.
    pub(super) fn foresight(&self) -> Foresight {
        self.foresight.lock().clone()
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

    /// All that were handed in, in that order, for `member` to take in.
    pub(super) fn take(&self, member: &Member) -> Vec<Handed> {
        *self.foresight.lock() = Foresight::of(member);
        take(&mut self.handed.lock())
    }
}
