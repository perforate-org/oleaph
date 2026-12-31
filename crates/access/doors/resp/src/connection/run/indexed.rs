//! Commands that read a list's values by index: `LINDEX`, `LRANGE` and
//! `LPOS`. Each read takes a window of at most [`MOST_RANKED`] values, of
//! the list as it was at one version, so a longer answer is read a window
//! at a time, each at the newest version.

use oleaph_client::{Indexed, Indexing, MOST_RANKED, Place};

use super::fetch::Fetch;
use crate::command::{Many, Seek};
use crate::keyspace::Keyspace;
use crate::part::{self, Kind};
use crate::refusal::Refusal;
use crate::reply::Reply;

/// `LINDEX` and `LRANGE`: the values of the list `name` names in
/// the keys, from index `first` to `last`, counted back from the end
/// when negative.
pub(super) async fn index<K: Keyspace>(
    fetch: &mut Fetch<'_, K>,
    name: &[u8],
    (first, last): (i64, i64),
    many: Many,
) -> Result<Reply, Refusal> {
    let (length, mut values) = window(fetch, name, place(first), place(last)).await?;
    if let Some((from, to)) = bounds(first, last, length) {
        while let Some(next) = unread(from, values.len(), to) {
            let (_, more) = window(fetch, name, Place::Ahead(next), Place::Ahead(to)).await?;
            if more.is_empty() {
                break;
            }
            values.extend(more);
        }
    }
    let mut values = values.into_iter().map(Reply::Bulk);
    Ok(match many {
        Many::One => values.next().unwrap_or(Reply::Nil),
        Many::Many => Reply::Array(values.collect()),
    })
}

/// `LPOS`: where the list `name` names holds `value`, from
/// the front or, for a negative rank, from the back.
pub(super) async fn seek<K: Keyspace>(
    fetch: &mut Fetch<'_, K>,
    name: &[u8],
    value: &[u8],
    seek: Seek,
) -> Result<Reply, Refusal> {
    let mut found = Found::new(value, seek);
    let mut looked = 0_u64;
    let before = fetch.held();
    loop {
        // It keeps none of the values it looked at.
        fetch.back_to(before);
        let (first, last) = ahead(looked, found.toward);
        let (length, values) = window(fetch, name, first, last).await?;
        let taken = u64::try_from(values.len()).unwrap_or(u64::MAX);
        if found.look_through(&values, Seen { looked, length }) == Flow::Done {
            return Ok(found.reply());
        }
        looked = looked.saturating_add(taken);
        if taken == 0 || looked >= length {
            return Ok(found.reply());
        }
    }
}

/// The length of the list `name` names, and its values
/// from `first` to `last`, at most [`MOST_RANKED`] of them.
async fn window<K: Keyspace>(
    fetch: &mut Fetch<'_, K>,
    name: &[u8],
    first: Place,
    last: Place,
) -> Result<(u64, Vec<Vec<u8>>), Refusal> {
    let others = part::others(name, Kind::List);
    let indexing = Indexing::new(part::list(name), first, last).refusing(others);
    match fetch.index(&indexing).await? {
        Indexed::Window { length, values } => Ok((length, values)),
        Indexed::Refused(_) | _ => Err(Refusal::WrongType),
    }
}

/// The window a search reads next, having looked at `looked` values: from
/// the front, `toward` the back, or from the back.
const fn ahead(looked: u64, toward: Toward) -> (Place, Place) {
    let further = looked.saturating_add(MOST_RANKED.saturating_sub(1));
    match toward {
        Toward::Back => (Place::Ahead(looked), Place::Ahead(further)),
        Toward::Front => (Place::Behind(further), Place::Behind(looked)),
    }
}

/// Where a window of a read from `from` to `to` starts, having read
/// `read` values: `None` when the read is whole.
fn unread(from: u64, read: usize, to: u64) -> Option<u64> {
    let next = from.saturating_add(u64::try_from(read).ok()?);
    (next <= to).then_some(next)
}

/// The place a Redis index names: counted from the front, or back from
/// the end when negative.
const fn place(index: i64) -> Place {
    if index >= 0 {
        Place::Ahead(index.unsigned_abs())
    } else {
        Place::Behind(index.unsigned_abs().saturating_sub(1))
    }
}

/// The indexes from the front that `first` and `last` name in a list of
/// `length`: `None` when they name no value.
fn bounds(first: i64, last: i64, length: u64) -> Option<(u64, u64)> {
    let top = length.checked_sub(1)?;
    let from = |index: i64| {
        if index >= 0 {
            Some(index.unsigned_abs())
        } else {
            length.checked_sub(index.unsigned_abs())
        }
    };
    let start = from(first).unwrap_or(0);
    let end = from(last)?.min(top);
    (start <= end).then_some((start, end))
}

/// Whether a search goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flow {
    /// It looks further.
    Further,
    /// It has what it needs.
    Done,
}

/// Which way a search looks through a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Toward {
    /// From the front toward the back: a positive rank.
    Back,
    /// From the back toward the front: a negative rank.
    Front,
}

/// How far a search had looked before a window, in a list of `length`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Seen {
    looked: u64,
    length: u64,
}

/// What `LPOS` has found so far.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Found<'a> {
    /// The value it looks for.
    value: &'a [u8],
    /// Which way it looks.
    toward: Toward,
    /// The matches it passes over before those it answers.
    skip: u64,
    /// How many matches it answers, all when `None`.
    want: Option<u64>,
    /// One answered as a value, or an array.
    many: Many,
    /// How many more values it may look at, all when `None`.
    left: Option<u64>,
    /// The indexes it answers.
    hits: Vec<u64>,
}

impl<'a> Found<'a> {
    fn new(value: &'a [u8], seek: Seek) -> Self {
        let (want, many) = match seek.count {
            None => (Some(1), Many::One),
            Some(0) => (None, Many::Many),
            Some(count) => (Some(count), Many::Many),
        };
        Self {
            value,
            // A rank is never 0.
            toward: if seek.rank.is_positive() {
                Toward::Back
            } else {
                Toward::Front
            },
            skip: seek.rank.unsigned_abs().saturating_sub(1),
            want,
            many,
            left: (seek.most > 0).then_some(seek.most),
            hits: Vec::new(),
        }
    }

    /// Looks through a window of `values`, in list order, read after
    /// what `seen` tells.
    fn look_through(&mut self, values: &[Vec<u8>], seen: Seen) -> Flow {
        let toward = self.toward;
        let index = |step: u64| {
            let passed = seen.looked.saturating_add(step);
            match toward {
                Toward::Back => passed,
                Toward::Front => seen.length.saturating_sub(1).saturating_sub(passed),
            }
        };
        // A window from the back is looked through from its last value.
        let ordered: Vec<&Vec<u8>> = match self.toward {
            Toward::Back => values.iter().collect(),
            Toward::Front => values.iter().rev().collect(),
        };
        for (step, held) in (0_u64..).zip(ordered) {
            if self.look(index(step), held) == Flow::Done {
                return Flow::Done;
            }
        }
        Flow::Further
    }

    /// Looks at `held`, the value at `index`.
    fn look(&mut self, index: u64, held: &[u8]) -> Flow {
        if self.left == Some(0) {
            return Flow::Done;
        }
        self.left = self.left.map(|left| left.saturating_sub(1));
        if held == self.value {
            match self.skip.checked_sub(1) {
                Some(skip) => self.skip = skip,
                None => self.hits.push(index),
            }
        }
        let enough = self
            .want
            .is_some_and(|want| u64::try_from(self.hits.len()).unwrap_or(u64::MAX) >= want);
        if enough || self.left == Some(0) {
            Flow::Done
        } else {
            Flow::Further
        }
    }

    /// What `LPOS` replies of what it found.
    fn reply(self) -> Reply {
        let mut hits = self
            .hits
            .into_iter()
            .map(|index| Reply::Integer(i64::try_from(index).unwrap_or(i64::MAX)));
        match self.many {
            Many::One => hits.next().unwrap_or(Reply::Nil),
            Many::Many => Reply::Array(hits.collect()),
        }
    }
}

#[cfg(test)]
mod tests;
