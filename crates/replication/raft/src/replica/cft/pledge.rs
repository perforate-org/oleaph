//! How far past its clock a shard's leader may answer reads.
//!
//! A read as of a moment is answered once nothing can still commit at or
//! before it. A leader need not wait for its shard's clock to pass the
//! moment for that: it remembers the last moment it answered at, and has
//! every command after apply past it. What it remembers is lost with it, so
//! its log holds a *pledge*: a moment past which no leader of its term
//! answers so. The first entry of a later term has every command from then
//! on apply past the pledge (`specs/snapshot/snapshot.qnt`, the actions
//! `raise`, `look` and `lead`).
//!
//! A pledge reaches a little past the leader's wall clock
//! ([`AHEAD`]), so that a leader asked for snapshots all the time writes
//! one entry for each such while, and one that is not writes none.

use std::time::Duration;

use oleaph_cft::Term;
use oleaph_codec::{DecodeError, Reader};
use oleaph_storage::Deadline;
use parking_lot::{Mutex, RwLock, RwLockReadGuard};

/// How far past its wall clock a leader pledges: it need not again before
/// half of it is over. The next leader holds its first answers back until
/// its clock is there, which is less than its election took.
pub(super) const AHEAD: Duration = Duration::from_millis(100);

/// The longest a leader holds an answer to a write back: what it is behind
/// the leader before it, whose clock was as far ahead of its own as a pledge
/// reaches.
const MOST_BEHIND: Duration = Duration::from_millis(200);

/// How much of a pledge is over when a leader makes the next.
const HALF: Duration = Duration::from_millis(50);

/// What a shard's log says of its leaders' answers, as part of what a
/// replica holds with the shard's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Pledge {
    /// The term of the last entry it saw.
    term: Term,
    /// The last moment a leader may answer at past the shard's clock.
    upto: Deadline,
    /// The first moment a command applies at: past what the leaders of
    /// earlier terms may have answered at.
    floor: Deadline,
}

impl Default for Pledge {
    fn default() -> Self {
        Self::new()
    }
}

impl Pledge {
    /// Of a shard no leader of which answered anything.
    pub(crate) const fn new() -> Self {
        Self {
            term: Term::ZERO,
            upto: Deadline::new(0),
            floor: Deadline::new(0),
        }
    }

    /// Of a shard that a split makes of the one this is of: whoever leads
    /// it knows nothing of what the leader before the split answered.
    pub(crate) fn inherited(self) -> Self {
        Self {
            term: Term::ZERO,
            ..self.passed()
        }
    }

    /// The last moment a leader may answer at past the shard's clock.
    pub(super) const fn upto(self) -> Deadline {
        self.upto
    }

    /// How long a clock that shows `now` takes to be where commands apply:
    /// no longer than [`MOST_BEHIND`], so that a clock set wrong slows
    /// writes down and does not stop them.
    pub(super) fn behind(self, now: Deadline) -> Duration {
        ahead(self.floor, now).min(MOST_BEHIND)
    }

    /// An entry of `term` is next.
    pub(crate) fn enter(&mut self, term: Term) {
        if term > self.term {
            *self = Self {
                term,
                ..self.passed()
            };
        }
    }

    /// The leader may answer up to `moment`.
    pub(crate) fn raise(&mut self, moment: Deadline) {
        self.upto = self.upto.max(moment);
    }

    /// The moment a command stamped with `moment` applies at.
    pub(crate) fn applies_at(self, moment: Deadline) -> Deadline {
        moment.max(self.floor)
    }

    /// With every command from now on past what was pledged, if anything.
    fn passed(self) -> Self {
        if self.upto == Deadline::new(0) {
            return self;
        }
        Self {
            floor: self.floor.max(self.upto.next()),
            ..self
        }
    }

    /// Writes `term u64 | upto u64 | floor u64`.
    pub(super) fn put(self, out: &mut Vec<u8>) {
        for part in [self.term.get(), self.upto.micros(), self.floor.micros()] {
            out.extend_from_slice(&part.to_le_bytes());
        }
    }

    /// Reads what [`Pledge::put`] wrote.
    pub(super) fn read(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            term: Term::new(reader.read()?),
            upto: Deadline::from_micros(reader.read()?),
            floor: Deadline::from_micros(reader.read()?),
        })
    }
}

/// What a leader remembers of its answers past its shard's clock.
#[derive(Debug)]
pub(super) struct Answered {
    /// The last moment it answered at. A command is stamped past it, and
    /// proposed, under the lock: one stamped before it moved on is on its
    /// way to the log by then.
    last: RwLock<Deadline>,
    /// The last moment it asked its log to hold a pledge of.
    asked: Mutex<Deadline>,
}

/// A stamp for a command, held until the command is proposed.
#[derive(Debug)]
pub(super) struct Stamp<'a> {
    moment: Deadline,
    _held: RwLockReadGuard<'a, Deadline>,
}

impl Stamp<'_> {
    /// The moment to stamp the command with.
    pub(super) const fn moment(&self) -> Deadline {
        self.moment
    }
}

impl Answered {
    /// Nothing.
    pub(super) const fn nothing() -> Self {
        Self {
            last: RwLock::new(Deadline::new(0)),
            asked: Mutex::new(Deadline::new(0)),
        }
    }

    /// A stamp for a command proposed at `now`, past every answer.
    pub(super) fn stamp(&self, now: Deadline) -> Stamp<'_> {
        let held = self.last.read();
        let first = if *held == Deadline::new(0) {
            *held
        } else {
            held.next()
        };
        Stamp {
            moment: now.max(first),
            _held: held,
        }
    }

    /// It answers at `moment`: what is stamped from now on is past it.
    pub(super) fn answer(&self, moment: Deadline) {
        if *self.last.read() >= moment {
            return;
        }
        let mut last = self.last.write();
        *last = last.max(moment);
    }

    /// The moment to pledge next at `now`, where the log holds `pledged`:
    /// once half of that is over, unless it asked for one already.
    pub(super) fn next_pledge(&self, now: Deadline, pledged: Deadline) -> Option<Deadline> {
        let soon = later(now, HALF);
        let mut asked = self.asked.lock();
        if pledged.max(*asked) >= soon {
            return None;
        }
        *asked = later(now, AHEAD);
        Some(*asked)
    }
}

/// The moment `wait` after `moment`.
fn later(moment: Deadline, wait: Duration) -> Deadline {
    let wait = u64::try_from(wait.as_micros()).unwrap_or(u64::MAX);
    Deadline::from_micros(moment.micros().saturating_add(wait))
}

/// How long until `moment` at `now`, if it is ahead by no more than a leader
/// pledges.
pub(super) fn until(moment: Deadline, now: Deadline) -> Option<Duration> {
    let wait = ahead(moment, now);
    (wait <= AHEAD).then_some(wait)
}

/// How far `moment` is ahead of `now`, if it is.
const fn ahead(moment: Deadline, now: Deadline) -> Duration {
    Duration::from_micros(moment.micros().saturating_sub(now.micros()))
}

#[cfg(test)]
mod tests;
