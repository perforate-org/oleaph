//! Reading back what was put, a little at a time, to find out what a place
//! lost or damaged.
//!
//! All that a copy has at a place is split in as many stretches as frames are
//! read of it in a [`PERIOD`], and a frame drawn at random from each: every
//! frame, when it has no more than [`MOST`]. Which stretches are due follows
//! from the time alone, so nobody needs to remember how far the reading got.
//! When a hundredth of a long copy is lost, a period finds out in 99 of 100
//! cases.

use std::fmt;
use std::io;
use std::ops::Range;

use oleaph_objects::{Moment, PlaceName};

use crate::name::{FileName, PageName};
use crate::place::Kind;
use crate::sealed::frames;

/// How long it takes to read back something of all stretches: 30 days, in
/// milliseconds.
const PERIOD: u64 = 2_592_000_000;

/// How many frames of a copy are read back in a [`PERIOD`] at most: 16 a day.
const MOST: u64 = 480;

/// A file of a copy that says something.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Sheet {
    /// Chunks.
    Bundle(FileName),
    /// What the bucket held.
    Page(PageName),
}

impl Sheet {
    /// What kind of file it is.
    pub(crate) const fn kind(&self) -> Kind {
        match self {
            Self::Bundle(_) => Kind::Bundle,
            Self::Page(_) => Kind::Page,
        }
    }

    /// The name of its file, but for a page's moment.
    pub(crate) const fn file(&self) -> FileName {
        match self {
            Self::Bundle(name) => *name,
            Self::Page(name) => name.file(),
        }
    }
}

impl fmt::Display for Sheet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bundle(name) => name.fmt(f),
            Self::Page(name) => name.fmt(f),
        }
    }
}

/// A file that a place lost or damaged, found out by reading it back.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Finding {
    /// The place.
    pub place: PlaceName,
    /// The file.
    pub file: String,
    /// What became of it.
    pub mended: Mended,
}

/// What became of a file that a place lost or damaged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Mended {
    /// It was put again, as another place has it.
    Again,
    /// No other place has it whole. What the bucket holds now is copied anew;
    /// what it held before may be lost there.
    Anew,
}

impl fmt::Display for Mended {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Again => "it was put again, as another place has it",
            Self::Anew => {
                "no other place has it whole; what the bucket holds now is copied anew, \
                 but moments before may be lost there"
            }
        })
    }
}

/// What is to be read back of a copy: what came due between two moments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Drawn {
    since: Moment,
    until: Moment,
}

impl Drawn {
    /// What came due after `since`, by `until`.
    pub(crate) const fn between(since: Moment, until: Moment) -> Self {
        Self { since, until }
    }

    /// The frames of `sheets` that are to be read back, by their numbers.
    pub(crate) fn of(
        self,
        sheets: &(impl Iterator<Item = Sheet> + Clone),
    ) -> io::Result<Vec<(Sheet, u64)>> {
        let counts = || sheets.clone().map(|sheet| (sheet, frames(&sheet.file())));
        let all = counts().map(|(_, count)| count).sum();
        let mut drawn = Vec::new();
        for stretch in self.stretches(all) {
            drawn.extend(nth(counts(), draw(&stretch)?));
        }
        Ok(drawn)
    }

    /// The stretches of `all` frames that are due.
    fn stretches(self, all: u64) -> impl Iterator<Item = Range<u64>> {
        let count = all.min(MOST);
        let passed = |moment: Moment| {
            let passed = moment.millis().saturating_mul(count);
            passed.checked_div(PERIOD).unwrap_or(0)
        };
        let until = passed(self.until);
        let since = passed(self.since).max(until.saturating_sub(count));
        (since..until).filter_map(move |turn| {
            let number = turn.checked_rem(count)?;
            let starts = |nth: u64| nth.saturating_mul(all).checked_div(count);
            Some(starts(number)?..starts(number.saturating_add(1))?)
        })
    }
}

/// The frame `number` of all that `counts` says files have, by its number in
/// its file.
fn nth(mut counts: impl Iterator<Item = (Sheet, u64)>, mut number: u64) -> Option<(Sheet, u64)> {
    let (sheet, _) = counts.find(|(_, count)| {
        let past = number.checked_sub(*count);
        number = past.unwrap_or(number);
        past.is_none()
    })?;
    Some((sheet, number))
}

/// One of `range`, at random: nobody can tell which will be read.
fn draw(range: &Range<u64>) -> io::Result<u64> {
    let mut any = [0; 8];
    getrandom::fill(&mut any).map_err(io::Error::other)?;
    let many = range.end.saturating_sub(range.start);
    let any = u64::from_le_bytes(any).checked_rem(many).unwrap_or(0);
    Ok(range.start.saturating_add(any))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use oleaph_objects::Moment;
    use proptest::prelude::*;

    use super::{Drawn, MOST, PERIOD, Sheet, draw};
    use crate::name::{FileName, PageName};

    /// A moment of 2027, `millis` after its start.
    fn at(millis: u64) -> Moment {
        Moment::from_millis(millis.saturating_add(1_798_761_600_000))
    }

    proptest! {
        #[test]
        fn a_period_reads_something_of_each_stretch(
            all in 1_u64..5000,
            mut rounds in prop::collection::vec(0..PERIOD, 0..50),
        ) {
            rounds.extend([0, PERIOD]);
            rounds.sort_unstable();
            let mut due: Vec<_> = rounds
                .windows(2)
                .flat_map(|pair| Drawn::between(at(pair[0]), at(pair[1])).stretches(all))
                .collect();
            due.sort_unstable_by_key(|stretch| stretch.start);
            prop_assert_eq!(due.len(), usize::try_from(all.min(MOST)).unwrap());
            let mut end = 0;
            for stretch in due {
                prop_assert_eq!(stretch.start, end);
                prop_assert!(stretch.end > stretch.start);
                end = stretch.end;
            }
            prop_assert_eq!(end, all);
        }
    }

    #[test]
    fn who_was_long_away_reads_no_more_than_a_period_has() {
        let due = |since, until| Drawn::between(at(since), at(until)).stretches(7).count();
        assert_eq!(due(0, 100 * PERIOD), 7);
        assert_eq!(due(PERIOD, 0), 0, "the clock went back");
        assert_eq!(Drawn::between(at(0), at(PERIOD)).stretches(0).count(), 0);
    }

    #[test]
    fn frames_are_drawn_from_all_files() {
        let long = Sheet::Bundle(FileName::of([1; 16], &vec![0; 3 << 20]));
        let short = Sheet::Page(PageName::new(at(0), FileName::of([2; 16], b"page")));
        let drawn = Drawn::between(at(0), at(PERIOD));
        let mut drawn = drawn.of(&[long, short].into_iter()).unwrap();
        drawn.sort_unstable();
        assert_eq!(drawn, [(long, 0), (long, 1), (long, 2), (short, 0)]);
    }

    #[test]
    fn any_of_a_stretch_is_drawn() {
        let drawn: BTreeSet<_> = (0..200).map(|_| draw(&(3..6)).unwrap()).collect();
        assert_eq!(drawn, [3, 4, 5].into());
    }
}
