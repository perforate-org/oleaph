//! A version on its way by a plan.

use std::time::Duration;

use oleaph_codec::{DecodeError, Reader};
use oleaph_cohort::{Plan, Share, Step};
use oleaph_storage::Deadline;

/// Whether a version goes on to its next step by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a version is held or it is not, and whoever shows one says which"
)]
pub enum Pace {
    /// It does, once its step's time is over.
    Going,
    /// Someone holds it where it is, until they let it go on.
    Held,
}

/// The tag of [`Pace::Going`].
const GOING: u8 = 0;
/// The tag of [`Pace::Held`].
const HELD: u8 = 1;

/// Where a version goes after a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "there is another step or there is none, and whoever records it does either"
)]
pub enum Next {
    /// To this share of the people.
    Some(Share),
    /// To everybody: it is on its way no more.
    Everybody,
}

/// The version is not at the step that was named any more.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the version is not at that step any more")]
#[non_exhaustive]
pub struct Stale;

/// A version on its way: the plan it goes by, the step it is at, and since
/// when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Underway {
    plan: Plan,
    /// How many of the plan's steps come before the one it is at, which is
    /// one of them.
    nth: u8,
    at: Step,
    since: Deadline,
    pace: Pace,
}

impl Underway {
    /// One that takes the first step of `plan` at `now`. `None` for a plan
    /// without steps, which there is none of.
    #[must_use]
    pub fn new(plan: Plan, now: Deadline) -> Option<Self> {
        Some(Self {
            at: plan.step(0)?,
            plan,
            nth: 0,
            since: now,
            pace: Pace::Going,
        })
    }

    /// Whether it goes by `plan`.
    #[must_use]
    pub fn goes_by(&self, plan: &Plan) -> bool {
        self.plan == *plan
    }

    /// When it goes on, as someone at `now` is told, and by which plan, as in
    /// `the next step in 5s, by 5% 10m`.
    #[must_use]
    pub fn told(&self, now: Deadline) -> String {
        let next = self.left(now).map_or_else(
            || "held".to_owned(),
            |left| format!("the next step in {}s", left.as_secs()),
        );
        format!("{next}, by {}", self.plan)
    }

    /// The steps it takes, one after the other.
    #[must_use]
    pub fn steps(&self) -> &[Step] {
        self.plan.steps()
    }

    /// The number of the step it is at, from 0.
    #[must_use]
    pub const fn nth(&self) -> u8 {
        self.nth
    }

    /// The step it is at.
    #[must_use]
    pub const fn step(&self) -> Step {
        self.at
    }

    /// Whether it goes on by itself.
    #[must_use]
    pub const fn pace(&self) -> Pace {
        self.pace
    }

    /// The same, held or going on as `pace` says. One that goes on after it
    /// was held keeps the time its step had already.
    #[must_use]
    pub fn paced(self, pace: Pace) -> Self {
        Self { pace, ..self }
    }

    /// When its step's time is over: `None` for one that is held.
    #[must_use]
    pub fn over(&self) -> Option<Deadline> {
        match self.pace {
            Pace::Going => Some(self.since.after(self.at.lasts())),
            Pace::Held => None,
        }
    }

    /// How long its step has left at `now`: nothing, once its time is over.
    /// `None` for one that is held.
    fn left(&self, now: Deadline) -> Option<Duration> {
        self.over().map(|over| over.since(now))
    }

    /// Takes the step after the one of the number `named` at `now`, held or
    /// not, and says to whom the version goes. Whoever asks for that names the
    /// step they saw, so that two who ask at once move it by one.
    ///
    /// # Errors
    ///
    /// When it is at another step, and stays there.
    pub fn go_on(&mut self, named: u8, now: Deadline) -> Result<Next, Stale> {
        if named != self.nth {
            return Err(Stale);
        }
        let nth = self.nth.saturating_add(1);
        let Some(step) = self.plan.step(nth) else {
            return Ok(Next::Everybody);
        };
        (self.nth, self.at, self.since) = (nth, step, now);
        Ok(Next::Some(step.share()))
    }

    /// Appends `plan | nth u8 | since u64 | pace u8`.
    pub fn encode(&self, out: &mut Vec<u8>) {
        self.plan.encode(out);
        out.push(self.nth);
        out.extend_from_slice(&self.since.nanos().to_le_bytes());
        out.push(match self.pace {
            Pace::Going => GOING,
            Pace::Held => HELD,
        });
    }

    /// Reads what [`Underway::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode, or its plan has no such step.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let (plan, nth) = (Plan::decode(reader)?, reader.read()?);
        Ok(Self {
            at: plan.step(nth).ok_or(DecodeError::Invalid)?,
            plan,
            nth,
            since: Deadline::from_nanos(reader.read()?),
            pace: match reader.read::<u8>()? {
                GOING => Pace::Going,
                HELD => Pace::Held,
                other => return Err(DecodeError::Tag(other)),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: Deadline = Deadline::from_millis(5_000);

    fn underway() -> Underway {
        let plan = "5% 1m, 50% 2m".parse().unwrap();
        Underway::new(plan, START).unwrap()
    }

    fn after(seconds: u64) -> Deadline {
        START.after(Duration::from_secs(seconds))
    }

    #[test]
    fn it_goes_step_by_step_to_everybody() {
        let mut version = underway();
        assert_eq!(
            (version.nth(), version.step().to_string()),
            (0, "5% 1m".into())
        );
        assert_eq!(version.left(after(20)), Some(Duration::from_secs(40)));
        assert_eq!(version.left(after(60)), Some(Duration::ZERO));
        assert_eq!(
            version.go_on(1, after(70)),
            Err(Stale),
            "it is not there yet"
        );
        assert_eq!(version, underway());

        let half = Next::Some("50%".parse().unwrap());
        assert_eq!(version.go_on(0, after(70)), Ok(half));
        assert_eq!(
            (version.nth(), version.step().to_string()),
            (1, "50% 2m".into())
        );
        assert_eq!(version.left(after(80)), Some(Duration::from_secs(110)));
        assert_eq!(version.go_on(0, after(80)), Err(Stale), "asked for twice");
        assert_eq!(version.go_on(1, after(80)), Ok(Next::Everybody));
    }

    #[test]
    fn one_that_is_held_has_no_time_but_moves_when_told() {
        let mut version = underway().paced(Pace::Held);
        assert_eq!(version.pace(), Pace::Held);
        assert_eq!(version.left(after(600)), None);
        assert!(version.go_on(0, after(600)).is_ok());
        assert_eq!(version.pace(), Pace::Held, "it is held there too");
        let going = version.paced(Pace::Going);
        assert_eq!(going.left(after(660)), Some(Duration::from_secs(60)));
    }

    #[test]
    fn it_reads_as_it_is_written() {
        let mut later = underway();
        assert!(later.go_on(0, after(70)).is_ok());
        for version in [underway(), later.paced(Pace::Held)] {
            let mut out = Vec::new();
            version.encode(&mut out);
            let mut reader = Reader::new(&out);
            assert_eq!(Underway::decode(&mut reader), Ok(version.clone()));
            assert!(reader.finish().is_ok());

            let (last, rest) = out.split_last_mut().unwrap();
            *last = 2;
            // Its number stands before the time and the pace.
            let nth = rest.len() - 9;
            assert_eq!(
                Underway::decode(&mut Reader::new(&out)),
                Err(DecodeError::Tag(2))
            );
            out[nth] = 2;
            assert_eq!(
                Underway::decode(&mut Reader::new(&out)),
                Err(DecodeError::Invalid)
            );
        }
    }
}
