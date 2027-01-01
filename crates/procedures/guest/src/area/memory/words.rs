//! The words that an app gave, in memory: what the interface `words` answers.
//! They are named by another hash than a node's, which takes no crate.

use std::hash::{DefaultHasher, Hash as _, Hasher as _};

use super::{clock, keys};
pub(crate) use crate::__bindings::oleaph::db::words::Word;
use crate::__bindings::oleaph::db::{keys::Refusal, words::Fault};

/// What the keys of words begin with.
const WORDS: &[u8] = b"\xFEword/";

/// The longest that a word lasts, in milliseconds.
const LONGEST: u64 = 2 * 86_400_000;

/// What a word's key holds first while it stands, and once it is withdrawn.
const STANDS: u8 = 1;
const WITHDRAWN: u8 = 2;

pub(crate) fn give(word: &Word) -> Result<Vec<u8>, Fault> {
    let now = clock::now();
    if word.audience.is_empty() || word.person.len() != 32 || word.key.is_empty() {
        return Err(Fault::Malformed);
    }
    let Some(lasts) = (word.until.checked_sub(now)).filter(|lasts| (1..=LONGEST).contains(lasts))
    else {
        return Err(Fault::Untimely);
    };
    let name = named(word);
    let key = [WORDS, &name].concat();
    if matches!(said(&key)?, Some((WITHDRAWN, _))) {
        return Err(Fault::Withdrawn);
    }
    let _before = keys::put_expiring(&key, &spelled(STANDS, word.until), lasts)?;
    Ok(name)
}

pub(crate) fn withdraw(name: &[u8]) -> Result<bool, Fault> {
    let key = [WORDS, name].concat();
    let Some((STANDS, until)) = said(&key)? else {
        return Ok(false);
    };
    let lasts = until.saturating_sub(clock::now());
    let _before = keys::put_expiring(&key, &spelled(WITHDRAWN, until), lasts)?;
    Ok(true)
}

/// What the word at `key` is, and until when.
fn said(key: &[u8]) -> Result<Option<(u8, u64)>, Refusal> {
    let held = keys::get(key)?;
    Ok(held.and_then(|held| {
        let (state, until) = held.split_first()?;
        Some((*state, u64::from_le_bytes(until.try_into().ok()?)))
    }))
}

fn spelled(state: u8, until: u64) -> Vec<u8> {
    [&[state], until.to_le_bytes().as_slice()].concat()
}

/// 32 bytes that tell `word` from every other.
fn named(word: &Word) -> Vec<u8> {
    let part = |part: u8| {
        let mut hasher = DefaultHasher::new();
        part.hash(&mut hasher);
        (&word.audience, &word.person, &word.key, word.until).hash(&mut hasher);
        hasher.finish().to_le_bytes()
    };
    (0..4).flat_map(part).collect()
}

impl From<Refusal> for Fault {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::ReadOnly => Self::ReadOnly,
            Refusal::Undeclared | Refusal::NotAnInteger | Refusal::Overflow => Self::Undeclared,
        }
    }
}
