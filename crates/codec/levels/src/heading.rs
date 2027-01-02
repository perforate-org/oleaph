//! How the level goes on from a course: by itself, or only as an operator says.
//!
//! ```text
//! heading = course | pace u8    (1 by itself, 2 held)
//! turn    = u8                  (1 raise, 2 lower, 3 settle, 4 hold, 5 resume)
//! ```

use std::fmt;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader};

use crate::{Course, Step};

const BY_ITSELF: u8 = 1;
const HELD: u8 = 2;

/// Whether the level goes up by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Pace {
    /// Once every node that it needs knows the next one.
    ByItself,
    /// Only as the operator says.
    Held,
}

/// The last course decided on, and how it goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Heading {
    course: Course,
    pace: Pace,
}

impl Heading {
    /// On `course`, and on from there by itself.
    #[must_use]
    pub const fn new(course: Course) -> Self {
        Self {
            course,
            pace: Pace::ByItself,
        }
    }

    /// The course the shards are to take.
    #[must_use]
    pub const fn course(&self) -> Course {
        self.course
    }

    /// Whether the level goes up by itself.
    #[must_use]
    pub const fn pace(&self) -> Pace {
        self.pace
    }

    /// The same course, at `pace`.
    #[must_use]
    pub const fn at(self, pace: Pace) -> Self {
        Self { pace, ..self }
    }

    /// What comes after it by `step`, if it may go on by that. After it went
    /// back, it stays there until the operator says otherwise.
    #[must_use]
    pub fn then(self, step: Step) -> Option<Self> {
        let next = Self::new(self.course.then(step)?);
        Some(match step {
            Step::Lower => next.at(Pace::Held),
            Step::Raise | Step::Settle => next,
        })
    }

    /// What it is after `turn`, if it may take that: one that changes nothing it
    /// may not.
    #[must_use]
    pub fn turned(self, turn: Turn) -> Option<Self> {
        let next = match turn {
            Turn::Step(step) => self.then(step)?,
            Turn::Pace(pace) => self.at(pace),
        };
        (next != self).then_some(next)
    }

    /// Whether it may come right after `last`: as the next course, or the same at
    /// another pace.
    #[must_use]
    pub fn follows(self, last: Self) -> bool {
        let steps = [Step::Raise, Step::Lower, Step::Settle];
        let mut next = steps.into_iter().filter_map(|step| last.then(step));
        let is_next = next.any(|next| next.course == self.course);
        is_next || (last.course == self.course && last.pace != self.pace)
    }

    /// Writes its encoding to `out`.
    pub fn encode(self, out: &mut Vec<u8>) {
        self.course.encode(out);
        out.push(match self.pace {
            Pace::ByItself => BY_ITSELF,
            Pace::Held => HELD,
        });
    }

    /// Reads what [`Heading::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When `reader` holds no heading.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let course = Course::decode(reader)?;
        let pace = match reader.read::<u8>()? {
            BY_ITSELF => Pace::ByItself,
            HELD => Pace::Held,
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self { course, pace })
    }
}

impl fmt::Display for Heading {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.pace {
            Pace::ByItself => write!(f, "{}", self.course),
            Pace::Held => write!(f, "{}, held", self.course),
        }
    }
}

/// What an operator, or several, say of the level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Turn {
    /// The shards go on by this step.
    Step(Step),
    /// They stay, and go on at this pace.
    Pace(Pace),
}

/// Each turn by its word.
const WORDS: [(&str, Turn); 5] = [
    ("raise", Turn::Step(Step::Raise)),
    ("lower", Turn::Step(Step::Lower)),
    ("settle", Turn::Step(Step::Settle)),
    ("hold", Turn::Pace(Pace::Held)),
    ("resume", Turn::Pace(Pace::ByItself)),
];

impl Turn {
    /// Its number, from 1.
    #[must_use]
    pub const fn number(self) -> u8 {
        match self {
            Self::Step(Step::Raise) => 1,
            Self::Step(Step::Lower) => 2,
            Self::Step(Step::Settle) => 3,
            Self::Pace(Pace::Held) => 4,
            Self::Pace(Pace::ByItself) => 5,
        }
    }

    /// The one whose [`number`](Self::number) is `number`.
    #[must_use]
    pub fn of_number(number: u8) -> Option<Self> {
        let mut turns = WORDS.into_iter().map(|(_, turn)| turn);
        turns.find(|turn| turn.number() == number)
    }
}

impl fmt::Display for Turn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let named = WORDS.into_iter().find(|(_, turn)| turn == self);
        f.write_str(named.map_or("", |(word, _)| word))
    }
}

/// That a word says nothing of the level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct NoTurn;

impl fmt::Display for NoTurn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("none of `raise`, `lower`, `settle`, `hold` and `resume`")
    }
}

impl std::error::Error for NoTurn {}

impl FromStr for Turn {
    type Err = NoTurn;

    fn from_str(word: &str) -> Result<Self, NoTurn> {
        let named = WORDS.into_iter().find(|(name, _)| *name == word);
        named.map(|(_, turn)| turn).ok_or(NoTurn)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};

    use super::{Heading, NoTurn, Pace, Turn, WORDS};
    use crate::{Course, Level, Step};

    const FIRST: Heading = Heading::new(Course::settled_on(Level::FIRST));

    fn read(bytes: &[u8]) -> Result<Heading, DecodeError> {
        let mut reader = Reader::new(bytes);
        let heading = Heading::decode(&mut reader)?;
        reader.finish().map(|()| heading)
    }

    //= docs/bft.md#levels
    //# `level lower` also holds the level, until `level resume` or `level raise`.
    #[test]
    fn a_level_that_went_back_stays_until_told() {
        let tried = FIRST.turned(Turn::Step(Step::Raise)).unwrap();
        assert_eq!(tried.pace(), Pace::ByItself);
        let back = tried.turned(Turn::Step(Step::Lower)).unwrap();
        assert_eq!(
            (back.course().level(), back.pace()),
            (Level::FIRST, Pace::Held)
        );
        assert_eq!(back.to_string(), format!("{}, held", Level::FIRST));
        let resumed = back.turned(Turn::Pace(Pace::ByItself)).unwrap();
        assert_eq!(resumed, back.at(Pace::ByItself));
        assert_eq!(resumed.to_string(), Level::FIRST.to_string());
        let again = back.turned(Turn::Step(Step::Raise)).unwrap();
        assert_eq!(again.pace(), Pace::ByItself, "the operator said so");
    }

    #[test]
    fn a_turn_that_changes_nothing_is_none() {
        assert_eq!(FIRST.turned(Turn::Pace(Pace::ByItself)), None);
        assert_eq!(FIRST.turned(Turn::Step(Step::Settle)), None);
        assert_eq!(FIRST.turned(Turn::Step(Step::Lower)), None);
    }

    #[test]
    fn turns_go_by_their_words_and_numbers() {
        for (word, turn) in WORDS {
            assert_eq!(word.parse(), Ok(turn));
            assert_eq!(turn.to_string(), word);
            assert_eq!(Turn::of_number(turn.number()), Some(turn));
        }
        assert_eq!("up".parse::<Turn>(), Err(NoTurn));
        assert_eq!((Turn::of_number(0), Turn::of_number(6)), (None, None));
        assert!(NoTurn.to_string().contains("`hold`"));
    }

    #[test]
    fn headings_round_trip() {
        for heading in [FIRST, FIRST.at(Pace::Held)] {
            let mut bytes = Vec::new();
            heading.encode(&mut bytes);
            assert_eq!(read(&bytes), Ok(heading));
            *bytes.last_mut().unwrap() = 3;
            assert_eq!(read(&bytes), Err(DecodeError::Tag(3)));
        }
    }
}
