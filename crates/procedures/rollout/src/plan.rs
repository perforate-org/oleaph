//! Who gets a new version at each step, and for how long.

use std::fmt;
use std::num::NonZeroU32;
use std::str::FromStr;
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader};
use oleaph_cohort::Share;

/// The most steps of a plan.
const MOST: usize = 16;

/// The units that a step's time is written in, by the seconds each has, the
/// longest first.
const UNITS: [(char, u32); 4] = [('d', 24 * 60 * 60), ('h', 60 * 60), ('m', 60), ('s', 1)];

/// What stands for the share of a step that gives the version to nobody, but
/// tries it in the shadow.
pub const SHADOW: &str = "shadow";

/// The longest a step may last, in seconds: 30 days.
const LONGEST: u32 = 30 * 24 * 60 * 60;

/// A share of the people, and how long they alone get the version.
///
/// The share may be nobody: then the version is in the shadow, where it runs
/// on requests that the one before it has answered, and all that comes of it
/// is dropped.
///
/// Its text form is `5% 10m`, or `shadow 5m`: the time is in days, hours, minutes or
/// seconds, `d`, `h`, `m` or `s`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    share: Share,
    /// How long, in seconds, [`LONGEST`] at most.
    lasts: NonZeroU32,
}

impl Step {
    /// The step for `share` of the people that lasts `seconds`, if some do
    /// not get the version, and it does not last too long.
    fn new(share: Share, seconds: u32) -> Option<Self> {
        let lasts = NonZeroU32::new(seconds).filter(|lasts| lasts.get() <= LONGEST)?;
        (share < Share::EVERYBODY).then_some(Self { share, lasts })
    }

    /// How many of the people get the version.
    #[must_use]
    pub const fn share(&self) -> Share {
        self.share
    }

    /// For how long, unless someone moves it on or holds it.
    #[must_use]
    pub fn lasts(&self) -> Duration {
        Duration::from_secs(self.lasts.get().into())
    }
}

impl fmt::Display for Step {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let seconds = self.lasts.get();
        let whole = |(unit, length): (char, u32)| {
            seconds
                .is_multiple_of(length)
                .then(|| (seconds.div_euclid(length), unit))
        };
        // Seconds always are.
        let (count, unit) = UNITS.into_iter().find_map(whole).unwrap_or((seconds, 's'));
        if self.share == Share::NOBODY {
            return write!(f, "{SHADOW} {count}{unit}");
        }
        write!(f, "{} {count}{unit}", self.share)
    }
}

impl FromStr for Step {
    type Err = BadPlan;

    fn from_str(text: &str) -> Result<Self, BadPlan> {
        let (share, lasts) = text.trim().split_once(' ').ok_or(BadPlan::Step)?;
        let share = if share == SHADOW {
            Share::NOBODY
        } else {
            let some = share.parse().ok().filter(|share| *share != Share::NOBODY);
            some.ok_or(BadPlan::Step)?
        };
        let lasts = lasts.trim_start();
        let seconds = UNITS
            .into_iter()
            .find_map(|(unit, length)| Some((lasts.strip_suffix(unit)?, length)))
            .filter(|(count, _)| count.bytes().all(|byte| byte.is_ascii_digit()))
            .and_then(|(count, length)| count.parse::<u32>().ok()?.checked_mul(length))
            .ok_or(BadPlan::Step)?;
        Self::new(share, seconds).ok_or(BadPlan::Step)
    }
}

/// The text is no plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum BadPlan {
    /// A part of it is no step.
    #[error(
        "not a step: a share of the people above 0% and below 100%, or `shadow`, and up to 30 days, as `5% 10m`"
    )]
    Step,
    /// It has no step, or more than 16.
    #[error("a plan has 1 to 16 steps")]
    Count,
    /// A step is for no more people than the one before.
    #[error("each step is for more people than the one before")]
    Order,
}

/// The steps that a version takes on its way to everybody, who get it after
/// the last.
///
/// Its text form is the steps, with commas between them:
/// `shadow 5m, 5% 10m, 25% 10m, 50% 10m`, which is the default. The shadow
/// can be the first alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// One at least and [`MOST`] at most, each for more people than the one
    /// before.
    steps: Vec<Step>,
}

impl Plan {
    /// The plan of `steps`.
    ///
    /// # Errors
    ///
    /// When there are too many or none, or one is for no more people than the
    /// one before.
    fn new(steps: Vec<Step>) -> Result<Self, BadPlan> {
        if !(1..=MOST).contains(&steps.len()) {
            return Err(BadPlan::Count);
        }
        if !steps.is_sorted_by(|step, next| step.share < next.share) {
            return Err(BadPlan::Order);
        }
        Ok(Self { steps })
    }

    /// The step that `nth` come before, if there is one.
    #[must_use]
    pub fn step(&self, nth: u8) -> Option<Step> {
        self.steps.get(usize::from(nth)).copied()
    }

    /// Every step, in order.
    #[must_use]
    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    /// Appends `count u8 | (share | seconds u32)…`.
    pub fn encode(&self, out: &mut Vec<u8>) {
        // No more than `MOST`.
        out.push(self.steps.len().try_into().unwrap_or(u8::MAX));
        for step in &self.steps {
            step.share.encode(out);
            out.extend_from_slice(&step.lasts.get().to_le_bytes());
        }
    }

    /// Reads what [`Plan::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode, or is no plan.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let count: u8 = reader.read()?;
        let step = |_| {
            let (share, seconds) = (Share::decode(reader)?, reader.read()?);
            Step::new(share, seconds).ok_or(DecodeError::Invalid)
        };
        let steps = (0..count).map(step).collect::<Result<_, _>>()?;
        Self::new(steps).map_err(|_| DecodeError::Invalid)
    }
}

impl Default for Plan {
    fn default() -> Self {
        let minutes = |share: &str| share.parse().ok();
        let steps = ["shadow 5m", "5% 10m", "25% 10m", "50% 10m"].into_iter();
        Self {
            steps: steps.filter_map(minutes).collect(),
        }
    }
}

impl fmt::Display for Plan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.steps.iter().enumerate().try_for_each(|(nth, step)| {
            let between = if nth == 0 { "" } else { ", " };
            write!(f, "{between}{step}")
        })
    }
}

impl FromStr for Plan {
    type Err = BadPlan;

    fn from_str(text: &str) -> Result<Self, BadPlan> {
        Self::new(text.split(',').map(str::parse).collect::<Result<_, _>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(text: &str) -> Result<Plan, BadPlan> {
        text.parse()
    }

    #[test]
    fn the_default_is_as_documented() {
        assert_eq!(
            plan("shadow 5m, 5% 10m, 25% 10m, 50% 10m"),
            Ok(Plan::default())
        );
        let steps: Vec<_> = Plan::default().steps().iter().map(Step::lasts).collect();
        assert_eq!(steps, [300, 600, 600, 600].map(Duration::from_secs));
    }

    #[test]
    fn a_plan_reads_as_it_is_written() {
        for (text, written) in [
            ("5% 10m,  12.5%  90s ,50% 2d", "5% 10m, 12.5% 90s, 50% 2d"),
            ("1% 60m", "1% 1h"),
            ("1% 24h, 99.99% 1s", "1% 1d, 99.99% 1s"),
            ("1% 30d", "1% 30d"),
            ("shadow  300s, 5% 10m", "shadow 5m, 5% 10m"),
            ("shadow 1h", "shadow 1h"),
        ] {
            let read = plan(text).unwrap();
            assert_eq!(read.to_string(), written);
            assert_eq!(plan(written).as_ref(), Ok(&read));
            let mut out = Vec::new();
            read.encode(&mut out);
            let mut reader = Reader::new(&out);
            assert_eq!(Plan::decode(&mut reader), Ok(read));
            assert!(reader.finish().is_ok());
        }
    }

    #[test]
    fn what_is_no_plan_is_refused() {
        for text in [
            "",
            "5%",
            "10m",
            "5% 10",
            "5% m",
            "5% -1m",
            "5% +1m",
            "5% 1.5m",
            "5 10m",
            "5% 0m",
            "0% 10m",
            "shadow",
            "shadow 5% 10m",
            "100% 10m",
            "5% 31d",
            "5% 2592001s",
            "5% 4294967295d",
            "5% 10m,",
        ] {
            assert_eq!(plan(text), Err(BadPlan::Step), "{text}");
        }
        assert_eq!(plan("5% 1m, 5% 1m"), Err(BadPlan::Order));
        assert_eq!(plan("5% 1m, shadow 1m"), Err(BadPlan::Order));
        assert_eq!(plan("5% 1m, 25% 1m, 10% 1m"), Err(BadPlan::Order));
        let steps = |count: u8| {
            let steps: Vec<_> = (1..=count).map(|share| format!("{share}% 1m")).collect();
            plan(&steps.join(","))
        };
        assert_eq!(steps(16).unwrap().steps().len(), 16);
        assert_eq!(steps(17), Err(BadPlan::Count));
    }

    #[test]
    fn what_decodes_to_no_plan_is_refused() {
        let step = |share: u16, seconds: u32| {
            [share.to_le_bytes().as_slice(), &seconds.to_le_bytes()].concat()
        };
        let decoded = |count: u8, steps: &[Vec<u8>]| {
            Plan::decode(&mut Reader::new(&[vec![count], steps.concat()].concat()))
        };
        assert!(decoded(1, &[step(500, 60)]).is_ok());
        assert_eq!(
            decoded(1, &[step(0, 60)]),
            plan("shadow 1m").map_err(|_| DecodeError::Invalid)
        );
        for (count, steps) in [
            (0, vec![]),
            (2, vec![step(500, 60), step(0, 60)]),
            (1, vec![step(500, 0)]),
            (2, vec![step(500, 60), step(500, 60)]),
        ] {
            assert_eq!(decoded(count, &steps), Err(DecodeError::Invalid));
        }
    }
}
