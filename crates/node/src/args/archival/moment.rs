//! Moments, as an operator writes and reads them.

use std::fmt;
use std::str::FromStr;

use oleaph_bft::Time;
use oleaph_raft::Deadline;

/// A moment, as RFC 3339 writes it: `2026-12-23T15:00:00+09:00`, whose
/// seconds may be left out, and may have up to nine decimals. The offset
/// must be there: a node does not know the zone of whoever asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Moment(Deadline);

/// A text that is no [`Moment`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a moment reads like 2026-12-23T15:00:00+09:00")]
#[non_exhaustive]
pub struct BadMoment;

impl Moment {
    /// The moment `at`.
    #[must_use]
    pub const fn at(at: Deadline) -> Self {
        Self(at)
    }

    /// It on the clock of a CFT shard.
    #[must_use]
    pub const fn deadline(self) -> Deadline {
        self.0
    }

    /// That of `time` on a BFT shard's clock.
    pub(crate) const fn from(time: Time) -> Self {
        Self(time.moment())
    }

    /// The last before `time` on a BFT shard's clock, or the clock's start.
    pub(crate) const fn before(time: Time) -> Self {
        Self(time.moment().before())
    }

    /// It on a BFT shard's clock.
    pub(crate) const fn time(self) -> Time {
        Time::at(self.0)
    }
}

/// The nanoseconds in a second, a minute and a day.
const SECOND: u64 = 1_000_000_000;
const MINUTE: u64 = 60 * SECOND;
const DAY: u64 = 24 * 60 * MINUTE;

impl FromStr for Moment {
    type Err = BadMoment;

    fn from_str(text: &str) -> Result<Self, BadMoment> {
        moment(text).ok_or(BadMoment)
    }
}

/// The moment `text` writes.
fn moment(text: &str) -> Option<Moment> {
    let (date, time) = text.split_once('T')?;
    let mut date = date.split('-');
    let (year, month, day) = (
        number(date.next()?, 4)?,
        number(date.next()?, 2)?,
        number(date.next()?, 2)?,
    );
    if date.next().is_some() {
        return None;
    }
    let (time, ahead) = time
        .strip_suffix('Z')
        .map_or_else(|| offset(time), |time| Some((time, 0)))?;
    let mut time = time.splitn(3, ':');
    let minutes = clock(time.next()?, time.next()?)?;
    let nanos = time.next().map_or(Some(0), seconds)?;
    let minutes = days(year, month, day)?
        .checked_mul(24 * 60)?
        .checked_add(minutes.checked_sub(ahead)?)?;
    let since = u64::try_from(minutes)
        .ok()?
        .checked_mul(MINUTE)?
        .checked_add(nanos)?;
    Some(Moment(Deadline::from_nanos(since)))
}

/// The time `text` writes before its offset, and how many minutes ahead of
/// UTC that is.
fn offset(text: &str) -> Option<(&str, i64)> {
    let (time, offset) = text.split_at_checked(text.rfind(['+', '-'])?)?;
    let (hours, minutes) = offset.get(1..)?.split_once(':')?;
    let minutes = clock(hours, minutes)?;
    let ahead = if offset.starts_with('-') {
        minutes.checked_neg()?
    } else {
        minutes
    };
    Some((time, ahead))
}

/// The number `text` writes in `width` digits.
fn number(text: &str, width: usize) -> Option<i64> {
    let digits = text.len() == width && text.bytes().all(|byte| byte.is_ascii_digit());
    digits.then(|| text.parse().ok()).flatten()
}

/// How many minutes into the day `hours` and `minutes` are.
fn clock(hours: &str, minutes: &str) -> Option<i64> {
    let hours = number(hours, 2).filter(|hours| *hours < 24)?;
    let minutes = number(minutes, 2).filter(|minutes| *minutes < 60)?;
    hours.checked_mul(60)?.checked_add(minutes)
}

/// How many nanoseconds `text`, seconds and perhaps decimals of them, is.
fn seconds(text: &str) -> Option<u64> {
    let (whole, decimals) = text.split_once('.').unwrap_or((text, "0"));
    let whole = number(whole, 2).filter(|seconds| *seconds < 60)?;
    let decimals = (1..=9)
        .contains(&decimals.len())
        .then(|| number(&format!("{decimals:0<9}"), 9))??;
    let whole = u64::try_from(whole).ok()?.checked_mul(SECOND)?;
    whole.checked_add(u64::try_from(decimals).ok()?)
}

/// How many days the day `day` of `month` in `year` is after the Unix
/// epoch's, when there is such a day.
fn days(year: i64, month: i64, day: i64) -> Option<i64> {
    // A guess, then the date it is, counted back.
    let guess = year
        .checked_sub(1970)?
        .checked_mul(365)?
        .checked_add(month.checked_sub(1)?.checked_mul(28)?)?;
    (guess.max(0)..)
        .take(1000)
        .find(|at| date(*at) == Some((year, month, day)))
}

/// The date `days` after the Unix epoch's, by the civil calendar: years are
/// counted from March, so that a leap day ends one, in eras of 400.
fn date(days: i64) -> Option<(i64, i64, i64)> {
    let days = days.checked_add(719_468)?;
    let era = days.checked_div_euclid(146_097)?;
    let day_of_era = days.checked_rem_euclid(146_097)?;
    let leaps = day_of_era
        .checked_div(1_460)?
        .checked_sub(day_of_era.checked_div(36_524)?)?
        .checked_add(day_of_era.checked_div(146_096)?)?;
    let year_of_era = day_of_era.checked_sub(leaps)?.checked_div(365)?;
    let before = year_of_era
        .checked_mul(365)?
        .checked_add(year_of_era.checked_div(4)?)?
        .checked_sub(year_of_era.checked_div(100)?)?;
    let day_of_year = day_of_era.checked_sub(before)?;
    let from_march = day_of_year
        .checked_mul(5)?
        .checked_add(2)?
        .checked_div(153)?;
    let months = from_march
        .checked_mul(153)?
        .checked_add(2)?
        .checked_div(5)?;
    let day = day_of_year.checked_sub(months)?.checked_add(1)?;
    let (month, later) = if from_march < 10 {
        (from_march.checked_add(3)?, 0)
    } else {
        (from_march.checked_sub(9)?, 1)
    };
    let year = era
        .checked_mul(400)?
        .checked_add(year_of_era)?
        .checked_add(later)?;
    Some((year, month, day))
}

/// To the nanosecond, or to as many digits of a second as the precision says.
impl fmt::Display for Moment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let at = self.0.nanos();
        let (days, within) = (at.div_euclid(DAY), at.rem_euclid(DAY));
        let (year, month, day) = i64::try_from(days).ok().and_then(date).unwrap_or_default();
        let (minute, within) = (within.div_euclid(MINUTE), within.rem_euclid(MINUTE));
        let (hours, minutes) = (minute.div_euclid(60), minute.rem_euclid(60));
        let (seconds, nanos) = (within.div_euclid(SECOND), within.rem_euclid(SECOND));
        let (nanos, digits) = (format!("{nanos:09}"), f.precision().unwrap_or(9));
        write!(
            f,
            "{year:04}-{month:02}-{day:02}T{hours:02}:{minutes:02}:{seconds:02}.{nanos:.digits$}Z"
        )
    }
}

#[cfg(test)]
mod tests {
    use oleaph_bft::Time;
    use oleaph_raft::Deadline;

    use super::Moment;

    fn read(text: &str) -> Option<u64> {
        text.parse().ok().map(|Moment(at)| at.nanos())
    }

    #[test]
    fn a_moment_is_written_as_finely_as_is_asked() {
        let at = Moment::at(Deadline::from_millis(1_798_444_993_120));
        assert_eq!(at.to_string(), "2026-12-28T08:03:13.120000000Z");
        assert_eq!(format!("{at:.3}"), "2026-12-28T08:03:13.120Z");
    }

    #[test]
    fn a_moment_reads_as_rfc_3339_writes_it() {
        assert_eq!(read("1970-01-01T00:00Z"), Some(0));
        assert_eq!(
            read("2026-12-23T15:00:00+09:00"),
            Some(1_798_005_600_000_000_000)
        );
        assert_eq!(
            read("2026-12-23T06:00:00Z"),
            Some(1_798_005_600_000_000_000)
        );
        assert_eq!(
            read("2026-12-22T23:30-06:30"),
            Some(1_798_005_600_000_000_000)
        );
        assert_eq!(
            read("2026-12-23T06:00:59.25Z"),
            Some(1_798_005_659_250_000_000)
        );
        assert_eq!(
            read("2026-12-23T06:00:59.250000001Z"),
            Some(1_798_005_659_250_000_001)
        );
        assert_eq!(read("2024-02-29T00:00Z"), Some(1_709_164_800_000_000_000));
        assert_eq!(read("2554-07-21T23:34:33.709551615Z"), Some(u64::MAX));
        for bad in [
            "",
            "yesterday",
            "2026-12-23",
            "2026-12-23T15:00:00",
            "2026-02-29T00:00Z",
            "2026-13-01T00:00Z",
            "2026-12-00T00:00Z",
            "2026-12-23T24:00Z",
            "2026-12-23T00:60Z",
            "2026-12-23T00:00:60Z",
            "2026-12-23T00:00:00.Z",
            "2026-12-23T00:00:00.1234567890Z",
            "2554-07-21T23:34:33.709551616Z",
            "2026-12-23-01T00:00Z",
            "2026-1-23T00:00Z",
            "2026-+1-23T00:00Z",
            "26-12-23T00:00Z",
            "2026-12-23T00:00+0900",
            "1969-12-31T23:59Z",
            "1970-01-01T00:00+01:00",
        ] {
            assert_eq!(read(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_moment_shows_as_it_reads() {
        // A prime number of nanoseconds apart, over 400 years.
        for at in (0..12_622_780_800_000_000_000).step_by(9_999_999_999_999_937) {
            let moment = Moment(Deadline::from_nanos(at));
            assert_eq!(read(&moment.to_string()), Some(at), "{moment}");
        }
        let shown = Moment(Deadline::from_millis(1_798_005_659_250)).to_string();
        assert_eq!(shown, "2026-12-23T06:00:59.250000000Z");
    }

    #[test]
    fn a_moment_is_one_on_either_clock() {
        let time = Time::new(1_001);
        let moment = Moment::from(time);
        assert_eq!(moment, Moment::at(Deadline::from_nanos(1_001)));
        assert_eq!(moment.time(), time);
        assert_eq!(Moment::before(time).time(), Time::new(1_000));
        assert_eq!(Moment::before(Time::ZERO).time(), Time::ZERO);
    }
}
