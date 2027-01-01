//! How the shards of a cluster go from one release to the next, and back
//! (`specs/levels/README.md`).
//!
//! ```text
//! course = turn u64 | settled u32 | stage u8    (0 settled, 1 trying)
//! ```

use std::fmt;

use oleaph_codec::{DecodeError, Level, Reader};

/// The levels that a release knows: its own and the one before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Release {
    newest: Level,
}

impl Release {
    /// This one.
    pub const OURS: Self = Self::of(Level::FIRST);

    /// The release that brought `newest`.
    #[must_use]
    pub const fn of(newest: Level) -> Self {
        Self { newest }
    }

    /// The level that it brought.
    #[must_use]
    pub const fn newest(self) -> Level {
        self.newest
    }

    /// Whether it does commands by `level`.
    #[must_use]
    pub fn knows(self, level: Level) -> bool {
        level == self.newest || level.next() == self.newest
    }

    /// Goes along with `course`: it knows its level, and the one that the shards
    /// may go back to.
    ///
    /// # Errors
    ///
    /// The level that it does not know.
    pub fn follow(self, course: Course) -> Result<(), DecodeError> {
        let unknown = [course.level(), course.settled]
            .into_iter()
            .find(|level| !self.knows(*level));
        unknown.map_or(Ok(()), |level| Err(DecodeError::Level(level)))
    }
}

/// Whether the shards may still go back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// The settled level is the one they do commands by.
    Settled,
    /// They try the one after it.
    Trying,
}

const SETTLED: u8 = 0;
const TRYING: u8 = 1;

/// What the shards of a cluster do commands by, and may go back to. The registry
/// decides on one after the other, and each shard takes them by its log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Course {
    /// How many came before.
    turn: u64,
    /// The last level that was settled: the shards never go back before it.
    settled: Level,
    stage: Stage,
}

impl Course {
    /// The first, of a cluster that `release` founds.
    #[must_use]
    pub const fn first(release: Release) -> Self {
        Self {
            turn: 0,
            settled: release.newest,
            stage: Stage::Settled,
        }
    }

    /// How many came before.
    #[must_use]
    pub const fn turn(self) -> u64 {
        self.turn
    }

    /// The level that commands are done by.
    #[must_use]
    pub const fn level(self) -> Level {
        match self.stage {
            Stage::Settled => self.settled,
            Stage::Trying => self.settled.next(),
        }
    }

    /// Whether the shards may still go back to the level before.
    #[must_use]
    pub fn is_trying(self) -> bool {
        self.stage == Stage::Trying
    }

    /// The one that tries the next level, unless this tries one already.
    #[must_use]
    pub fn raised(self) -> Option<Self> {
        let settled = (!self.is_trying()).then_some(self.settled)?;
        self.then(settled, Stage::Trying)
    }

    /// The one that goes back to the level before, if this may.
    #[must_use]
    pub fn lowered(self) -> Option<Self> {
        let settled = self.is_trying().then_some(self.settled)?;
        self.then(settled, Stage::Settled)
    }

    /// The one that keeps for good the level that this tries, if it does.
    #[must_use]
    pub fn kept(self) -> Option<Self> {
        let tried = self.is_trying().then(|| self.level())?;
        self.then(tried, Stage::Settled)
    }

    fn then(self, settled: Level, stage: Stage) -> Option<Self> {
        Some(Self {
            turn: self.turn.checked_add(1)?,
            settled,
            stage,
        })
    }

    /// The course of a shard that is on this one and is told `next`: that, if it
    /// was decided on later and no level between them is left out.
    #[must_use]
    pub fn taking(self, next: Self) -> Self {
        let is_later = next.turn > self.turn;
        if is_later && next.settled >= self.settled && next.level() <= self.settled.next() {
            return next;
        }
        self
    }

    /// Writes its encoding to `out`.
    pub fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.turn.to_le_bytes());
        out.extend_from_slice(&self.settled.get().to_le_bytes());
        out.push(match self.stage {
            Stage::Settled => SETTLED,
            Stage::Trying => TRYING,
        });
    }

    /// Reads what [`Course::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When `reader` holds no course.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            turn: reader.read()?,
            settled: Level::new(reader.read()?).ok_or(DecodeError::Invalid)?,
            stage: match reader.read::<u8>()? {
                SETTLED => Stage::Settled,
                TRYING => Stage::Trying,
                other => return Err(DecodeError::Tag(other)),
            },
        })
    }
}

impl fmt::Display for Course {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let level = self.level();
        match self.stage {
            Stage::Settled => write!(f, "{level}"),
            Stage::Trying => write!(f, "{level}, not settled"),
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{Course, Release};
    use oleaph_codec::{DecodeError, Level, Reader};

    const FIRST: Release = Release::of(Level::FIRST);
    const SECOND: Release = Release::of(Level::FIRST.next());
    const THIRD: Release = Release::of(Level::FIRST.next().next());

    /// What the registry decides on, first raising the level and then, each
    /// time it may, settling it or going back.
    fn decided(settles: &[bool]) -> Vec<Course> {
        let mut all = vec![Course::first(FIRST)];
        for settles in settles {
            let raised = all[all.len() - 1].raised().unwrap();
            let next = if *settles {
                raised.kept()
            } else {
                raised.lowered()
            };
            all.extend([raised, next.unwrap()]);
        }
        all
    }

    #[test]
    fn a_level_is_tried_and_then_settled_or_lowered() {
        let first = Course::first(FIRST);
        assert_eq!((first.turn(), first.level()), (0, Level::FIRST));
        assert_eq!((first.lowered(), first.kept()), (None, None));
        let raised = first.raised().unwrap();
        assert_eq!((raised.turn(), raised.level()), (1, SECOND.newest()));
        assert!(raised.is_trying() && raised.raised().is_none());
        let [back, kept] = [raised.lowered(), raised.kept()].map(Option::unwrap);
        assert_eq!((back.turn(), back.level()), (2, Level::FIRST));
        assert_eq!((kept.turn(), kept.level()), (2, SECOND.newest()));
        assert!(!back.is_trying() && !kept.is_trying());
        assert_eq!(raised.to_string(), "level 2, not settled");
        assert_eq!(kept.to_string(), "level 2");
    }

    #[test]
    fn a_release_follows_what_it_knows_and_what_the_shards_may_go_back_to() {
        let first = Course::first(FIRST);
        let raised = first.raised().unwrap();
        let follows = |course| [FIRST, SECOND, THIRD].map(|release| release.follow(course).is_ok());
        assert_eq!(follows(first), [true, true, false]);
        assert_eq!(follows(raised), [false, true, false]);
        assert_eq!(follows(raised.kept().unwrap()), [false, true, true]);
        let unknown = FIRST.follow(raised).unwrap_err();
        assert_eq!(unknown, DecodeError::Level(SECOND.newest()));
    }

    #[test]
    fn a_shard_leaves_no_level_out() {
        let courses = decided(&[true, true]);
        let [first, _, second, third, _] = courses[..] else {
            panic!("{courses:?}")
        };
        assert_eq!(first.taking(second), second, "one it did not hear of");
        assert_eq!(first.taking(third), first);
        assert_eq!(second.taking(third), third);
    }

    #[test]
    fn what_is_no_course_is_refused() {
        let mut bytes = Vec::new();
        Course::first(FIRST).encode(&mut bytes);
        let read = |bytes: &[u8]| Course::decode(&mut Reader::new(bytes));
        assert_eq!(read(&bytes[..12]), Err(DecodeError::Truncated));
        bytes[12] = 2;
        assert_eq!(read(&bytes), Err(DecodeError::Tag(2)));
        bytes[8] = 0;
        assert_eq!(read(&bytes), Err(DecodeError::Invalid));
    }

    proptest! {
        /// However late, often and out of order a shard is told them, its course
        /// is always one of those, no earlier than any it took.
        #[test]
        fn a_shard_never_goes_back_to_an_earlier_course(
            settles in proptest::collection::vec(any::<bool>(), 1..5),
            told in proptest::collection::vec(any::<prop::sample::Index>(), 0..20),
        ) {
            let all = decided(&settles);
            let mut course = all[0];
            for index in told {
                let next = course.taking(*index.get(&all));
                prop_assert!(next == course || next.turn() > course.turn());
                prop_assert!(all.contains(&next));
                course = next;
            }
        }

        #[test]
        fn every_course_reads_back_as_written(
            settles in proptest::collection::vec(any::<bool>(), 0..5),
        ) {
            for course in decided(&settles) {
                let mut bytes = Vec::new();
                course.encode(&mut bytes);
                let mut reader = Reader::new(&bytes);
                prop_assert_eq!(Course::decode(&mut reader), Ok(course));
                prop_assert_eq!(reader.finish(), Ok(()));
            }
        }
    }
}
