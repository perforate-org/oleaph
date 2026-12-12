//! Reading the commands on lists.

use super::{Words, integer, is};
use crate::command::{Command, List, Many, Seek, Side, When};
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
