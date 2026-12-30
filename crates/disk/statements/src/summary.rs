//! What is known of the times that something was asked.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader, put_count};

/// How many buckets there are for the times between a power of two and the
/// next: a time is known to a fifth of itself.
const PER_DOUBLING: usize = 4;
/// How many buckets there are: the last holds what took 2^30 µs, 18 minutes,
/// and more.
const BUCKETS: usize = 30 * PER_DOUBLING + 1;

/// The bucket of what took `micros`.
fn bucket(micros: u64) -> u8 {
    let Some(doublings) = micros.checked_ilog2() else {
        return 0;
    };
    // The two binary digits after the first.
    let quarter = micros
        .checked_shl(2)
        .map_or(0, |shifted| shifted.checked_shr(doublings).unwrap_or(0) & 3);
    let quarter = usize::try_from(quarter).unwrap_or(0);
    let bucket = usize::try_from(doublings)
        .unwrap_or(BUCKETS)
        .saturating_mul(PER_DOUBLING)
        .saturating_add(quarter);
    u8::try_from(bucket.min(BUCKETS.saturating_sub(1))).unwrap_or(u8::MAX)
}

/// The most that something in `bucket` took, in microseconds.
fn most(bucket: u8) -> u64 {
    let next = usize::from(bucket).saturating_add(1);
    let doublings = u32::try_from(next.div_euclid(PER_DOUBLING)).unwrap_or(0);
    let quarters = next.rem_euclid(PER_DOUBLING).saturating_add(PER_DOUBLING);
    let per = u64::try_from(PER_DOUBLING).unwrap_or(1);
    let end = u64::try_from(quarters)
        .unwrap_or(u64::MAX)
        .checked_shl(doublings)
        .unwrap_or(u64::MAX)
        .div_ceil(per);
    end.saturating_sub(1).max(1)
}

/// How a statement ended.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Ended {
    /// It was answered with so many rows.
    Answered(u64),
    /// It failed, for the reason given, which tells none of its values.
    Failed(Cow<'static, str>),
    /// It was none that could be answered, as one that is misspelt: it
    /// counts as failed, and only whoever asked learns why.
    Refused,
}

/// Some that ended together, as the commands of a pipeline do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Times {
    count: u64,
    /// How many of them were not answered.
    failed: u64,
    each: Duration,
    /// How many failed for each reason: seldom more than one.
    why: Vec<(Cow<'static, str>, u64)>,
    /// What [`Self::said`] tells.
    said: Option<String>,
}

impl Times {
    /// None yet, each of which took `each`.
    #[must_use]
    pub const fn none(each: Duration) -> Self {
        Self {
            count: 0,
            failed: 0,
            each,
            why: Vec::new(),
            said: None,
        }
    }

    /// The words, values and all, of the first of them that failed, or else of
    /// the first, if they are to be noted.
    pub(crate) fn said(&self) -> Option<&str> {
        self.said.as_deref()
    }

    /// One more, which ended as `ended` says and was `said` in these words,
    /// values and all, if they are to be noted. Its rows are not counted.
    pub fn add_said(&mut self, ended: Ended, said: Option<String>) {
        let has_failed = !matches!(ended, Ended::Answered(_));
        if self.count == 0 || (has_failed && self.failed == 0) {
            self.said = said;
        }
        self.add(ended);
    }

    /// One more, which ended as `ended` says. Its rows are not counted.
    pub fn add(&mut self, ended: Ended) {
        self.count = self.count.saturating_add(1);
        match ended {
            Ended::Answered(_) => return,
            Ended::Refused => {}
            Ended::Failed(why) => {
                if let Some((_, times)) = self.why.iter_mut().find(|(known, _)| *known == why) {
                    *times = times.saturating_add(1);
                } else {
                    self.why.push((why, 1));
                }
            }
        }
        self.failed = self.failed.saturating_add(1);
    }

    /// How long each took.
    pub(crate) const fn each(&self) -> Duration {
        self.each
    }

    /// How many failed for each reason.
    pub(crate) fn why(&self) -> &[(Cow<'static, str>, u64)] {
        &self.why
    }

    /// Whether any was answered.
    pub(crate) const fn has_answered(&self) -> bool {
        self.failed < self.count
    }
}

/// The same as a [`Summary`], counted up by many threads at once.
#[derive(Debug)]
pub(crate) struct Tally {
    count: AtomicU64,
    failed: AtomicU64,
    rows: AtomicU64,
    micros: AtomicU64,
    longest: AtomicU64,
    buckets: [AtomicU32; BUCKETS],
}

impl Default for Tally {
    fn default() -> Self {
        Self {
            count: AtomicU64::new(0),
            failed: AtomicU64::new(0),
            rows: AtomicU64::new(0),
            micros: AtomicU64::new(0),
            longest: AtomicU64::new(0),
            buckets: [const { AtomicU32::new(0) }; BUCKETS],
        }
    }
}

impl Tally {
    /// Counts so many `rows` more that some were answered with.
    pub(crate) fn add_rows(&self, rows: u64) {
        if rows > 0 {
            let _rows = self.rows.fetch_add(rows, Ordering::Relaxed);
        }
    }

    /// Counts all of `times`.
    pub(crate) fn add_all(&self, times: &Times) {
        const HOW: Ordering = Ordering::Relaxed;
        let micros = u64::try_from(times.each.as_micros()).unwrap_or(u64::MAX);
        let _count = self.count.fetch_add(times.count, HOW);
        let _micros = self
            .micros
            .fetch_add(micros.saturating_mul(times.count), HOW);
        // Most are not the longest: no core then takes it from the others.
        if micros > self.longest.load(HOW) {
            let _longest = self.longest.fetch_max(micros, HOW);
        }
        if times.failed > 0 {
            let _failed = self.failed.fetch_add(times.failed, HOW);
        }
        if let Some(counter) = self.buckets.get(usize::from(bucket(micros))) {
            let count = u32::try_from(times.count).unwrap_or(u32::MAX);
            let _held = counter.fetch_add(count, HOW);
        }
    }

    /// Takes out what was counted: it counts from nothing again. One that is
    /// counted meanwhile may be told in part now, and in part the next time.
    pub(crate) fn take(&self) -> Summary {
        const HOW: Ordering = Ordering::Relaxed;
        let buckets = (0..).zip(&self.buckets);
        let buckets = buckets
            .map(|(bucket, counter)| (bucket, u64::from(counter.swap(0, HOW))))
            .filter(|(_, count)| *count > 0);
        Summary {
            buckets: buckets.collect(),
            count: self.count.swap(0, HOW),
            failed: self.failed.swap(0, HOW),
            rows: self.rows.swap(0, HOW),
            micros: self.micros.swap(0, HOW),
            longest: self.longest.swap(0, HOW),
        }
    }
}

/// How often something was asked, and what came of it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Summary {
    count: u64,
    failed: u64,
    rows: u64,
    micros: u64,
    longest: u64,
    /// How many took how long: those that did, by their bucket.
    buckets: BTreeMap<u8, u64>,
}

impl Summary {
    /// How often it was asked.
    #[must_use]
    pub const fn count(&self) -> u64 {
        self.count
    }

    /// How often it was not answered.
    #[must_use]
    pub const fn failed(&self) -> u64 {
        self.failed
    }

    /// How many rows it was answered with, all in all.
    #[must_use]
    pub const fn rows(&self) -> u64 {
        self.rows
    }

    /// How long all of them took together.
    #[must_use]
    pub const fn total(&self) -> Duration {
        Duration::from_micros(self.micros)
    }

    /// How long one took on average.
    #[must_use]
    pub fn mean(&self) -> Duration {
        Duration::from_micros(self.micros.checked_div(self.count).unwrap_or(0))
    }

    /// How long the longest took.
    #[must_use]
    pub const fn longest(&self) -> Duration {
        Duration::from_micros(self.longest)
    }

    /// Within how long `percent` of a hundred of them ended, to a fifth.
    #[must_use]
    pub fn within(&self, percent: u8) -> Duration {
        let counted = self.buckets.values().copied();
        let counted = counted.fold(0, u64::saturating_add);
        let share = counted.saturating_mul(percent.into()).div_ceil(100).max(1);
        let mut below = 0_u64;
        let found = self.buckets.iter().find(|(_, count)| {
            below = below.saturating_add(**count);
            below >= share
        });
        let micros = found.map_or(0, |(bucket, _)| most(*bucket));
        Duration::from_micros(micros.min(self.longest))
    }

    /// Whether nothing was counted.
    pub(crate) const fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Counts what `other` counted too.
    pub fn add(&mut self, other: &Self) {
        self.count = self.count.saturating_add(other.count);
        self.failed = self.failed.saturating_add(other.failed);
        self.rows = self.rows.saturating_add(other.rows);
        self.micros = self.micros.saturating_add(other.micros);
        self.longest = self.longest.max(other.longest);
        for (bucket, count) in &other.buckets {
            let counted = self.buckets.entry(*bucket).or_default();
            *counted = counted.saturating_add(*count);
        }
    }

    /// Appends it: `count, failed, rows, micros, longest u64, buckets u32,
    /// (bucket u8, count u64)*`.
    ///
    /// # Errors
    ///
    /// When there are more buckets than are told.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        for number in [
            self.count,
            self.failed,
            self.rows,
            self.micros,
            self.longest,
        ] {
            out.extend_from_slice(&number.to_le_bytes());
        }
        put_count(out, self.buckets.len())?;
        for (bucket, count) in &self.buckets {
            out.push(*bucket);
            out.extend_from_slice(&count.to_le_bytes());
        }
        Ok(())
    }

    /// Reads what [`Self::encode`] appended.
    ///
    /// # Errors
    ///
    /// When it is not that.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut summary = Self {
            count: reader.read()?,
            failed: reader.read()?,
            rows: reader.read()?,
            micros: reader.read()?,
            longest: reader.read()?,
            buckets: BTreeMap::new(),
        };
        for _ in 0..reader.read::<u32>()? {
            let _count = summary.buckets.insert(reader.read()?, reader.read()?);
        }
        Ok(summary)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::borrow::Cow;
    use std::time::Duration;

    use oleaph_codec::Reader;
    use proptest::prelude::*;

    use super::{Ended, Summary, Tally, Times, bucket, most};

    /// Counts one that took `took` in `tally`.
    fn add(tally: &Tally, took: Duration, ended: Ended) {
        if let Ended::Answered(rows) = ended {
            tally.add_rows(rows);
        }
        let mut one = Times::none(took);
        one.add(ended);
        tally.add_all(&one);
    }

    #[test]
    fn the_words_of_the_first_that_failed_are_kept_or_else_of_the_first() {
        let mut times = Times::none(Duration::ZERO);
        let mut say = |ended: Ended, words: &str| {
            times.add_said(ended, Some(words.to_owned()));
            times.said().unwrap().to_owned()
        };
        let failed = || Ended::Failed(Cow::Borrowed("why"));
        assert_eq!(say(Ended::Answered(1), "first"), "first");
        assert_eq!(say(Ended::Answered(1), "second"), "first");
        assert_eq!(say(failed(), "third"), "third");
        assert_eq!(say(failed(), "fourth"), "third");
    }

    /// What is known of some that took `micros` and gave a row each.
    pub(crate) fn told(micros: &[u64]) -> Summary {
        let tally = Tally::default();
        for one in micros {
            add(&tally, Duration::from_micros(*one), Ended::Answered(1));
        }
        tally.take()
    }

    #[test]
    fn the_buckets_are_quarters_of_a_doubling() {
        let last = 120;
        for (micros, expected) in [
            (0, 0),
            (1, 0),
            (2, 4),
            (3, 6),
            (4, 8),
            (5, 9),
            (1_023, 39),
            (1_024, 40),
            (1_279, 40),
            (1_280, 41),
            (1 << 30, last),
            (u64::MAX, last),
        ] {
            assert_eq!(bucket(micros), expected, "{micros}");
        }
        assert_eq!(most(39), 1_023);
        assert_eq!(most(40), 1_279);
        assert_eq!(most(0), 1);
    }

    #[test]
    fn a_tally_tells_what_it_counted_once() {
        let tally = Tally::default();
        let micros = Duration::from_micros;
        add(&tally, micros(100), Ended::Answered(3));
        add(&tally, micros(300), Ended::Refused);
        add(&tally, micros(200), Ended::Answered(0));
        let summary = tally.take();
        assert_eq!(
            (summary.count(), summary.failed(), summary.rows()),
            (3, 1, 3)
        );
        assert_eq!(summary.total(), Duration::from_micros(600));
        assert_eq!(summary.mean(), Duration::from_micros(200));
        assert_eq!(summary.longest(), Duration::from_micros(300));
        assert!(!summary.is_empty());
        assert_eq!(tally.take(), Summary::default());
        assert!(tally.take().is_empty());
    }

    #[test]
    fn those_that_ended_together_count_as_so_many() {
        let took = Duration::from_micros(100);
        let (one_by_one, together) = (Tally::default(), Tally::default());
        let mut times = Times::none(took);
        let failed = |why| Ended::Failed(Cow::Borrowed(why));
        for ended in [
            Ended::Answered(0),
            Ended::Refused,
            failed("a"),
            failed("b"),
            failed("a"),
        ] {
            add(&one_by_one, took, ended.clone());
            times.add(ended);
        }
        assert!(times.has_answered());
        let mut none = Times::none(took);
        none.add(Ended::Refused);
        assert!(!none.has_answered());
        assert_eq!(times.why(), [("a".into(), 2), ("b".into(), 1)]);
        together.add_all(&times);
        let summary = together.take();
        assert_eq!((summary.count(), summary.failed()), (5, 4));
        assert_eq!(summary, one_by_one.take());
    }

    #[test]
    fn a_share_ended_within_what_its_bucket_tells() {
        let micros: Vec<u64> = (1..=100).map(|tenth| tenth * 1_000).collect();
        let summary = told(&micros);
        let within = |percent| summary.within(percent).as_micros();
        assert!((50_000..60_000).contains(&within(50)), "{}", within(50));
        assert!((95_000..=100_000).contains(&within(95)), "{}", within(95));
        assert_eq!(within(100), 100_000, "no more than the longest");
        assert_eq!(Summary::default().within(50), Duration::ZERO);
        assert_eq!(Summary::default().mean(), Duration::ZERO);
    }

    proptest! {
        #[test]
        fn a_time_is_known_to_a_fifth(micros in 1_u64..1 << 30) {
            let most = most(bucket(micros));
            prop_assert!(most >= micros, "{most}");
            prop_assert!(most.saturating_mul(4) <= micros.saturating_mul(5), "{most}");
        }

        #[test]
        fn those_of_two_nodes_add_up(
            one in proptest::collection::vec(0_u64..1 << 32, 0..20),
            other in proptest::collection::vec(0_u64..1 << 32, 0..20),
        ) {
            let mut sum = told(&one);
            sum.add(&told(&other));
            prop_assert_eq!(&sum, &told(&[one, other].concat()));
            let mut bytes = Vec::new();
            sum.encode(&mut bytes).unwrap();
            let mut reader = Reader::new(&bytes);
            prop_assert_eq!(Summary::decode(&mut reader).unwrap(), sum);
            reader.finish().unwrap();
        }
    }
}
