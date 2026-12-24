//! How long a shard's batches and their writes take to settle, and which
//! way of gathering the writes that says is the better.
//!
//! Where batches land about as fast as any did, the committee keeps up,
//! and a write that waits for others only settles later. Where they take
//! longer, it may be that they wait for each other at the members, which
//! larger ones spare work, as Stout has it (Mccullough et al., USENIX ATC
//! 2010); or that a member is lost, which none helps. So [`Pace`] finds
//! out: it gathers the writes both ways by turns, and keeps to the one
//! that has them settle sooner, from when each came until it settled.
//! That they settle, not that batches do, is what a client sees, and
//! Borisov et al. propose to decide so for Nagle's algorithm, in
//! "Batching with End-to-End Performance Estimation" (`HotOS` 2025).

use std::collections::BTreeSet;

use oleaph_consensus::NodeId;

/// How a shard's writes gather for a batch.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Gather {
    /// They go soon, in more batches.
    Little,
    /// They wait for more, in fewer batches.
    #[default]
    Much,
}

impl Gather {
    /// The other way.
    const fn other(self) -> Self {
        match self {
            Self::Little => Self::Much,
            Self::Much => Self::Little,
        }
    }
}

/// Writes, and how long they took together, in microseconds.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct Settled {
    writes: u64,
    micros: u64,
}

impl Settled {
    /// One write, that took `micros`.
    pub(super) const fn once(micros: u64) -> Self {
        Self { writes: 1, micros }
    }

    /// These and `others`.
    pub(super) const fn and(self, others: Self) -> Self {
        Self {
            writes: self.writes.saturating_add(others.writes),
            micros: self.micros.saturating_add(others.micros),
        }
    }

    /// These, had each taken `micros` more.
    const fn later(self, micros: u64) -> Self {
        Self {
            writes: self.writes,
            micros: self
                .micros
                .saturating_add(micros.saturating_mul(self.writes)),
        }
    }

    /// How long each took: `None` of none.
    const fn mean(self) -> Option<u64> {
        self.micros.checked_div(self.writes)
    }
}

/// A batch that landed. Times are in microseconds.
#[derive(Debug, Clone, Copy)]
pub(super) struct Landed {
    /// When it took off.
    off: u64,
    /// How long it took from then.
    took: u64,
    /// How long its writes had waited when it took off.
    waited: Settled,
}

impl Landed {
    /// A batch that took off at `off`, and landed `took` later, whose
    /// writes had `waited` when it took off.
    pub(super) const fn new(off: u64, took: u64, waited: Settled) -> Self {
        Self { off, took, waited }
    }
}

/// How long a shard's batches take to land, in microseconds, and how its
/// writes gather for them.
///
/// It is of one committee: another may be farther away.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct Pace {
    committee: BTreeSet<NodeId>,
    /// The least that any took.
    least: Option<u64>,
    /// What they take lately: each counts for an eighth, as in the
    /// smoothed round trip of TCP (RFC 6298).
    lately: u64,
    load: Load,
}

/// Whether a committee keeps up with the batches it is handed.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
enum Load {
    /// They land about as fast as any did.
    #[default]
    Light,
    /// They came to take more than half as long again, and take a third
    /// as long again still: the larger batches of a heavy load may land
    /// sooner than the ones that showed it, and do not end it.
    Heavy(Trial),
}

impl Pace {
    /// How writes gather now.
    pub(super) const fn gather(&self) -> Gather {
        match &self.load {
            Load::Light => Gather::Little,
            Load::Heavy(trial) => trial.now,
        }
    }

    /// Whether it is of `committee`.
    pub(super) fn is_of(&self, committee: &BTreeSet<NodeId>) -> bool {
        self.committee == *committee
    }

    /// Starts anew unless the batches went to `committee` before.
    pub(super) fn toward(&mut self, committee: &BTreeSet<NodeId>) {
        if !self.is_of(committee) {
            *self = Self {
                committee: committee.clone(),
                ..Self::default()
            };
        }
    }

    /// Notes a batch that landed.
    pub(super) fn note(&mut self, landed: Landed) {
        let took = landed.took;
        self.lately = self.least.map_or(took, |_| {
            self.lately.saturating_mul(7).saturating_add(took) >> 3
        });
        let least = self.least.map_or(took, |least| least.min(took));
        self.least = Some(least);
        match &mut self.load {
            Load::Light if self.lately.saturating_mul(2) > least.saturating_mul(3) => {
                self.load = Load::Heavy(Trial::from(landed.off.saturating_add(took)));
            }
            Load::Heavy(_) if self.lately.saturating_mul(3) <= least.saturating_mul(4) => {
                self.load = Load::Light;
            }
            Load::Light => {}
            Load::Heavy(trial) => trial.note(landed, self.lately),
        }
    }
}

/// How many times as long as batches take lately a turn of the way that
/// seems worse goes on.
const TURN: u64 = 16;

/// How many times as long the way that seems better is kept, once both
/// were tried.
const KEPT: u64 = 7;

/// What writes that take as long either way tilt to.
const EVEN: u64 = 1024;

/// What a pair of turns says at least and at most: a quarter less than
/// [`EVEN`], and a third more. One that a pause fell in would otherwise
/// decide for long.
const LEAST: u64 = 768;
const MOST: u64 = 1365;

/// What writes gathered much may tilt to and still be the better way: a
/// 32nd more than [`EVEN`].
const LONGER: u64 = 1056;

/// Turns of both ways to gather, to find the one that has writes settle
/// sooner.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Trial {
    /// The way that seems better, and the way whose turn it is.
    better: Gather,
    now: Gather,
    /// When the turn began.
    since: u64,
    /// The writes that went and settled in the last turn of each way.
    little: Settled,
    much: Settled,
    /// How long writes take gathered much, where they take [`EVEN`]
    /// gathered little: each pair of turns counts for a quarter.
    tilt: Option<u64>,
}

impl From<u64> for Trial {
    /// A trial from `since`.
    fn from(since: u64) -> Self {
        Self {
            better: Gather::default(),
            now: Gather::default(),
            since,
            little: Settled::default(),
            much: Settled::default(),
            tilt: None,
        }
    }
}

impl Trial {
    /// Notes a batch that landed, as they take `lately` to, and ends the
    /// turn if it was long enough.
    fn note(&mut self, landed: Landed, lately: u64) {
        // One that took off before the turn gathered the other way.
        if landed.off >= self.since {
            let settled = landed.waited.later(landed.took);
            let writes = match self.now {
                Gather::Little => &mut self.little,
                Gather::Much => &mut self.much,
            };
            *writes = writes.and(settled);
        }
        let now = landed.off.saturating_add(landed.took);
        let kept = self.now == self.better;
        // Neither is kept before both were tried.
        let turns = match self.tilt {
            Some(_) if kept => TURN.saturating_mul(KEPT),
            Some(_) | None => TURN,
        };
        if now.saturating_sub(self.since) < lately.saturating_mul(turns) {
            return;
        }
        self.since = now;
        if kept {
            self.now = self.better.other();
        } else {
            self.compare();
            self.now = self.better;
        }
    }

    /// Compares the last turns of both ways, and starts the next.
    ///
    /// Gathered much, writes take fewer signatures: it is the better way
    /// unless they take [`LONGER`].
    fn compare(&mut self) {
        let little = std::mem::take(&mut self.little).mean();
        let much = std::mem::take(&mut self.much).mean();
        let (Some(little), Some(much)) = (little, much) else {
            return;
        };
        let ratio = much
            .saturating_mul(EVEN)
            .checked_div(little)
            .map_or(EVEN, |ratio| ratio.clamp(LEAST, MOST));
        let tilt = self.tilt.map_or(ratio, |tilt| {
            tilt.saturating_mul(3).saturating_add(ratio) >> 2
        });
        self.tilt = Some(tilt);
        self.better = if tilt > LONGER {
            Gather::Little
        } else {
            Gather::Much
        };
    }
}

#[cfg(test)]
mod tests {
    use super::{Gather, KEPT, LEAST, LONGER, Landed, Load, MOST, Pace, Settled, TURN, Trial};

    /// A batch of one write that took off at `off`, landed `took` later,
    /// and had waited for nothing.
    fn landed(off: u64, took: u64) -> Landed {
        Landed::new(off, took, Settled::once(0))
    }

    #[test]
    fn writes_gather_much_from_half_as_long_again_until_a_third() {
        for (lately, before, after) in [
            (1800, Gather::Little, Gather::Little),
            (1808, Gather::Little, Gather::Much),
            (1608, Gather::Much, Gather::Much),
            (1600, Gather::Much, Gather::Little),
        ] {
            let mut pace = Pace {
                least: Some(1200),
                lately,
                load: match before {
                    Gather::Little => Load::Light,
                    Gather::Much => Load::Heavy(Trial::from(0)),
                },
                ..Pace::default()
            };
            pace.note(landed(0, lately));
            assert_eq!((pace.lately, pace.least), (lately, Some(1200)));
            assert_eq!(pace.gather(), after, "{lately} after {before:?}");
        }
    }

    #[test]
    fn a_batch_counts_an_eighth_in_what_they_take_lately() {
        let mut pace = Pace::default();
        assert_eq!(pace.gather(), Gather::Little, "none landed");
        pace.note(landed(0, 800));
        pace.note(landed(0, 1600));
        assert_eq!((pace.least, pace.lately), (Some(800), 900));
        pace.note(landed(0, 100));
        assert_eq!((pace.least, pace.lately), (Some(100), 800));
    }

    #[test]
    fn a_load_is_tried_from_when_it_shows() {
        let mut pace = Pace::default();
        pace.note(landed(0, 100));
        pace.note(landed(50, 10_000));
        assert_eq!(pace.load, Load::Heavy(Trial::from(10_050)));
        // What lands from then on counts.
        pace.note(landed(10_050, 10_000));
        let mut trial = Trial::from(10_050);
        trial.much = Settled::once(10_000);
        assert_eq!(pace.load, Load::Heavy(trial));
    }

    #[test]
    fn how_long_writes_take_counts_what_they_waited() {
        let writes = Settled::once(10).and(Settled::once(30));
        assert_eq!(writes.mean(), Some(20));
        assert_eq!(writes.later(100).mean(), Some(120), "each");
        assert_eq!(Settled::default().mean(), None, "none");
    }

    /// Has a turn of `trial`, that began at `since`, go on as long as it
    /// may, with batches that took `took`.
    fn turn(trial: &mut Trial, took: u64) {
        const LATELY: u64 = 10_000;
        let since = trial.since;
        let kept = if trial.tilt.is_some() && trial.now == trial.better {
            KEPT
        } else {
            1
        };
        let end = since.saturating_add(LATELY.saturating_mul(TURN).saturating_mul(kept));
        let off = end.saturating_sub(took);
        let now = trial.now;
        trial.note(landed(off.saturating_sub(1), took), LATELY);
        assert_eq!((trial.now, trial.since), (now, since), "goes on");
        trial.note(landed(off, took), LATELY);
        assert_eq!(trial.since, end, "ended");
    }

    /// Has both ways take turns, their writes taking `much` and `little`:
    /// how they tilt then, and which seems better.
    fn turns(trial: &mut Trial, much: u64, little: u64) -> (Option<u64>, Gather) {
        for _ in 0..2 {
            let took = match trial.now {
                Gather::Much => much,
                Gather::Little => little,
            };
            turn(trial, took);
        }
        assert_eq!(trial.now, trial.better, "the better one's turn");
        let none = Settled::default();
        assert_eq!((trial.much, trial.little), (none, none), "counts anew");
        (trial.tilt, trial.better)
    }

    #[test]
    fn the_way_that_has_writes_settle_sooner_is_kept() {
        let mut trial = Trial::from(5);
        // A 32nd longer, much is still the better.
        assert_eq!(
            turns(&mut trial, 1056, 1024),
            (Some(1056), Gather::Much),
            "a 32nd"
        );
        // A pair of turns counts for a quarter, and no more than a third.
        let tilt = (LONGER * 3 + MOST) >> 2;
        assert_eq!(
            turns(&mut trial, 9000, 1000),
            (Some(tilt), Gather::Little),
            "far longer"
        );
        let tilt = (tilt * 3 + LEAST) >> 2;
        assert_eq!(
            turns(&mut trial, 1000, 9000),
            (Some(tilt), Gather::Much),
            "far shorter"
        );
        let mut other = Trial::from(5);
        assert_eq!(
            turns(&mut other, 1057, 1024),
            (Some(1057), Gather::Little),
            "more than a 32nd"
        );
    }

    #[test]
    fn a_batch_that_took_off_before_the_turn_does_not_count() {
        let mut trial = Trial::from(500);
        trial.note(landed(499, 100), 1000);
        assert_eq!(trial.much, Settled::default(), "before");
        trial.note(landed(500, 100), 1000);
        assert_eq!(trial.much, Settled::once(100), "with it");
    }

    #[test]
    fn turns_in_which_nothing_settled_say_nothing() {
        let mut trial = Trial::from(0);
        turn(&mut trial, 1000);
        assert_eq!(trial.now, Gather::Little, "tried");
        // One of the turn before lands past the end of this one.
        trial.note(landed(trial.since - 1, 1_000_000), 1);
        assert_eq!((trial.tilt, trial.now), (None, Gather::Much), "no word");
    }
}
