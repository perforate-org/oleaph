//! Reading the commands on sets.

use super::{Words, integer, is};
use crate::command::{Combine, Command, Gathered, Many, Unsorted};
use crate::pattern::Pattern;
use crate::refusal::Refusal;

/// `SADD key member ...`.
pub(super) fn add(mut words: Words) -> Result<Command, Refusal> {
    let key = words.next()?;
    let members = words.rest()?;
    Ok(Command::Unsorted(Unsorted::Add { key, members }))
}

/// `SREM key member ...`.
pub(super) fn rem(mut words: Words) -> Result<Command, Refusal> {
    let key = words.next()?;
    let members = words.rest()?;
    Ok(Command::Unsorted(Unsorted::Rem { key, members }))
}

/// `SISMEMBER key member` and `SMISMEMBER key member ...`.
pub(super) fn has(mut words: Words, many: Many) -> Result<Command, Refusal> {
    let key = words.next()?;
    let members = match many {
        Many::One => vec![words.last()?],
        Many::Many => words.rest()?,
    };
    Ok(Command::Unsorted(Unsorted::Has { key, members, many }))
}

/// `SMEMBERS key`.
pub(super) fn members(words: Words) -> Result<Command, Refusal> {
    Ok(read(vec![words.last()?], Combine::Union, Gathered::Members))
}

/// `SINTER`, `SUNION` and `SDIFF key ...`.
pub(super) fn combined(words: Words, combine: Combine) -> Result<Command, Refusal> {
    Ok(read(words.rest()?, combine, Gathered::Members))
}

/// `SINTERCARD numkeys key ... [LIMIT limit]`.
pub(super) fn inter_card(mut words: Words) -> Result<Command, Refusal> {
    let count = usize::try_from(integer(&words.next()?)?)
        .ok()
        .filter(|count| *count > 0)
        .ok_or(Refusal::NumKeys)?;
    let mut keys = Vec::with_capacity(count);
    for _ in 0..count {
        keys.push(words.words.next().ok_or(Refusal::NumKeys)?);
    }
    let mut limit = None;
    if let Some(option) = words.words.next() {
        let value = words.next()?;
        if !is(&option, "limit") {
            return Err(Refusal::Syntax);
        }
        let most = u64::try_from(integer(&value)?).map_err(|_| Refusal::Limit)?;
        // 0 counts every member.
        limit = (most > 0).then_some(most);
        words.end()?;
    }
    Ok(read(keys, Combine::Inter, Gathered::Count(limit)))
}

/// `SSCAN key cursor [MATCH pattern] [COUNT count]`: the set is read
/// whole, so no cursor but 0 is ever handed out.
pub(super) fn scan(mut words: Words) -> Result<Command, Refusal> {
    let key = words.next()?;
    let cursor = words.next()?;
    if cursor != b"0" {
        return Err(Refusal::Cursor);
    }
    let mut pattern = None;
    while let Some(option) = words.words.next() {
        let value = words.words.next().ok_or(Refusal::Syntax)?;
        if is(&option, "match") {
            pattern = Some(Pattern::new(&value));
        } else if !is(&option, "count") || integer(&value)? < 1 {
            return Err(Refusal::Syntax);
        }
    }
    Ok(read(vec![key], Combine::Union, Gathered::Page(pattern)))
}

/// A read of the sets `keys` name, combined as `combine` says.
const fn read(keys: Vec<Vec<u8>>, combine: Combine, gathered: Gathered) -> Command {
    Command::Unsorted(Unsorted::Read {
        keys,
        combine,
        gathered,
    })
}

#[cfg(test)]
mod tests;
