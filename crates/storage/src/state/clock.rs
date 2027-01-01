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
//!
//! A transaction across shards commits at one moment on all of them,
//! however late a shard is told: the shard moves its clock up to that
//! moment, or, when its clock is past it already, notes the version it
//! applied the writes at as *late*. A read as of a moment sees the state
//! at the last version made by then, and the late versions that committed
//! by then (`specs/snapshot/snapshot.qnt`).

use std::collections::VecDeque;
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};

use super::History;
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
    /// The versions made as of a moment before the clock's, growing, with
    /// the moment, past the horizon.
    late: Vec<Late>,
}

/// A version that applied a transaction's writes later than the moment
/// the transaction committed at, with that moment.
type Late = (Version, Deadline);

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
            now: Deadline::ZERO,
            marks: VecDeque::new(),
            late: Vec::new(),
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
            .map_or(Deadline::ZERO, |&(_, moment)| moment)
    }

    /// The moment that `version`, the newest, committed at: before the clock's,
    /// for one that came late.
    pub(super) fn made_at(&self, version: Version) -> Deadline {
        let late = self.late.last().filter(|(made, _)| *made == version);
        late.map_or(self.now, |&(_, at)| at)
    }

    /// Notes that `version`, the newest, applies writes that committed at
    /// `at`: the clock moves up to it, or, being past it already, notes
    /// the version as late.
    pub(super) fn commit(&mut self, version: Version, at: Deadline) {
        if at < self.now {
            self.late.push((version, at));
        } else {
            let _moved = self.stamp(at);
        }
    }

    /// What a read at `version` sees, at `moment` or at the version's own if
    /// that is later.
    pub(super) fn at_version_by(&self, version: Version, moment: Deadline) -> Seen<'_> {
        Seen {
            at: version,
            moment: moment.max(self.at(version)),
            late: &[],
        }
    }

    /// What a read at `newest`, the newest version, sees at `moment`, or
    /// at the clock's if that is later.
    pub(super) fn latest_by(&self, moment: Deadline, newest: Version) -> Seen<'_> {
        Seen {
            at: newest,
            moment: moment.max(self.now),
            late: &[],
        }
    }

    /// What a read as of `moment` sees, of the versions up to `newest`:
    /// those made by then, and the later ones whose writes had committed
    /// by then.
    pub(super) fn as_of(&self, moment: Deadline, newest: Version) -> Seen<'_> {
        let after = self.marks.partition_point(|&(_, made)| made <= moment);
        let at = self.marks.get(after).map_or(newest, |&(marked, _)| {
            Version::new(marked.get().saturating_sub(1))
        });
        Seen {
            at,
            moment,
            late: &self.late,
        }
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
        let marked = if last.is_none_or(|last| self.now > last) && self.now > Deadline::ZERO {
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
        self.late.retain(|&(made, _)| made > horizon);
        marked
    }

    /// Whether a command at `moment` finds the clock as it is, marked
    /// already: commands at that moment then only forget marks.
    pub(super) fn is_settled(&self, moment: Deadline) -> bool {
        let marked = self.marks.back().map_or(Deadline::ZERO, |&(_, at)| at);
        moment <= self.now && marked == self.now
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

    /// Writes `now u64 | count u32 | (version u64 | moment u64)* | late u32
    /// | (version u64 | moment u64)*`, marks and late versions oldest
    /// first.
    pub(super) fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        out.write_all(&self.now.nanos().to_le_bytes())?;
        put_moments(out, self.marks.iter())?;
        put_moments(out, self.late.iter())
    }

    /// Reads what [`Clock::encode`] wrote, none of its versions past
    /// `newest`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Invalid`] when the versions or the moments do not
    /// grow, a moment is past the clock's or zero, a version is past
    /// `newest`, or a late version is not late.
    pub(super) fn decode(reader: &mut Reader<'_>, newest: Version) -> Result<Self, DecodeError> {
        let now = Deadline::from_nanos(reader.read()?);
        let mut marks = VecDeque::new();
        let mut last: Option<(Version, Deadline)> = None;
        for _ in 0..reader.read::<u32>()? {
            let mark = (
                Version::new(reader.read()?),
                Deadline::from_nanos(reader.read()?),
            );
            let grows = last.map_or_else(
                || mark.1 > Deadline::ZERO,
                |last| last.0 < mark.0 && last.1 < mark.1,
            );
            if !grows || mark.0 > newest || mark.1 > now {
                return Err(DecodeError::Invalid);
            }
            last = Some(mark);
            marks.push_back(mark);
        }
        let mut late: Vec<Late> = Vec::new();
        for _ in 0..reader.read::<u32>()? {
            let (version, moment) = (
                Version::new(reader.read()?),
                Deadline::from_nanos(reader.read()?),
            );
            let grows = late.last().is_none_or(|&(before, _)| before < version);
            if !grows || version > newest || moment >= now {
                return Err(DecodeError::Invalid);
            }
            late.push((version, moment));
        }
        Ok(Self { now, marks, late })
    }
}

/// The versions a read sees, and the moment it judges deadlines at.
#[derive(Debug, Clone, Copy)]
pub(super) struct Seen<'c> {
    /// It sees every version up to this one.
    at: Version,
    moment: Deadline,
    /// Versions of which it sees those past `at` that committed by its
    /// moment.
    late: &'c [Late],
}

impl<'c> Seen<'c> {
    /// The last version of those it sees whole.
    pub(super) const fn at(self) -> Version {
        self.at
    }

    /// The moment it judges deadlines at.
    pub(super) const fn moment(self) -> Deadline {
        self.moment
    }

    /// Whether it sees what `version` wrote.
    pub(super) fn sees(self, version: Version) -> bool {
        version <= self.at || self.late().any(|made| made == version)
    }

    /// The late versions that committed by its moment, newest first.
    fn late(self) -> impl Iterator<Item = Version> + use<'c> {
        self.late
            .iter()
            .rev()
            .filter(move |&&(_, at)| at <= self.moment)
            .map(|&(made, _)| made)
    }

    /// The version it sees the key of `history` at: the last late one it
    /// sees that wrote the key, which was locked from before the read's
    /// moment until then, so nothing it sees wrote it in between.
    pub(super) fn last_of(self, history: &History<'_>) -> Version {
        self.late()
            .find(|made| history.wrote_at(*made))
            .map_or(self.at, |made| made.max(self.at))
    }
}

/// Writes `count u32 | (version u64 | moment u64)*`.
fn put_moments<'m>(
    out: &mut (impl Write + ?Sized),
    moments: impl ExactSizeIterator<Item = &'m (Version, Deadline)>,
) -> io::Result<()> {
    let count = u32::try_from(moments.len()).map_err(io::Error::other)?;
    out.write_all(&count.to_le_bytes())?;
    for &(version, moment) in moments {
        out.write_all(&version.get().to_le_bytes())?;
        out.write_all(&moment.nanos().to_le_bytes())?;
    }
    Ok(())
}

/// What [`KvStateOn::expired`](super::KvStateOn::expired) found among the keys it looked at.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Expired {
    /// Those whose values have expired.
    pub keys: Vec<Vec<u8>>,
    /// The key to look on from; `None` past the last.
    pub next: Option<Vec<u8>>,
    /// When the first value of the others expires, if any does.
    pub soonest: Option<Deadline>,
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
        let stamped = clock.stamp(Deadline::from_millis(moment));
        let mut noted = Vec::new();
        let marked = clock.mark(Version::new(version), Version::new(horizon), |version| {
            noted.push(version.get());
        });
        (stamped, marked, noted)
    }

    #[test]
    fn a_clock_is_settled_once_its_moment_is_marked() {
        let mut clock = Clock::default();
        let settled = |now: &Clock| [0, 5, 6].map(|at| now.is_settled(Deadline::from_millis(at)));
        assert_eq!(settled(&clock), [true, false, false]);
        let _moved = clock.stamp(Deadline::from_millis(5));
        assert_eq!(settled(&clock), [false; 3], "not marked yet");
        let _made = make(&mut clock, 1, 5, 0);
        assert_eq!(settled(&clock), [true, true, false]);
    }

    #[test]
    fn the_newest_version_was_made_when_it_committed() {
        let mut clock = Clock::default();
        clock.commit(Version::new(1), Deadline::from_millis(10));
        assert_eq!(clock.made_at(Version::new(1)).millis(), 10);
        clock.commit(Version::new(2), Deadline::from_millis(7));
        assert_eq!(clock.made_at(Version::new(2)).millis(), 7, "late");
        assert_eq!(clock.made_at(Version::new(3)).millis(), 10, "after that");
    }

    #[test]
    fn versions_read_the_moment_they_were_made_at() {
        let mut clock = Clock::default();
        assert_eq!(clock.now(), Deadline::ZERO, "the start");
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
        assert_eq!(
            clock.stamp(Deadline::from_millis(15)),
            Stamped::Ahead,
            "unmade"
        );
        assert_eq!(
            make(&mut clock, 6, 20, 0),
            (Stamped::Ahead, Marked::Marked, vec![6])
        );
        assert_eq!(clock.now(), Deadline::from_millis(20));
        let moments: Vec<u64> = (0..8).map(|version| at(&clock, version)).collect();
        assert_eq!(moments, [0, 0, 10, 10, 10, 10, 20, 20]);
        assert_eq!(
            clock.mark_of(Version::new(6)),
            Some(Deadline::from_millis(20))
        );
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
        let moments = |moments: &[(u64, u64)]| {
            let mut out = u32::try_from(moments.len()).unwrap().to_le_bytes().to_vec();
            for (version, moment) in moments {
                out.extend_from_slice(&version.to_le_bytes());
                out.extend_from_slice(&moment.to_le_bytes());
            }
            out
        };
        let clock = |now: u64, marks: &[(u64, u64)], late: &[(u64, u64)]| {
            [now.to_le_bytes().to_vec(), moments(marks), moments(late)].concat()
        };
        let encoded = |now, marks: &[(u64, u64)]| clock(now, marks, &[]);
        let decode = |bytes: &[u8]| Clock::decode(&mut Reader::new(bytes), Version::new(9));
        assert!(decode(&encoded(2, &[(1, 1), (2, 2)])).is_ok());
        assert!(decode(&encoded(2, &[(2, 1), (2, 2)])).is_err(), "versions");
        assert!(decode(&encoded(2, &[(1, 2), (2, 2)])).is_err(), "moments");
        assert!(decode(&encoded(2, &[(1, 0)])).is_err(), "the start");
        assert!(decode(&encoded(1, &[(1, 2)])).is_err(), "past now");
        assert!(decode(&encoded(1, &[(10, 1)])).is_err(), "past the newest");
        assert!(decode(&encoded(1, &[(1, 1)])[..18]).is_err(), "short");
        let late = |late: &[(u64, u64)]| decode(&clock(5, &[], late));
        assert!(late(&[(1, 4), (2, 1)]).is_ok(), "late versions");
        assert!(late(&[(9, 4)]).is_ok(), "the newest late");
        assert!(late(&[(1, 5)]).is_err(), "not late");
        assert!(late(&[(2, 1), (2, 1)]).is_err(), "a late version twice");
        assert!(late(&[(10, 1)]).is_err(), "late past the newest");
    }

    #[test]
    fn late_versions_are_forgotten_behind_the_horizon() {
        let mut clock = Clock::default();
        let _made = make(&mut clock, 1, 10, 0);
        clock.commit(Version::new(2), Deadline::from_millis(10));
        assert_eq!(clock.late, [], "at the clock's moment");
        clock.commit(Version::new(3), Deadline::from_millis(4));
        assert_eq!(clock.late, [(Version::new(3), Deadline::from_millis(4))]);
        assert_eq!(
            clock.now(),
            Deadline::from_millis(10),
            "it does not go back"
        );
        let _newer = make(&mut clock, 4, 10, 2);
        assert_eq!(clock.late.len(), 1, "past the horizon");
        let _newest = make(&mut clock, 5, 10, 3);
        assert_eq!(clock.late, [], "at the horizon");
        clock.commit(Version::new(6), Deadline::from_millis(12));
        assert_eq!(
            clock.now(),
            Deadline::from_millis(12),
            "it moves up to a commit"
        );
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
