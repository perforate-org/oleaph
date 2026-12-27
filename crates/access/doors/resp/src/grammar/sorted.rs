//! Reading the commands on sorted sets.

use std::ops::Bound;

use super::{Words, integer, is};
use crate::command::{
    Ask, Beat, Command, Many, Order, Place, Reading, Score, Shown, Sorted, Tally, When,
};
use crate::refusal::Refusal;

/// The score `word` spells, as Redis reads one: a float, or `inf`,
/// `+inf` and `-inf`; never NaN.
fn score(word: &[u8]) -> Result<Score, Refusal> {
    std::str::from_utf8(word)
        .ok()
        .and_then(|text| text.parse::<f64>().ok())
        .and_then(Score::new)
        .ok_or(Refusal::NotFloat)
}

/// The bound on scores `word` spells: a score, kept out when `(` comes
/// before it.
fn bound(word: &[u8]) -> Result<Bound<Score>, Refusal> {
    let included: (_, fn(Score) -> Bound<Score>) = (word, Bound::Included);
    let (spelled, kept) = word
        .strip_prefix(b"(")
        .map_or(included, |rest| (rest, Bound::Excluded));
    score(spelled).map(kept).map_err(|_| Refusal::NotFloatBound)
}

/// The place an index names, a negative one counted back from the end.
fn place(index: i64) -> Place {
    // -1 is the last: !index is -index - 1, and not negative.
    u64::try_from(index).map_or_else(
        |_| Place::Behind(u64::try_from(!index).unwrap_or(u64::MAX)),
        Place::Ahead,
    )
}

/// `given`, where `was` was given before: refused as `refused` when it
/// was another than `none` or `given`.
fn one_of<T: PartialEq>(was: &T, given: T, none: &T, refused: &'static str) -> Result<T, Refusal> {
    if was == none || *was == given {
        Ok(given)
    } else {
        Err(Refusal::Exclusive(refused))
    }
}

/// What `ZADD` takes before its pairs.
#[derive(Clone, Copy)]
struct Flags {
    when: When,
    beat: Beat,
    tally: Tally,
    by: Adding,
}

/// Whether `ZADD` puts scores or adds to them.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Adding {
    /// It puts them.
    Put,
    /// It adds to one: `INCR`.
    Incr,
}

impl Flags {
    /// The flags with `word` given too, or `None` when it names none.
    fn with(mut self, word: &[u8]) -> Result<Option<Self>, Refusal> {
        const NX: &str = "XX and NX";
        const GT: &str = "GT, LT, and/or NX";
        if is(word, "nx") {
            self.when = one_of(&self.when, When::Absent, &When::Always, NX)?;
        } else if is(word, "xx") {
            self.when = one_of(&self.when, When::Present, &When::Always, NX)?;
        } else if is(word, "gt") {
            self.beat = one_of(&self.beat, Beat::Higher, &Beat::Any, GT)?;
        } else if is(word, "lt") {
            self.beat = one_of(&self.beat, Beat::Lower, &Beat::Any, GT)?;
        } else if is(word, "ch") {
            self.tally = Tally::Changed;
        } else if is(word, "incr") {
            self.by = Adding::Incr;
        } else {
            return Ok(None);
        }
        if self.when == When::Absent && self.beat != Beat::Any {
            return Err(Refusal::Exclusive(GT));
        }
        Ok(Some(self))
    }
}

/// `ZADD key [NX | XX] [GT | LT] [CH] [INCR] score member ...`.
pub(super) fn add(mut words: Words) -> Result<Command, Refusal> {
    let name = words.name;
    let key = words.next()?;
    let mut flags = Flags {
        when: When::Always,
        beat: Beat::Any,
        tally: Tally::Added,
        by: Adding::Put,
    };
    let mut rest = words.words.peekable();
    while let Some(word) = rest.peek() {
        let Some(with) = flags.with(word)? else {
            break;
        };
        flags = with;
        drop(rest.next());
    }
    let mut pairs = Vec::new();
    while let Some(word) = rest.next() {
        let member = rest.next().ok_or(Refusal::Syntax)?;
        pairs.push((score(&word)?, member));
    }
    let Flags {
        when,
        beat,
        tally,
        by,
    } = flags;
    Ok(Command::Sorted(match (by, pairs.as_slice()) {
        (_, []) => return Err(Refusal::Arity(name)),
        (Adding::Incr, [(by, member)]) => Sorted::Incr {
            key,
            member: member.clone(),
            by: *by,
            when,
            beat,
        },
        (Adding::Incr, _) => return Err(Refusal::IncrPair),
        (Adding::Put, _) => Sorted::Add {
            key,
            pairs,
            when,
            beat,
            tally,
        },
    }))
}

/// `ZINCRBY key by member`.
pub(super) fn incr_by(mut words: Words) -> Result<Command, Refusal> {
    let key = words.next()?;
    let by = score(&words.next()?)?;
    let member = words.last()?;
    Ok(Command::Sorted(Sorted::Incr {
        key,
        member,
        by,
        when: When::Always,
        beat: Beat::Any,
    }))
}

/// `ZREM key member ...`.
pub(super) fn rem(mut words: Words) -> Result<Command, Refusal> {
    let key = words.next()?;
    let members = words.rest()?;
    Ok(Command::Sorted(Sorted::Rem { key, members }))
}

/// `ZSCORE key member` and `ZMSCORE key member ...`.
pub(super) fn scores(mut words: Words, many: Many) -> Result<Command, Refusal> {
    let key = words.next()?;
    let members = match many {
        Many::One => vec![words.last()?],
        Many::Many => words.rest()?,
    };
    Ok(Command::Sorted(Sorted::Scores { key, members, many }))
}

/// `ZRANK key member [WITHSCORE]` and `ZREVRANK`.
pub(super) fn rank(mut words: Words, order: Order) -> Result<Command, Refusal> {
    let key = words.next()?;
    let member = words.next()?;
    let shown = match words.words.next() {
        None => Shown::Names,
        Some(word) if is(&word, "withscore") => Shown::Scores,
        Some(_) => return Err(Refusal::Syntax),
    };
    words.end()?;
    Ok(Command::Sorted(Sorted::Read {
        key,
        ask: Ask::Rank(member),
        reading: Reading::Rank(order, shown),
    }))
}

/// `ZCOUNT key min max`.
pub(super) fn count(mut words: Words) -> Result<Command, Refusal> {
    let key = words.next()?;
    let low = bound(&words.next()?)?;
    let high = bound(&words.last()?)?;
    Ok(Command::Sorted(Sorted::Read {
        key,
        ask: Ask::Count { low, high },
        reading: Reading::Count,
    }))
}

/// What a range of a sorted set is counted by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum By {
    /// Rank: its start and stop are indexes.
    Rank,
    /// Score: its start and stop are bounds on scores.
    Score,
}

/// The options a range takes after its start and stop.
struct Ranged {
    by: By,
    order: Order,
    limit: Option<(i64, i64)>,
    shown: Shown,
}

/// `ZRANGE key start stop [BYSCORE] [REV] [LIMIT offset count]
/// [WITHSCORES]`; and, with `by` and `order` given, `ZREVRANGE`,
/// `ZRANGEBYSCORE` and `ZREVRANGEBYSCORE`, which take only `WITHSCORES`
/// and, by score, `LIMIT`.
pub(super) fn range(mut words: Words, given: Option<(By, Order)>) -> Result<Command, Refusal> {
    let key = words.next()?;
    let start = words.next()?;
    let stop = words.next()?;
    let (by, order) = given.unwrap_or((By::Rank, Order::Ascending));
    let mut ranged = Ranged {
        by,
        order,
        limit: None,
        shown: Shown::Names,
    };
    while let Some(word) = words.words.next() {
        if is(&word, "withscores") {
            ranged.shown = Shown::Scores;
        } else if is(&word, "limit") && (given.is_none() || by == By::Score) {
            let offset = integer(&words.next().map_err(|_| Refusal::Syntax)?)?;
            let count = integer(&words.next().map_err(|_| Refusal::Syntax)?)?;
            ranged.limit = Some((offset, count));
        } else if is(&word, "byscore") && given.is_none() {
            ranged.by = By::Score;
        } else if is(&word, "rev") && given.is_none() {
            ranged.order = Order::Descending;
        } else {
            return Err(Refusal::Syntax);
        }
    }
    let ask = window(&start, &stop, &ranged)?;
    Ok(Command::Sorted(Sorted::Read {
        key,
        ask,
        reading: Reading::Window(ranged.shown),
    }))
}

/// The window from `start` to `stop` that `ranged` asks for.
fn window(start: &[u8], stop: &[u8], ranged: &Ranged) -> Result<Ask, Refusal> {
    let order = ranged.order;
    match (ranged.by, ranged.limit) {
        (By::Rank, Some(_)) => Err(Refusal::Syntax),
        (By::Rank, None) => Ok(Ask::Window {
            low: Bound::Unbounded,
            high: Bound::Unbounded,
            first: place(integer(start)?),
            last: place(integer(stop)?),
            order,
        }),
        (By::Score, limit) => {
            // In falling order, the start is the highest score.
            let (from, to) = (bound(start)?, bound(stop)?);
            let (low, high) = match order {
                Order::Descending => (to, from),
                Order::Ascending => (from, to),
            };
            let (first, last) = limited(limit);
            Ok(Ask::Window {
                low,
                high,
                first,
                last,
                order,
            })
        }
    }
}

/// The first and last places `LIMIT offset count` keeps: all when there
/// is none, all after the offset for a negative count, and none for a
/// negative offset or no count.
fn limited(limit: Option<(i64, i64)>) -> (Place, Place) {
    const NONE: (Place, Place) = (Place::Ahead(1), Place::Ahead(0));
    let Some((offset, count)) = limit else {
        return (Place::Ahead(0), Place::Behind(0));
    };
    let Ok(offset) = u64::try_from(offset) else {
        return NONE;
    };
    match u64::try_from(count) {
        Err(_) => (Place::Ahead(offset), Place::Behind(0)),
        Ok(0) => NONE,
        Ok(count) => (
            Place::Ahead(offset),
            Place::Ahead(offset.saturating_add(count.saturating_sub(1))),
        ),
    }
}

#[cfg(test)]
mod tests;
