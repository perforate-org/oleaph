//! Reads of a sorted set ([`Scores`]) by rank and by score: a window of
//! its members in score order, how many score within bounds, and where
//! one member stands. A crash fault tolerant shard's leader counts the
//! keys in score order down its tree, so each read takes a few steps
//! however far down the set it reaches.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::io;
use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_storage::{Keys, Members, Score, Scores, View};

/// Where a member stands in a window's order: counted from its first
/// member, or back from its last, as Redis counts a negative index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Place {
    /// This many after the first: 0 is the first.
    Ahead(u64),
    /// This many before the last: 0 is the last.
    Behind(u64),
}

/// The order a window reads in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Order {
    /// The lowest score first, as `ZRANGE`.
    Rising,
    /// The highest score first, as `ZRANGE REV`.
    Falling,
}

/// What a [`Ranking`] asks of its set.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Ask {
    /// The members that score within `low` and `high`, in `order`, from
    /// the one at `first` to the one at `last` among them: `ZRANGE`.
    /// Places past the members are cut off, as Redis cuts them.
    Window {
        /// The lowest score.
        low: Bound<Score>,
        /// The highest score.
        high: Bound<Score>,
        /// The first member to read.
        first: Place,
        /// The last member to read.
        last: Place,
        /// The order to count and read in.
        order: Order,
    },
    /// How many members score within `low` and `high`: `ZCOUNT`.
    Count {
        /// The lowest score.
        low: Bound<Score>,
        /// The highest score.
        high: Bound<Score>,
    },
    /// The score and rank of the member of this name: `ZRANK`.
    Rank(Vec<u8>),
}

/// A read of a sorted set, which answers [`Ranked`]: of the set as it was
/// at one version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ranking {
    set: Scores,
    ask: Ask,
    refused: Vec<Vec<u8>>,
}

/// What a [`Ranking`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Ranked {
    /// A key it refuses holds a value: the name holds something other
    /// than a sorted set.
    Refused(Vec<u8>),
    /// The members of a window, each name and score, in its order.
    Window(Vec<(Vec<u8>, Score)>),
    /// How many members score within the bounds.
    Count(u64),
    /// Where the member stands, if the set has it.
    Rank(Option<Standing>),
}

/// Where a member stands in its set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Standing {
    score: Score,
    rank: u64,
    count: u64,
}

impl Standing {
    /// Its score.
    #[must_use]
    pub const fn score(self) -> Score {
        self.score
    }

    /// How many members come before it in score order: its rank, from 0.
    #[must_use]
    pub const fn rank(self) -> u64 {
        self.rank
    }

    /// How many members come after it: its rank from the highest score.
    #[must_use]
    pub const fn rank_falling(self) -> u64 {
        self.count.saturating_sub(self.rank).saturating_sub(1)
    }
}

/// The most members a window reads: a reply must fit in one message.
pub const MOST_RANKED: u64 = 1 << 16;

impl Ranking {
    /// `ask` of `set`.
    #[must_use]
    pub const fn new(set: Scores, ask: Ask) -> Self {
        Self {
            set,
            ask,
            refused: Vec::new(),
        }
    }

    /// Refuses to read the set while any of `keys` holds a value: they
    /// say its name holds something else.
    #[must_use]
    pub fn refusing(mut self, keys: impl IntoIterator<Item = Vec<u8>>) -> Self {
        self.refused.extend(keys);
        self
    }

    /// The key it is routed by: the set's head.
    #[must_use]
    pub fn key(&self) -> &[u8] {
        self.set.members().head()
    }

    /// The keys it reads, from first to past the last: the set's, and those
    /// it refuses.
    #[must_use]
    pub fn span(&self) -> (Vec<u8>, Vec<u8>) {
        spanning(self.set.members(), &self.refused)
    }

    /// What it finds in `source`.
    ///
    /// # Errors
    ///
    /// When `source` cannot be read.
    pub fn read<S: Sorted>(&self, source: &S) -> Result<Ranked, S::Error> {
        if let Some(key) = held_of(source, &self.refused)? {
            return Ok(Ranked::Refused(key));
        }
        let count = source
            .value(self.set.members().head())?
            .as_deref()
            .and_then(oleaph_storage::integer)
            .and_then(|count| u64::try_from(count).ok());
        Ok(match &self.ask {
            Ask::Window {
                low,
                high,
                first,
                last,
                order,
            } => {
                let Some(_) = count else {
                    return Ok(Ranked::Window(Vec::new()));
                };
                let (start, end) = (self.set.start(*low), self.set.end(*high));
                let within = source.count(&start, &end)?;
                let Some((from, to)) = window(within, *first, *last, *order) else {
                    return Ok(Ranked::Window(Vec::new()));
                };
                let Some(found) = source.nth(&start, &end, from)? else {
                    return Ok(Ranked::Window(Vec::new()));
                };
                let take = to.saturating_sub(from).saturating_add(1).min(MOST_RANKED);
                let mut members: Vec<_> = source
                    .keys(&found, &end, take)?
                    .iter()
                    .filter_map(|key| self.set.read_ranked(key))
                    .map(|(score, name)| (name.to_vec(), score))
                    .collect();
                if *order == Order::Falling {
                    members.reverse();
                }
                Ranked::Window(members)
            }
            Ask::Count { low, high } => match count {
                None => Ranked::Count(0),
                Some(_) => {
                    Ranked::Count(source.count(&self.set.start(*low), &self.set.end(*high))?)
                }
            },
            Ask::Rank(name) => {
                let Some(count) = count else {
                    return Ok(Ranked::Rank(None));
                };
                let held = source.value(self.set.scored(name).key())?;
                let Some(score) = held.as_deref().and_then(Score::decode) else {
                    return Ok(Ranked::Rank(None));
                };
                let lowest = self.set.start(Bound::Unbounded);
                let rank = source.count(&lowest, &self.set.ranked(score, name))?;
                Ranked::Rank(Some(Standing { score, rank, count }))
            }
        })
    }

    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_bytes(out, self.set.members().head())?;
        put_count(out, self.refused.len())?;
        self.refused
            .iter()
            .try_for_each(|key| put_bytes(out, key))?;
        match &self.ask {
            Ask::Window {
                low,
                high,
                first,
                last,
                order,
            } => {
                out.push(ASK_WINDOW);
                put_bound(out, *low);
                put_bound(out, *high);
                put_place(out, *first);
                put_place(out, *last);
                out.push(match order {
                    Order::Rising => RISING,
                    Order::Falling => FALLING,
                });
            }
            Ask::Count { low, high } => {
                out.push(ASK_COUNT);
                put_bound(out, *low);
                put_bound(out, *high);
            }
            Ask::Rank(name) => {
                out.push(ASK_RANK);
                put_bytes(out, name)?;
            }
        }
        Ok(())
    }

    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let set = Scores::new(reader.bytes()?);
        let mut refused = Vec::new();
        for _ in 0..read_count(reader)? {
            refused.push(reader.bytes()?.to_vec());
        }
        let ask = match reader.read::<u8>()? {
            ASK_WINDOW => Ask::Window {
                low: read_bound(reader)?,
                high: read_bound(reader)?,
                first: read_place(reader)?,
                last: read_place(reader)?,
                order: match reader.read::<u8>()? {
                    RISING => Order::Rising,
                    FALLING => Order::Falling,
                    other => return Err(DecodeError::Tag(other)),
                },
            },
            ASK_COUNT => Ask::Count {
                low: read_bound(reader)?,
                high: read_bound(reader)?,
            },
            ASK_RANK => Ask::Rank(reader.bytes()?.to_vec()),
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self { set, ask, refused })
    }
}

impl Ranked {
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Refused(key) => {
                out.push(RANKED_REFUSED);
                put_bytes(out, key)?;
            }
            Self::Window(members) => {
                out.push(RANKED_WINDOW);
                put_count(out, members.len())?;
                for (name, score) in members {
                    put_bytes(out, name)?;
                    out.extend_from_slice(&score.encode());
                }
            }
            Self::Count(count) => {
                out.push(RANKED_COUNT);
                out.extend_from_slice(&count.to_le_bytes());
            }
            Self::Rank(None) => out.push(RANKED_UNRANKED),
            Self::Rank(Some(standing)) => {
                out.push(RANKED_RANK);
                out.extend_from_slice(&standing.score.encode());
                out.extend_from_slice(&standing.rank.to_le_bytes());
                out.extend_from_slice(&standing.count.to_le_bytes());
            }
        }
        Ok(())
    }

    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            RANKED_REFUSED => Self::Refused(reader.bytes()?.to_vec()),
            RANKED_WINDOW => {
                let mut members = Vec::new();
                for _ in 0..read_count(reader)? {
                    let name = reader.bytes()?.to_vec();
                    members.push((name, read_score(reader)?));
                }
                Self::Window(members)
            }
            RANKED_COUNT => Self::Count(reader.read()?),
            RANKED_UNRANKED => Self::Rank(None),
            RANKED_RANK => Self::Rank(Some(Standing {
                score: read_score(reader)?,
                rank: reader.read()?,
                count: reader.read()?,
            })),
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

/// Keys a [`Ranking`] reads, as they stood at one version.
pub trait Sorted {
    /// Why it cannot be read.
    type Error;

    /// The value `key` holds.
    ///
    /// # Errors
    ///
    /// When it cannot be read.
    fn value(&self, key: &[u8]) -> Result<Option<Vec<u8>>, Self::Error>;

    /// How many keys from `start` to before `end` hold a value.
    ///
    /// # Errors
    ///
    /// When it cannot be read.
    fn count(&self, start: &[u8], end: &[u8]) -> Result<u64, Self::Error>;

    /// The key `index` after the first from `start` to before `end` that
    /// holds a value.
    ///
    /// # Errors
    ///
    /// When it cannot be read.
    fn nth(&self, start: &[u8], end: &[u8], index: u64) -> Result<Option<Vec<u8>>, Self::Error>;

    /// The first `take` keys from `start` to before `end` that hold a
    /// value.
    ///
    /// # Errors
    ///
    /// When it cannot be read.
    fn keys(&self, start: &[u8], end: &[u8], take: u64) -> Result<Vec<Vec<u8>>, Self::Error>;
}

/// A state as of one version: the keys in score order hold values that
/// live as long as their set's head, so counting what is stored counts
/// what lives while the head does.
impl<M: Keys> Sorted for View<'_, M> {
    type Error = M::Error;

    fn value(&self, key: &[u8]) -> Result<Option<Vec<u8>>, M::Error> {
        Ok(self.get(key)?.map(|value| value.to_vec()))
    }

    fn count(&self, start: &[u8], end: &[u8]) -> Result<u64, M::Error> {
        let (start, end) = between(start, end);
        self.count_stored(start, end)
    }

    fn nth(&self, start: &[u8], end: &[u8], index: u64) -> Result<Option<Vec<u8>>, M::Error> {
        let (start, end) = between(start, end);
        let found = self.nth_stored(start, end, index)?;
        Ok(found.map(|key| key.to_vec()))
    }

    fn keys(&self, start: &[u8], end: &[u8], take: u64) -> Result<Vec<Vec<u8>>, M::Error> {
        let take = usize::try_from(take).unwrap_or(usize::MAX);
        let (start, end) = between(start, end);
        self.range(start, end)
            .take(take)
            .map(|entry| entry.map(|(key, _)| key.to_vec()))
            .collect()
    }
}

/// Entries read whole, as a Byzantine fault tolerant shard's members
/// agree on them: counted one by one.
impl Sorted for BTreeMap<Vec<u8>, Vec<u8>> {
    type Error = Infallible;

    fn value(&self, key: &[u8]) -> Result<Option<Vec<u8>>, Infallible> {
        Ok(self.get(key).cloned())
    }

    fn count(&self, start: &[u8], end: &[u8]) -> Result<u64, Infallible> {
        let found = self.range::<[u8], _>(between(start, end)).count();
        Ok(u64::try_from(found).unwrap_or(u64::MAX))
    }

    fn nth(&self, start: &[u8], end: &[u8], index: u64) -> Result<Option<Vec<u8>>, Infallible> {
        let index = usize::try_from(index).unwrap_or(usize::MAX);
        Ok(self
            .range::<[u8], _>(between(start, end))
            .nth(index)
            .map(|(key, _)| key.clone()))
    }

    fn keys(&self, start: &[u8], end: &[u8], take: u64) -> Result<Vec<Vec<u8>>, Infallible> {
        let take = usize::try_from(take).unwrap_or(usize::MAX);
        Ok(self
            .range::<[u8], _>(between(start, end))
            .take(take)
            .map(|(key, _)| key.clone())
            .collect())
    }
}

/// The keys a read of `members` reads, from first to past the last: the
/// members', and the `refused` keys that say its name holds something
/// else.
pub(super) fn spanning(members: &Members, refused: &[Vec<u8>]) -> (Vec<u8>, Vec<u8>) {
    let start = refused
        .iter()
        .map(Vec::as_slice)
        .fold(members.head(), |least, key| least.min(key));
    let end = refused
        .iter()
        .map(|key| [key.as_slice(), &[0]].concat())
        .fold(members.end(), Ord::max);
    (start.to_vec(), end)
}

/// The first of `refused` that holds a value in `source`.
pub(super) fn held_of<S: Sorted>(
    source: &S,
    refused: &[Vec<u8>],
) -> Result<Option<Vec<u8>>, S::Error> {
    for key in refused {
        if source.value(key)?.is_some() {
            return Ok(Some(key.clone()));
        }
    }
    Ok(None)
}

/// From `start` to before `end`, or nothing when `end` comes first.
fn between<'a>(start: &'a [u8], end: &'a [u8]) -> (Bound<&'a [u8]>, Bound<&'a [u8]>) {
    let end = end.max(start);
    (Bound::Included(start), Bound::Excluded(end))
}

/// The members from `first` to `last` among `count` in `order`, as
/// indexes from the lowest score: `None` when there are none.
pub(super) fn window(count: u64, first: Place, last: Place, order: Order) -> Option<(u64, u64)> {
    let top = count.checked_sub(1)?;
    let from = match first {
        Place::Ahead(ahead) => ahead,
        Place::Behind(behind) => top.saturating_sub(behind),
    };
    let to = match last {
        Place::Ahead(ahead) => ahead.min(top),
        Place::Behind(behind) => top.checked_sub(behind)?,
    };
    if from > to {
        return None;
    }
    Some(match order {
        Order::Rising => (from, to),
        Order::Falling => (top.checked_sub(to)?, top.checked_sub(from)?),
    })
}

const ASK_WINDOW: u8 = 1;
const ASK_COUNT: u8 = 2;
const ASK_RANK: u8 = 3;

const RISING: u8 = 1;
const FALLING: u8 = 2;

const AHEAD: u8 = 1;
const BEHIND: u8 = 2;

const UNBOUNDED: u8 = 0;
const INCLUDED: u8 = 1;
const EXCLUDED: u8 = 2;

const RANKED_REFUSED: u8 = 1;
const RANKED_WINDOW: u8 = 2;
const RANKED_COUNT: u8 = 3;
const RANKED_UNRANKED: u8 = 4;
const RANKED_RANK: u8 = 5;

pub(super) fn put_count(out: &mut Vec<u8>, count: usize) -> io::Result<()> {
    let count = u32::try_from(count).map_err(io::Error::other)?;
    out.extend_from_slice(&count.to_le_bytes());
    Ok(())
}

pub(super) fn read_count(reader: &mut Reader<'_>) -> Result<u32, DecodeError> {
    reader.read::<u32>()
}

fn put_bound(out: &mut Vec<u8>, bound: Bound<Score>) {
    let (tag, score) = match bound {
        Bound::Unbounded => (UNBOUNDED, None),
        Bound::Included(score) => (INCLUDED, Some(score)),
        Bound::Excluded(score) => (EXCLUDED, Some(score)),
    };
    out.push(tag);
    if let Some(score) = score {
        out.extend_from_slice(&score.encode());
    }
}

fn read_bound(reader: &mut Reader<'_>) -> Result<Bound<Score>, DecodeError> {
    Ok(match reader.read::<u8>()? {
        UNBOUNDED => Bound::Unbounded,
        INCLUDED => Bound::Included(read_score(reader)?),
        EXCLUDED => Bound::Excluded(read_score(reader)?),
        other => return Err(DecodeError::Tag(other)),
    })
}

pub(super) fn put_place(out: &mut Vec<u8>, place: Place) {
    let (tag, at) = match place {
        Place::Ahead(at) => (AHEAD, at),
        Place::Behind(at) => (BEHIND, at),
    };
    out.push(tag);
    out.extend_from_slice(&at.to_le_bytes());
}

pub(super) fn read_place(reader: &mut Reader<'_>) -> Result<Place, DecodeError> {
    Ok(match reader.read::<u8>()? {
        AHEAD => Place::Ahead(reader.read()?),
        BEHIND => Place::Behind(reader.read()?),
        other => return Err(DecodeError::Tag(other)),
    })
}

fn read_score(reader: &mut Reader<'_>) -> Result<Score, DecodeError> {
    let bytes: [u8; 8] = reader.read::<u64>()?.to_le_bytes();
    Score::decode(&bytes).ok_or(DecodeError::Invalid)
}

#[cfg(test)]
mod tests;
