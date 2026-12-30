//! Members with scores, as a Redis sorted set's are: members counted
//! under a head (see [`Members`]), each holding its score, with a second
//! key per member that sorts by the score, so the set reads in score
//! order as a range of keys.
//!
//! A member named `name` with score `s` is two keys under the head:
//! `head 00 'm' name`, holding `s`, and `head 00 's' s name`, holding
//! nothing. Only the first is counted. Both live as long as the head, and
//! go with it, as every member does.

mod score;

use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader, put_bytes};

pub use self::score::Score;
use super::{Head, Member, Members, Presence};
use crate::across::Deadline;
use crate::command::script::{Holding, Overlay};
use crate::command::script::{Left, When, read_when, when_tag};
use crate::error::{Error, Result};
use crate::outcome::{Answer, Failure};
use crate::span::Prefix;

/// What follows the members' prefix in the key that holds a score.
const BY_NAME: u8 = b'm';
/// What follows it in the key that sorts by the score.
const BY_SCORE: u8 = b's';

/// The members of a sorted set under a head.
///
/// ```
/// use oleaph_storage::{Score, Scores};
///
/// let board = Scores::new("rank");
/// assert_eq!(board.scored(b"ann").key(), b"rank\0mann");
/// let first = Score::new(1.0).unwrap();
/// let key = board.ranked(first, b"ann");
/// assert_eq!(board.read_ranked(&key), Some((first, &b"ann"[..])));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scores {
    members: Members,
}

impl Scores {
    /// The sorted set counted in `head`.
    #[must_use]
    pub fn new(head: impl Into<Vec<u8>>) -> Self {
        Self {
            members: Members::new(head),
        }
    }

    /// Its members' keys, both kinds.
    #[must_use]
    pub const fn members(&self) -> &Members {
        &self.members
    }

    /// The member named `name`.
    #[must_use]
    pub fn scored(&self, name: &[u8]) -> Scored {
        Scored {
            member: self.members.member(&[&[BY_NAME], name].concat()),
        }
    }

    /// Where the keys in score order begin.
    #[must_use]
    pub(in crate::command::script) fn ranks(&self) -> Vec<u8> {
        [self.members.prefix(), &[BY_SCORE]].concat()
    }

    /// The first key after every key in score order.
    #[must_use]
    pub(in crate::command::script) fn ranks_end(&self) -> Vec<u8> {
        [self.members.prefix(), &[BY_SCORE.saturating_add(1)]].concat()
    }

    /// The key in score order of the member `name` that scores `score`.
    #[must_use]
    pub fn ranked(&self, score: Score, name: &[u8]) -> Vec<u8> {
        [self.ranks().as_slice(), &score.encode(), name].concat()
    }

    /// The first key in score order of a member whose score is past
    /// `low`: where the keys in score order begin when it is
    /// unbounded.
    #[must_use]
    pub fn start(&self, low: Bound<Score>) -> Vec<u8> {
        match low {
            Bound::Unbounded => self.ranks(),
            Bound::Included(score) => self.ranked(score, &[]),
            Bound::Excluded(score) => self.past(score),
        }
    }

    /// The first key in score order after every member's whose score is
    /// within `high`: the first key after them all when it is unbounded.
    #[must_use]
    pub fn end(&self, high: Bound<Score>) -> Vec<u8> {
        match high {
            Bound::Unbounded => self.ranks_end(),
            Bound::Included(score) => self.past(score),
            Bound::Excluded(score) => self.ranked(score, &[]),
        }
    }

    /// The first key in score order after every member's that scores
    /// `score`: the encodings of scores are consecutive numbers, and the
    /// one after the highest score's, that of infinity, encodes no score.
    fn past(&self, score: Score) -> Vec<u8> {
        let next = u64::from_be_bytes(score.encode()).saturating_add(1);
        [self.ranks().as_slice(), &next.to_be_bytes()].concat()
    }

    /// The score and the name [`Scores::ranked`] made `key` of, or `None`
    /// when it did not.
    #[must_use]
    pub fn read_ranked<'key>(&self, key: &'key [u8]) -> Option<(Score, &'key [u8])> {
        let rest = key.strip_prefix(self.ranks().as_slice())?;
        let (score, name) = rest.split_at_checked(8)?;
        Some((Score::decode(score)?, name))
    }
}

/// One member of [`Scores`]: the key that holds its score.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scored {
    member: Member,
}

impl Scored {
    /// The key that holds its score.
    #[must_use]
    pub fn key(&self) -> &[u8] {
        self.member.key()
    }

    /// Its name.
    #[must_use]
    pub fn name(&self) -> &[u8] {
        self.member.name().get(1..).unwrap_or_default()
    }

    /// The sorted set it is one of.
    #[must_use]
    pub(in crate::command::script) fn scores(&self) -> Scores {
        Scores {
            members: self.member.members().clone(),
        }
    }

    /// The members it is one of.
    #[must_use]
    pub const fn members(&self) -> &Members {
        self.member.members()
    }

    /// The same, of `area`.
    pub(in crate::command::script) fn under(&self, area: &Prefix) -> Self {
        let scores = Scores::new(area.key(self.members().head()));
        scores.scored(self.name())
    }

    /// Appends the head and the name, length prefixed.
    pub(in crate::command::script) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.members().encode(out)?;
        put_bytes(out, self.name()).map_err(Error::too_large)
    }

    /// Reads what [`Scored::encode`] wrote, which must have `key`.
    pub(in crate::command::script) fn decode(
        reader: &mut Reader<'_>,
        key: &[u8],
    ) -> Result<Self, DecodeError> {
        let head = Members::decode(reader)?;
        let scored = Scores { members: head }.scored(reader.bytes()?);
        if scored.key() != key {
            return Err(DecodeError::Invalid);
        }
        Ok(scored)
    }
}

/// Which new scores replace one a member holds, as Redis `ZADD GT` and
/// `LT` choose: a member that holds none takes any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Beat {
    /// Any.
    Any,
    /// Only a higher one.
    Higher,
    /// Only a lower one.
    Lower,
}

impl Beat {
    /// Whether `new` replaces `old`.
    #[must_use]
    pub fn admits(self, old: Option<Score>, new: Score) -> bool {
        match (self, old) {
            (Self::Any, _) | (_, None) => true,
            (Self::Higher, Some(old)) => new > old,
            (Self::Lower, Some(old)) => new < old,
        }
    }
}

/// What an [`Op::Score`](crate::command::script::Op::Score) does to its member.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Mark {
    /// Reads its score: answers it encoded, as [`Score::encode`] does, or
    /// nothing.
    Get,
    /// Gives it `score` when it holds what `when` asks and `beat` admits
    /// the score, as `ZADD` does: answers 1 if it added the member, 2 if
    /// it changed its score, 0 if neither.
    Put {
        /// The score.
        score: Score,
        /// When it writes, by whether the member is there.
        when: When,
        /// Which scores replace the one it holds.
        beat: Beat,
    },
    /// Adds `by` to its score, taken as 0 when it holds none, when it
    /// holds what `when` asks and `beat` admits the sum, as `ZINCRBY` and
    /// `ZADD INCR` do: answers the sum encoded, or nothing if it did not
    /// write.
    Add {
        /// How much to add.
        by: Score,
        /// When it writes, by whether the member is there.
        when: When,
        /// Which scores replace the one it holds.
        beat: Beat,
    },
    /// Removes it: answers 1 if it was there, 0 if not.
    Take,
}

const MARK_GET: u8 = 1;
const MARK_PUT: u8 = 2;
const MARK_ADD: u8 = 3;
const MARK_TAKE: u8 = 4;

const BEAT_ANY: u8 = 1;
const BEAT_HIGHER: u8 = 2;
const BEAT_LOWER: u8 = 3;

impl Mark {
    /// Appends `get 1 | put 2 score when beat | add 3 by when beat | take 4`.
    pub(in crate::command::script) fn encode(self, out: &mut Vec<u8>) -> Result<()> {
        match self {
            Self::Get => out.push(MARK_GET),
            Self::Put { score, when, beat } => put_scored(out, MARK_PUT, score, when, beat)?,
            Self::Add { by, when, beat } => put_scored(out, MARK_ADD, by, when, beat)?,
            Self::Take => out.push(MARK_TAKE),
        }
        Ok(())
    }

    /// Reads what [`Mark::encode`] wrote.
    pub(in crate::command::script) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            MARK_GET => Self::Get,
            MARK_PUT => {
                let (score, when, beat) = read_scored(reader)?;
                Self::Put { score, when, beat }
            }
            MARK_ADD => {
                let (by, when, beat) = read_scored(reader)?;
                Self::Add { by, when, beat }
            }
            MARK_TAKE => Self::Take,
            other => return Err(DecodeError::Tag(other)),
        })
    }

    /// Its answer on a member that scores `old`, and what it leaves the
    /// member scoring: `None` to leave it as it is.
    fn on(self, old: Option<Score>, key: &[u8]) -> Result<(Answer, Marked), Failure> {
        let present = old.map(|_| &[][..]);
        Ok(match self {
            Self::Get => (
                Answer::Value(old.map(|old| old.encode().to_vec())),
                Marked::Untouched,
            ),
            Self::Take => (
                Answer::Integer(i64::from(old.is_some())),
                if old.is_some() {
                    Marked::Removed
                } else {
                    Marked::Untouched
                },
            ),
            Self::Put { score, when, beat } => {
                if !when.admits(present) || !beat.admits(old, score) || old == Some(score) {
                    (Answer::Integer(0), Marked::Untouched)
                } else if old.is_some() {
                    (Answer::Integer(2), Marked::Scoring(score))
                } else {
                    (Answer::Integer(1), Marked::Scoring(score))
                }
            }
            Self::Add { by, when, beat } => {
                if !when.admits(present) {
                    return Ok((Answer::Value(None), Marked::Untouched));
                }
                let zero = Score::new(0.0).ok_or_else(|| Failure::NotANumber(key.to_vec()))?;
                let sum = old
                    .unwrap_or(zero)
                    .plus(by)
                    .ok_or_else(|| Failure::NotANumber(key.to_vec()))?;
                if !beat.admits(old, sum) {
                    return Ok((Answer::Value(None), Marked::Untouched));
                }
                let left = if old == Some(sum) {
                    Marked::Untouched
                } else {
                    Marked::Scoring(sum)
                };
                (Answer::Value(Some(sum.encode().to_vec())), left)
            }
        })
    }
}

/// What a [`Mark`] leaves its member as.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Marked {
    /// As it was.
    Untouched,
    /// Not there.
    Removed,
    /// Scoring this.
    Scoring(Score),
}

/// Appends `tag | score | when | beat`.
fn put_scored(out: &mut Vec<u8>, tag: u8, score: Score, when: When, beat: Beat) -> Result<()> {
    out.push(tag);
    put_bytes(out, &score.encode()).map_err(Error::too_large)?;
    out.push(when_tag(when));
    out.push(match beat {
        Beat::Any => BEAT_ANY,
        Beat::Higher => BEAT_HIGHER,
        Beat::Lower => BEAT_LOWER,
    });
    Ok(())
}

/// Reads what [`put_scored`] wrote past its tag.
fn read_scored(reader: &mut Reader<'_>) -> Result<(Score, When, Beat), DecodeError> {
    let score = Score::decode(reader.bytes()?).ok_or(DecodeError::Invalid)?;
    let when = read_when(reader)?;
    let beat = match reader.read::<u8>()? {
        BEAT_ANY => Beat::Any,
        BEAT_HIGHER => Beat::Higher,
        BEAT_LOWER => Beat::Lower,
        other => return Err(DecodeError::Tag(other)),
    };
    Ok((score, when, beat))
}

/// Runs `mark` on `scored` at `now`, as [`Op::Score`](crate::command::script::Op::Score)
/// does.
pub(in crate::command::script) fn ran<H: Holding + ?Sized>(
    scored: &Scored,
    mark: Mark,
    keys: &mut Overlay<'_, H>,
    now: Deadline,
) -> Result<Result<Answer, Failure>, H::Error> {
    let members = scored.members();
    let head = match Head::of(members.head(), keys.held(members.head())?.as_ref(), now) {
        Ok(head) => head,
        Err(failure) => return Ok(Err(failure)),
    };
    let kept = match head {
        Head::Alive(..) => keys.held(scored.key())?,
        Head::Gone => None,
    };
    let old = match kept.map(|(value, _)| Score::decode(&value)) {
        None => None,
        Some(Some(old)) => Some(old),
        Some(None) => return Ok(Err(Failure::NotANumber(scored.key().to_vec()))),
    };
    let (answer, new) = match mark.on(old, scored.key()) {
        Ok(marked) => marked,
        Err(failure) => return Ok(Err(failure)),
    };
    let lifetime = head.lifetime();
    let left = match new {
        Marked::Untouched => Left::Untouched,
        Marked::Removed => Left::Removed,
        Marked::Scoring(new) => Left::Set(new.encode().to_vec(), lifetime),
    };
    let was = if old.is_some() {
        Presence::Here
    } else {
        Presence::Missing
    };
    let after = match head.after(was, &left, members.head()) {
        Ok(after) => after,
        Err(failure) => return Ok(Err(failure)),
    };
    if let Some(after) = after {
        if head == Head::Gone {
            // What members of a head that is not there left behind.
            keys.clear(&members.range())?;
        }
        let set = scored.scores();
        if let Some(old) = old {
            keys.leave(&set.ranked(old, scored.name()), Left::Removed);
        }
        if let Marked::Scoring(new) = new {
            keys.leave(
                &set.ranked(new, scored.name()),
                Left::Set(Vec::new(), lifetime),
            );
        }
        keys.leave(scored.key(), left);
        keys.leave(members.head(), after);
    }
    Ok(Ok(answer))
}
