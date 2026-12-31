//! Where in a segment some of its records start: a sparse index, by
//! which one record is found without reading all those before it.

use crate::lsn::Lsn;

/// How far apart the marks of a segment are at least: 4 KiB of them
/// stand for a segment of 64 MiB, and what lies between two is passed
/// over a frame's header at a time.
const APART: u64 = 1 << 18;

/// Where some of a segment's records start, in order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Marks {
    at: Vec<(Lsn, u64)>,
}

impl Marks {
    /// Notes that the frame of record `lsn`, which is after all those
    /// noted before, starts at `offset`, if that is far enough from the
    /// last mark.
    pub(crate) fn note(&mut self, lsn: Lsn, offset: u64) {
        let last = self.at.last().map_or(0, |(_, last)| *last);
        if offset >= last.saturating_add(APART) {
            self.at.push((lsn, offset));
        }
    }

    /// The last mark no later than record `lsn`: a record, and where its
    /// frame starts. `None` when the segment has to be read from its
    /// first record on.
    pub(crate) fn before(&self, lsn: Lsn) -> Option<(Lsn, u64)> {
        let later = self.at.partition_point(|(marked, _)| *marked <= lsn);
        self.at.get(later.checked_sub(1)?).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::{APART, Marks};
    use crate::lsn::Lsn;

    #[test]
    fn marks_are_apart_and_the_last_before_a_record_is_found() {
        let mut marks = Marks::default();
        for (lsn, offset) in [
            (1, 16),
            (2, APART - 1),
            (3, APART),
            (4, 2 * APART - 1),
            (6, 3 * APART),
        ] {
            marks.note(Lsn::new(lsn), offset);
        }
        let before = |lsn| marks.before(Lsn::new(lsn));
        let third = Some((Lsn::new(3), APART));
        let sixth = Some((Lsn::new(6), 3 * APART));
        assert_eq!(
            [2, 3, 5, 6, 9].map(before),
            [None, third, third, sixth, sixth]
        );
    }
}
