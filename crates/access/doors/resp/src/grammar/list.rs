//! Reading the commands on lists.

use super::{Words, integer, is};
use std::time::Duration;

use crate::command::{Blocking, Command, List, Many, Seek, Side, Taking, When};
use crate::refusal::Refusal;

/// `LPUSH`, `RPUSH`, `LPUSHX` and `RPUSHX key value ...`.
pub(super) fn push(mut words: Words, side: Side, when: When) -> Result<Command, Refusal> {
    let key = words.next()?;
    let values = words.rest()?;
    Ok(Command::List(List::Push {
        key,
        side,
        values,
        when,
    }))
}

/// `LPOP` and `RPOP key [count]`.
pub(super) fn pop(mut words: Words, side: Side) -> Result<Command, Refusal> {
    let key = words.next()?;
    let (count, take) = match words.words.next() {
        None => (Many::One, 1),
        Some(count) => {
            let take = u64::try_from(integer(&count)?).map_err(|_| Refusal::Positive)?;
            words.end()?;
            (Many::Many, take)
        }
    };
    Ok(Command::List(List::Pop {
        key,
        side,
        count,
        take,
    }))
}

/// `LINDEX key index`.
pub(super) fn index(mut words: Words) -> Result<Command, Refusal> {
    let key = words.next()?;
    let at = integer(&words.last()?)?;
    Ok(Command::List(List::Range {
        key,
        first: at,
        last: at,
        many: Many::One,
    }))
}

/// `LRANGE key start stop`.
pub(super) fn range(mut words: Words) -> Result<Command, Refusal> {
    let key = words.next()?;
    let first = integer(&words.next()?)?;
    let last = integer(&words.last()?)?;
    Ok(Command::List(List::Range {
        key,
        first,
        last,
        many: Many::Many,
    }))
}

/// `LSET key index value`.
pub(super) fn set(mut words: Words) -> Result<Command, Refusal> {
    let key = words.next()?;
    let index = integer(&words.next()?)?;
    let value = words.last()?;
    Ok(Command::List(List::Set { key, index, value }))
}

/// `LINSERT key BEFORE | AFTER pivot value`.
pub(super) fn insert(mut words: Words) -> Result<Command, Refusal> {
    let key = words.next()?;
    let place = words.next()?;
    let pivot = words.next()?;
    let value = words.last()?;
    let side = if is(&place, "before") {
        Side::Front
    } else if is(&place, "after") {
        Side::Back
    } else {
        return Err(Refusal::Syntax);
    };
    Ok(Command::List(List::Insert {
        key,
        side,
        pivot,
        value,
    }))
}

/// `LREM key count value`.
pub(super) fn rem(mut words: Words) -> Result<Command, Refusal> {
    let key = words.next()?;
    let count = integer(&words.next()?)?;
    let value = words.last()?;
    Ok(Command::List(List::Rem { key, count, value }))
}

/// `LTRIM key start stop`.
pub(super) fn trim(mut words: Words) -> Result<Command, Refusal> {
    let key = words.next()?;
    let start = integer(&words.next()?)?;
    let stop = integer(&words.last()?)?;
    Ok(Command::List(List::Trim { key, start, stop }))
}

/// `LMOVE source destination LEFT | RIGHT LEFT | RIGHT`.
pub(super) fn moved(mut words: Words) -> Result<Command, Refusal> {
    let source = words.next()?;
    let destination = words.next()?;
    let from = side(&words.next()?)?;
    let to = side(&words.last()?)?;
    Ok(Command::List(List::Move {
        source,
        destination,
        from,
        to,
    }))
}

/// `RPOPLPUSH source destination`: `LMOVE source destination RIGHT LEFT`.
pub(super) fn pop_push(mut words: Words) -> Result<Command, Refusal> {
    let source = words.next()?;
    let destination = words.last()?;
    Ok(Command::List(List::Move {
        source,
        destination,
        from: Side::Back,
        to: Side::Front,
    }))
}

/// `BLPOP` and `BRPOP key [key ...] timeout`.
pub(super) fn blocking_pop(mut words: Words, side: Side) -> Result<Command, Refusal> {
    let first = words.next()?;
    let mut keys = words.rest()?;
    let timeout = timeout(&keys.pop().unwrap_or_default())?;
    keys.insert(0, first);
    Ok(Command::Blocking(Blocking {
        taking: Taking::Pop { keys, side },
        timeout,
    }))
}

/// `BLMOVE source destination LEFT | RIGHT LEFT | RIGHT timeout`, and
/// `BRPOPLPUSH source destination timeout`, which moves from the right
/// to the left, when `sides` are given.
pub(super) fn blocking_move(
    mut words: Words,
    sides: Option<(Side, Side)>,
) -> Result<Command, Refusal> {
    let source = words.next()?;
    let destination = words.next()?;
    let (from, to) = match sides {
        Some(sides) => sides,
        None => (side(&words.next()?)?, side(&words.next()?)?),
    };
    let timeout = timeout(&words.last()?)?;
    Ok(Command::Blocking(Blocking {
        taking: Taking::Move {
            source,
            destination,
            from,
            to,
        },
        timeout,
    }))
}

/// A blocking pop's timeout, in seconds: none when 0.
fn timeout(word: &[u8]) -> Result<Option<Duration>, Refusal> {
    let seconds: f64 = std::str::from_utf8(word)
        .ok()
        .and_then(|text| text.parse().ok())
        .filter(|seconds: &f64| seconds.is_finite())
        .ok_or(Refusal::Timeout)?;
    if seconds < 0.0 {
        return Err(Refusal::NegativeTimeout);
    }
    if seconds == 0.0 {
        return Ok(None);
    }
    Duration::try_from_secs_f64(seconds)
        .map(Some)
        .map_err(|_| Refusal::Timeout)
}

/// `LPOS key value [RANK rank] [COUNT count] [MAXLEN len]`.
pub(super) fn pos(mut words: Words) -> Result<Command, Refusal> {
    let key = words.next()?;
    let value = words.next()?;
    let mut seek = Seek {
        rank: 1,
        count: None,
        most: 0,
    };
    while let Some(option) = words.words.next() {
        let number = integer(&words.next()?)?;
        if is(&option, "rank") {
            seek.rank = Some(number)
                .filter(|rank| *rank != 0)
                .ok_or(Refusal::Rank)?;
        } else if is(&option, "count") {
            seek.count = Some(u64::try_from(number).map_err(|_| Refusal::Negative("COUNT"))?);
        } else if is(&option, "maxlen") {
            seek.most = u64::try_from(number).map_err(|_| Refusal::Negative("MAXLEN"))?;
        } else {
            return Err(Refusal::Syntax);
        }
    }
    Ok(Command::List(List::Pos { key, value, seek }))
}

/// The end `word` names: `LEFT` or `RIGHT`.
const fn side(word: &[u8]) -> Result<Side, Refusal> {
    if is(word, "left") {
        Ok(Side::Front)
    } else if is(word, "right") {
        Ok(Side::Back)
    } else {
        Err(Refusal::Syntax)
    }
}

#[cfg(test)]
mod tests;
