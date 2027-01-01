//! Answers as rows, and what of one is to be told to whoever has the last.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::iter::zip;
use std::ops::Range;

use oleaph_codec::{put_bytes, put_count};

/// The tags of [`Run`]s.
const SAME: u8 = 0;
const OTHER: u8 = 1;

/// An answer: what is said of all of its rows, then the rows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Rows {
    head: Vec<u8>,
    /// The rows, one after another.
    bytes: Vec<u8>,
    /// Where each of them ends there.
    ends: Vec<usize>,
}

/// Some rows of an answer that lie together.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Run {
    /// Those that are at these places of the last answer.
    Same(Range<usize>),
    /// Those at these places of this one, which the last has not.
    Other(Range<usize>),
}

impl Rows {
    /// None yet, of which `head` says what is to be said of all.
    pub(crate) fn new(head: Vec<u8>) -> Self {
        Self {
            head,
            ..Self::default()
        }
    }

    /// The same and one more, which `put` appends.
    ///
    /// # Errors
    ///
    /// As `put`.
    pub(crate) fn and(
        mut self,
        put: impl FnOnce(&mut Vec<u8>) -> io::Result<()>,
    ) -> io::Result<Self> {
        put(&mut self.bytes)?;
        self.ends.push(self.bytes.len());
        Ok(self)
    }

    fn iter(&self) -> impl DoubleEndedIterator<Item = &[u8]> + ExactSizeIterator {
        (0..self.ends.len()).map(|at| self.bytes_of(at..at.saturating_add(1)))
    }

    /// The bytes of the rows at `places`.
    fn bytes_of(&self, places: Range<usize>) -> &[u8] {
        // A row starts where the one before it ends.
        let at = |place: usize| {
            let before = place.checked_sub(1);
            before.map_or(Some(0), |before| self.ends.get(before).copied())
        };
        let bytes = at(places.start).zip(at(places.end));
        let bytes = bytes.and_then(|(from, until)| self.bytes.get(from..until));
        bytes.unwrap_or_default()
    }

    /// The runs that these are for whoever has `last`. No row of `last` is in
    /// two of them, and one that is in none is not among these, unless what is
    /// said of all is another: rows are not the same then.
    fn since(&self, last: &Self) -> Vec<Run> {
        let none = Self::default();
        let last = if self.head == last.head { last } else { &none };
        let (count, had) = (self.ends.len(), last.ends.len());
        // Mostly little changed, and the rest lies as it did.
        let before = zip(self.iter(), last.iter());
        let before = before.take_while(|(row, was)| row == was).count();
        let after = zip(self.iter().rev(), last.iter().rev());
        let after = after
            .take(count.min(had).saturating_sub(before))
            .take_while(|(row, was)| row == was)
            .count();
        let (end, had_end) = (count.saturating_sub(after), had.saturating_sub(after));

        let mut places: HashMap<&[u8], VecDeque<usize>> = HashMap::new();
        for (place, row) in last.iter().enumerate().take(had_end).skip(before) {
            places.entry(row).or_default().push_back(place);
        }
        let mut runs = Runs::default();
        runs.same(0..before);
        for (place, row) in self.iter().enumerate().take(end).skip(before) {
            let was = places.get_mut(row).and_then(VecDeque::pop_front);
            match was {
                Some(was) => runs.same(was..was.saturating_add(1)),
                None => runs.other(place..place.saturating_add(1)),
            }
        }
        runs.same(had_end..had);
        runs.0
    }

    /// Appends these, for whoever has `last`.
    ///
    /// # Errors
    ///
    /// When there is more than a frame can say.
    pub(crate) fn tell(&self, last: &Self, out: &mut Vec<u8>) -> io::Result<()> {
        put_bytes(out, &self.head)?;
        self.since(last).into_iter().try_for_each(|run| match run {
            Run::Same(places) => {
                out.push(SAME);
                put_count(out, places.start)?;
                put_count(out, places.len())
            }
            Run::Other(places) => {
                out.push(OTHER);
                put_count(out, places.len())?;
                out.extend(self.bytes_of(places));
                Ok(())
            }
        })
    }
}

/// Runs, each as long as it can be.
#[derive(Debug, Default)]
struct Runs(Vec<Run>);

impl Runs {
    fn same(&mut self, places: Range<usize>) {
        if let Some(Run::Same(run)) = self.0.last_mut()
            && run.end == places.start
        {
            run.end = places.end;
        } else if !places.is_empty() {
            self.0.push(Run::Same(places));
        }
    }

    fn other(&mut self, places: Range<usize>) {
        if let Some(Run::Other(run)) = self.0.last_mut() {
            run.end = places.end;
        } else {
            self.0.push(Run::Other(places));
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::collection::vec;
    use proptest::prelude::{any, proptest};
    use proptest::{prop_assert, prop_assert_eq};

    use super::{Rows, Run};

    /// The answer of `rows`.
    fn rows<R: AsRef<[u8]>>(rows: &[R]) -> Rows {
        let none = Rows::new(b"head".to_vec());
        rows.iter().fold(none, |all, row| {
            all.and(|out| {
                out.extend(row.as_ref());
                Ok(())
            })
            .unwrap()
        })
    }

    fn since(now: &[&str], last: &[&str]) -> Vec<Run> {
        rows(now).since(&rows(last))
    }

    #[test]
    fn what_did_not_change_is_told_by_its_place() {
        let last = ["a", "b", "c", "d"];
        assert_eq!(since(&last, &last), [Run::Same(0..4)], "the same");
        let other = [Run::Same(0..1), Run::Other(1..2), Run::Same(2..4)];
        assert_eq!(since(&["a", "x", "c", "d"], &last), other, "another");
        let one_more = [Run::Same(0..1), Run::Other(1..2), Run::Same(1..4)];
        assert_eq!(since(&["a", "x", "b", "c", "d"], &last), one_more, "more");
        let fewer = [Run::Same(0..1), Run::Same(3..4)];
        assert_eq!(since(&["a", "d"], &last), fewer, "fewer");
        let moved = [Run::Same(3..4), Run::Same(0..3)];
        assert_eq!(since(&["d", "a", "b", "c"], &last), moved, "moved");
        assert_eq!(since(&[], &last), [], "none");
        assert_eq!(since(&["x", "y"], &[]), [Run::Other(0..2)], "the first");
        let others = rows(&last).since(&Rows {
            head: Vec::new(),
            ..rows(&last)
        });
        assert_eq!(others, [Run::Other(0..4)], "of other columns");
    }

    #[test]
    fn a_row_that_is_there_twice_is_told_twice() {
        let twice = [Run::Same(0..1), Run::Other(1..2)];
        assert_eq!(since(&["a", "a"], &["a"]), twice, "once more");
        assert_eq!(since(&["a"], &["a", "a"]), [Run::Same(0..1)], "once less");
    }

    #[test]
    fn runs_lie_as_the_languages_read_them() {
        let mut out = Vec::new();
        let (now, last) = (rows(&["a", "xy", "c"]), rows(&["a", "b", "c"]));
        now.tell(&last, &mut out).unwrap();
        let head = [&[4, 0, 0, 0][..], b"head"].concat();
        let same = |place| [0, place, 0, 0, 0, 1, 0, 0, 0];
        let other = [&[1, 1, 0, 0, 0][..], b"xy"].concat();
        let laid = [&head[..], &same(0), &other, &same(2)].concat();
        assert_eq!(out, laid);
    }

    proptest! {
        #[test]
        fn whoever_has_the_last_answer_has_this_one(
            now in vec(vec(any::<bool>(), 0..3), 0..12),
            last in vec(vec(any::<bool>(), 0..3), 0..12),
        ) {
            let laid = |answer: &[Vec<bool>]| -> Vec<Vec<u8>> {
                answer.iter().map(|row| row.iter().copied().map(u8::from).collect()).collect()
            };
            let (now, last) = (laid(&now), laid(&last));
            let mut left: Vec<Option<&Vec<u8>>> = last.iter().map(Some).collect();
            let mut others = Vec::new();
            let mut have = Vec::new();
            for run in rows(&now).since(&rows(&last)) {
                match run {
                    Run::Same(places) => {
                        let taken = left[places].iter_mut().map(|row| row.take().unwrap());
                        have.extend(taken.cloned());
                    }
                    Run::Other(places) => {
                        others.extend(&now[places.clone()]);
                        have.extend_from_slice(&now[places]);
                    }
                }
            }
            prop_assert_eq!(&have, &now);
            prop_assert!(!others.iter().any(|row| left.contains(&Some(*row))), "a row was there");
        }
    }
}
