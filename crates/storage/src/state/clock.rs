//! The time each version of a state applied at.
//!
//! Commands apply at a moment of the clock the shard's commands carry: a
//! Raft leader's clock stamped on the proposal, a Byzantine fault tolerant
//! block's time. Whether a value with a deadline is still there depends
//! on that moment, never on the clock of the replica that applies it, so
//! every replica reads it alike. The state keeps the moment of every
//! version a read may still look at: a read at a version judges deadlines
//! at the moment that version applied, so that every key it reads is as
//! it was at one moment.

use std::collections::VecDeque;
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};

use crate::across::Deadline;
use crate::version::Version;

/// The moment of each readable version: see the module docs.
///
/// It keeps the moment the last command applied at, and a mark for each
/// version made after the clock moved on, with the last mark at or behind
/// the horizon, which every version before the next mark applied at. The
/// clock never goes back: a command stamped with an earlier moment than
/// the last applies at the last.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Clock {
    /// The moment the last command applied at.
    now: Deadline,
    /// Versions and the moments they were made at, both growing, none
    /// later than `now`.
    marks: VecDeque<(Version, Deadline)>,
}

impl Default for Clock {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether a stamp moved the clock on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stamped {
    /// It did not: the moment was not later than the clock's.
    Behind,
    /// It did.
    Ahead,
}

/// What a mark did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Marked {
    /// Nothing: the clock did not move on since the last mark.
    Same,
    /// It marked the version.
    Marked,
}

impl Clock {
    /// A clock at its start, without marks.
    pub(super) const fn new() -> Self {
        Self {
            now: Deadline::new(0),
            marks: VecDeque::new(),
        }
    }

    /// The moment the last command applied at, or the clock's start
    /// before the first.
    pub(super) const fn now(&self) -> Deadline {
        self.now
    }

    /// Moves the clock on to `moment`, if it is later.
    pub(super) fn stamp(&mut self, moment: Deadline) -> Stamped {
        if moment > self.now {
            self.now = moment;
            Stamped::Ahead
        } else {
            Stamped::Behind
        }
    }

    /// The moment `version` applied at: that of the last mark at or
    /// before it.
    pub(super) fn at(&self, version: Version) -> Deadline {
        let after = self.marks.partition_point(|&(marked, _)| marked <= version);
        after
            .checked_sub(1)
            .and_then(|last| self.marks.get(last))
            .map_or(Deadline::new(0), |&(_, moment)| moment)
    }

    /// Makes `version` at the clock's moment, marking it if the clock
    /// moved on since the last mark, and forgets marks no version from
    /// `horizon` on needs, telling `noted` of each version it marks or
    /// forgets.
    pub(super) fn mark(
        &mut self,
        version: Version,
        horizon: Version,
        mut noted: impl FnMut(Version),
    ) -> Marked {
        let last = self.marks.back().map(|&(_, moment)| moment);
        let marked = if last.is_none_or(|last| self.now > last) && self.now > Deadline::new(0) {
            self.marks.push_back((version, self.now));
            noted(version);
            Marked::Marked
        } else {
            Marked::Same
        };
        // The mark before the first one past the horizon stays: the
        // versions from the horizon to that one applied at it.
        let stale = self
            .marks
            .partition_point(|&(at, _)| at <= horizon)
            .saturating_sub(1);
        for (forgot, _) in self.marks.drain(..stale) {
            noted(forgot);
        }
        marked
    }

    /// The moment of mark `version`, if there is one.
    pub(super) fn mark_of(&self, version: Version) -> Option<Deadline> {
        let index = self
            .marks
            .binary_search_by_key(&version, |&(marked, _)| marked)
            .ok()?;
        self.marks.get(index).map(|&(_, moment)| moment)
    }

    /// Every mark, oldest first.
    pub(super) fn marks(&self) -> impl ExactSizeIterator<Item = (Version, Deadline)> + '_ {
        self.marks.iter().copied()
    }

    /// Writes `now u64 | count u32 | (version u64 | moment u64)*`, marks
    /// oldest first.
    pub(super) fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        out.write_all(&self.now.millis().to_le_bytes())?;
        let count = u32::try_from(self.marks.len()).map_err(io::Error::other)?;
        out.write_all(&count.to_le_bytes())?;
        for &(version, moment) in &self.marks {
            out.write_all(&version.get().to_le_bytes())?;
            out.write_all(&moment.millis().to_le_bytes())?;
        }
        Ok(())
    }

    /// Reads what [`Clock::encode`] wrote, none of its marks past
    /// `newest`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Invalid`] when the versions or the moments do not
    /// grow, a moment is past the clock's or zero, or a version is past
    /// `newest`.
    pub(super) fn decode(reader: &mut Reader<'_>, newest: Version) -> Result<Self, DecodeError> {
        let now = Deadline::new(reader.read()?);
        let mut marks = VecDeque::new();
        let mut last: Option<(Version, Deadline)> = None;
        for _ in 0..reader.read::<u32>()? {
            let mark = (Version::new(reader.read()?), Deadline::new(reader.read()?));
            let grows = last.map_or_else(
                || mark.1 > Deadline::new(0),
                |last| last.0 < mark.0 && last.1 < mark.1,
            );
            if !grows || mark.0 > newest || mark.1 > now {
                return Err(DecodeError::Invalid);
            }
            last = Some(mark);
            marks.push_back(mark);
        }
        Ok(Self { now, marks })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::Reader;
    use proptest::prelude::*;

    use super::{Clock, Marked, Stamped};
    use crate::across::Deadline;
    use crate::version::Version;

    fn at(clock: &Clock, version: u64) -> u64 {
        clock.at(Version::new(version)).millis()
    }

    /// Applies `version` at `moment`, making it, behind `horizon`: the
    /// stamp, the mark and the versions noted.
    fn make(
        clock: &mut Clock,
        version: u64,
        moment: u64,
        horizon: u64,
    ) -> (Stamped, Marked, Vec<u64>) {
        let stamped = clock.stamp(Deadline::new(moment));
        let mut noted = Vec::new();
        let marked = clock.mark(Version::new(version), Version::new(horizon), |version| {
            noted.push(version.get());
        });
        (stamped, marked, noted)
    }

    #[test]
    fn versions_read_the_moment_they_were_made_at() {
        let mut clock = Clock::default();
        assert_eq!(clock.now(), Deadline::new(0), "the start");
        assert_eq!(
            make(&mut clock, 1, 0, 0),
            (Stamped::Behind, Marked::Same, vec![]),
            "no mark at the start"
        );
        assert_eq!(
            make(&mut clock, 2, 10, 0),
            (Stamped::Ahead, Marked::Marked, vec![2])
        );
        assert_eq!(
            make(&mut clock, 3, 10, 0),
            (Stamped::Behind, Marked::Same, vec![])
        );
        assert_eq!(
            make(&mut clock, 5, 7, 0),
            (Stamped::Behind, Marked::Same, vec![]),
            "never back"
        );
        assert_eq!(clock.stamp(Deadline::new(15)), Stamped::Ahead, "unmade");
        assert_eq!(
            make(&mut clock, 6, 20, 0),
            (Stamped::Ahead, Marked::Marked, vec![6])
        );
        assert_eq!(clock.now(), Deadline::new(20));
        let moments: Vec<u64> = (0..8).map(|version| at(&clock, version)).collect();
        assert_eq!(moments, [0, 0, 10, 10, 10, 10, 20, 20]);
        assert_eq!(clock.mark_of(Version::new(6)), Some(Deadline::new(20)));
        assert_eq!(clock.mark_of(Version::new(5)), None);
    }

    #[test]
    fn marks_behind_the_horizon_are_forgotten_but_the_last() {
        let mut clock = Clock::default();
        for version in 1..=4 {
            let _made = make(&mut clock, version, version * 10, 0);
        }
        assert_eq!(
            make(&mut clock, 5, 50, 3),
            (Stamped::Ahead, Marked::Marked, vec![5, 1, 2])
        );
        assert_eq!(at(&clock, 3), 30, "the horizon still reads");
        assert_eq!(at(&clock, 4), 40);
        assert_eq!(clock.marks().len(), 3);
        assert_eq!(
            make(&mut clock, 9, 50, 8),
            (Stamped::Behind, Marked::Same, vec![3, 4])
        );
        assert_eq!(at(&clock, 8), 50);
    }

    #[test]
    fn decoding_refuses_marks_that_do_not_grow() {
        let encoded = |now: u64, marks: &[(u64, u64)]| {
            let mut out = now.to_le_bytes().to_vec();
            out.extend_from_slice(&u32::try_from(marks.len()).unwrap().to_le_bytes());
            for (version, moment) in marks {
                out.extend_from_slice(&version.to_le_bytes());
                out.extend_from_slice(&moment.to_le_bytes());
            }
            out
        };
        let decode = |bytes: &[u8]| Clock::decode(&mut Reader::new(bytes), Version::new(9));
        assert!(decode(&encoded(2, &[(1, 1), (2, 2)])).is_ok());
        assert!(decode(&encoded(2, &[(2, 1), (2, 2)])).is_err(), "versions");
        assert!(decode(&encoded(2, &[(1, 2), (2, 2)])).is_err(), "moments");
        assert!(decode(&encoded(2, &[(1, 0)])).is_err(), "the start");
        assert!(decode(&encoded(1, &[(1, 2)])).is_err(), "past now");
        assert!(decode(&encoded(1, &[(10, 1)])).is_err(), "past the newest");
        assert!(decode(&encoded(1, &[(1, 1)])[..18]).is_err(), "short");
    }

    proptest! {
        #[test]
        fn clocks_roundtrip_and_read_like_a_model(
            steps in proptest::collection::vec((1_u64..4, 0_u64..30, 0_u64..4), 0..40),
        ) {
            let mut clock = Clock::default();
            let mut model: Vec<(u64, u64)> = Vec::new();
            let mut version = 0_u64;
            let mut horizon = 0_u64;
            for (step, moment, behind) in steps {
                version = version.checked_add(step).unwrap();
                horizon = horizon.max(version.saturating_sub(behind));
                let _made = make(&mut clock, version, moment, horizon);
                let now = model.last().map_or(0, |&(_, then)| then).max(moment);
                model.push((version, now));
                prop_assert_eq!(clock.now().millis(), now);
                for read in horizon..=version {
                    let expected = model
                        .iter()
                        .rev()
                        .find(|&&(at, _)| at <= read)
                        .map_or(0, |&(_, then)| then);
                    prop_assert_eq!(at(&clock, read), expected);
                }
                let mut out = Vec::new();
                clock.encode(&mut out).unwrap();
                let mut reader = Reader::new(&out);
                let decoded = Clock::decode(&mut reader, Version::new(version)).unwrap();
                reader.finish().unwrap();
                prop_assert_eq!(&decoded, &clock);
            }
        }
    }
}
