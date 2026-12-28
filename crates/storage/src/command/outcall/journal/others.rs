//! How those fare who do not get the new version while some do.
//!
//! A version that writes what the one before it cannot read makes both fail,
//! and then whom each fails tells nothing: whoever fails had either as often
//! as anybody. So what the version before fails is also compared with what it
//! failed in the hour before the new one set out.

use std::collections::VecDeque;
use std::num::NonZeroU64;

use oleaph_codec::{DecodeError, Reader};
use oleaph_cohort::{Cohort, Failing};

use crate::across::Deadline;

/// The answers of how many nanoseconds are counted together: of five minutes.
const SLOT: NonZeroU64 = match NonZeroU64::new(300_000_000_000) {
    Some(slot) => slot,
    None => NonZeroU64::MIN,
};
/// How many slots there are at most: an hour's.
const SLOTS: u64 = 12;
/// How many of the newest slots say how it is now.
const NOW: usize = 2;
/// How many requests there must have been before to compare with.
const ENOUGH: u64 = 100;
/// How many requests must have failed since, and how many people.
const MANY: u64 = 10;
/// How many times as many of the requests fail as before, at least.
const WORSE: u64 = 3;

/// How those fare who do not get the new version of an app, while some do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[expect(
    clippy::exhaustive_enums,
    reason = "either something else is wrong or it is not, and whoever decides by it says which"
)]
pub enum Others {
    /// As before, as far as can be told.
    #[default]
    AsBefore,
    /// The version they get fails far more often than before the new one set
    /// out: that wrote something it cannot read, or what both need is down.
    Worse,
}

/// The tag of [`Others::AsBefore`].
const AS_BEFORE: u8 = 0;
/// The tag of [`Others::Worse`].
const WORSE_OFF: u8 = 1;

impl Others {
    /// Appends `0` for as before, `1` for worse.
    pub fn encode(self, out: &mut Vec<u8>) {
        out.push(match self {
            Self::AsBefore => AS_BEFORE,
            Self::Worse => WORSE_OFF,
        });
    }

    /// Reads what [`Others::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read()? {
            AS_BEFORE => Ok(Self::AsBefore),
            WORSE_OFF => Ok(Self::Worse),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// How an app answered a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Answered {
    Well,
    Badly,
}

/// How many requests an app was given, and how many of those it failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Rate {
    asked: u64,
    failed: u64,
}

impl Rate {
    fn of(slots: impl Iterator<Item = Self>) -> Self {
        slots.fold(Self::default(), |all, slot| Self {
            asked: all.asked.saturating_add(slot.asked),
            failed: all.failed.saturating_add(slot.failed),
        })
    }

    /// Whether so many more of its requests failed than of those `before`
    /// that it is no luck. One more is taken to have failed before, as none
    /// that did is no promise.
    fn is_worse(self, before: Self) -> bool {
        let part = |failed: u64, of: u64| u128::from(failed).saturating_mul(u128::from(of));
        let expected = before.failed.saturating_add(1).saturating_mul(WORSE);
        before.asked >= ENOUGH
            && self.failed >= MANY
            && part(self.failed, before.asked) >= part(expected, self.asked)
    }
}

/// What the version that an app runs for everybody, or for those who do not
/// get the new one, failed lately.
#[derive(Debug, Clone, Default)]
pub(super) struct Lately {
    /// The newest [`SLOTS`] with a request, the newest last, each with its
    /// number, since the last version set out.
    slots: VecDeque<(u64, Rate)>,
    /// The turn of the last version that set out, and how it was in the hour
    /// before that.
    before: Option<(u64, Rate)>,
}

impl Lately {
    /// Counts an answer at `at`, while `cohort` got a new version, if any did.
    pub(super) fn count(&mut self, at: Deadline, cohort: Option<Cohort>, answered: Answered) {
        let slot = at.nanos().div_euclid(SLOT.get());
        self.slots
            .retain(|(counted, _)| slot.saturating_sub(*counted) < SLOTS);
        if let Some(turn) = cohort.map(Cohort::turn)
            && self.before.is_none_or(|(of, _)| of != turn)
        {
            let slots = std::mem::take(&mut self.slots);
            self.before = Some((turn, Rate::of(slots.into_iter().map(|(_, rate)| rate))));
        }
        if self.slots.back().is_none_or(|(last, _)| *last < slot) {
            self.slots.push_back((slot, Rate::default()));
        }
        if let Some((_, rate)) = self.slots.back_mut() {
            rate.asked = rate.asked.saturating_add(1);
            rate.failed = rate
                .failed
                .saturating_add(u64::from(answered == Answered::Badly));
        }
    }

    /// How those fare who do not get the version that `failing` is of.
    pub(super) fn others(&self, failing: &Failing) -> Others {
        let Some((_, before)) = self.before.filter(|(turn, _)| *turn == failing.turn()) else {
            return Others::AsBefore;
        };
        let now = Rate::of(self.slots.iter().rev().take(NOW).map(|(_, rate)| *rate));
        let people = failing.counts().into_values();
        let people = people.fold(0_u32, |all, (_, old)| all.saturating_add(old));
        if u64::from(people) >= MANY && now.is_worse(before) {
            Others::Worse
        } else {
            Others::AsBefore
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_cohort::{Failed, Person};

    use super::*;

    fn cohort(turn: u64) -> Cohort {
        Cohort::new(turn, "50%".parse().unwrap())
    }

    /// Those whom the old version failed in the rollout of `turn`: `count`.
    fn failing(turn: u64, count: usize) -> Failing {
        let cohort = cohort(turn);
        let mut failing = Failing::new(turn);
        let people = (0_u32..).map(|name| Person::named(&name.to_le_bytes()));
        for person in people.filter(|one| !cohort.holds(*one)).take(count) {
            failing.count(cohort, Failed::Truly(person));
        }
        let counted = failing.counts().into_values().collect::<Vec<_>>();
        let all = (0, u32::try_from(count).unwrap());
        assert_eq!(counted, if count == 0 { vec![] } else { vec![all] });
        failing
    }

    fn minute(minutes: u64) -> Deadline {
        Deadline::ZERO.after(Duration::from_secs(minutes.saturating_mul(60)))
    }

    /// Counts `asked` requests at `at`, `failed` of which failed.
    fn counts(
        lately: &mut Lately,
        at: Deadline,
        cohort: Option<Cohort>,
        (asked, failed): (u64, u64),
    ) {
        for nth in 0..asked {
            let answered = if nth < failed {
                Answered::Badly
            } else {
                Answered::Well
            };
            lately.count(at, cohort, answered);
        }
    }

    /// How the others fare once `then` of so many failed, after `before` did.
    fn after(before: (u64, u64), then: (u64, u64), people: usize) -> Others {
        let mut lately = Lately::default();
        counts(&mut lately, minute(100), None, before);
        counts(&mut lately, minute(101), Some(cohort(1)), then);
        lately.others(&failing(1, people))
    }

    #[test]
    fn far_more_failures_than_before_are_told() {
        assert_eq!(after((1_000, 9), (1_000, 30), 10), Others::Worse);
        assert_eq!(after((1_000, 9), (1_000, 29), 10), Others::AsBefore);
        assert_eq!(after((1_000, 9), (2_000, 30), 10), Others::AsBefore);
        assert_eq!(after((1_000, 9), (1_000, 30), 9), Others::AsBefore, "few");
        assert_eq!(after((100, 0), (100, 10), 10), Others::Worse);
        assert_eq!(after((100, 0), (100, 9), 10), Others::AsBefore, "few");
        assert_eq!(after((99, 0), (100, 10), 10), Others::AsBefore, "unknown");
    }

    #[test]
    fn only_the_last_hour_before_and_the_last_minutes_count() {
        let first = cohort(1);
        let mut lately = Lately::default();
        // An outage long before, and one that is over.
        counts(&mut lately, minute(0), None, (1_000, 1_000));
        counts(&mut lately, minute(60), None, (1_000, 0));
        counts(&mut lately, minute(61), Some(first), (100, 100));
        assert_eq!(lately.others(&failing(1, 10)), Others::Worse);
        assert_eq!(lately.others(&failing(2, 10)), Others::AsBefore, "another");
        counts(&mut lately, minute(65), Some(first), (1, 0));
        assert_eq!(lately.others(&failing(1, 10)), Others::Worse);
        counts(&mut lately, minute(70), Some(first), (1, 0));
        assert_eq!(lately.others(&failing(1, 10)), Others::AsBefore);

        // The hour before the next had those failures.
        counts(&mut lately, minute(71), Some(cohort(2)), (100, 100));
        assert_eq!(lately.others(&failing(2, 10)), Others::AsBefore);
    }

    #[test]
    fn it_reads_as_it_is_written() {
        for others in [Others::AsBefore, Others::Worse] {
            let mut out = Vec::new();
            others.encode(&mut out);
            assert_eq!(Others::decode(&mut Reader::new(&out)), Ok(others));
        }
        let bad = Others::decode(&mut Reader::new(&[2]));
        assert_eq!(bad, Err(DecodeError::Tag(2)));
    }
}
