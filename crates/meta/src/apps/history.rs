//! Which versions each app of a crash fault tolerant space was given, and what
//! nobody could ask it for a while, when, and by whom.
//!
//! ```text
//! history/<space u32 BE><app>/<number u64 BE>  the entry, as text
//! ```
//!
//! An entry is there for each change of the versions that an app keeps, or of
//! its [`pauses`], from
//! the transaction that makes it. The newest [`KEPT`] of an app stay, and all
//! go when the app is uninstalled.

use std::fmt;
use std::ops::Bound;
use std::str::FromStr;

use oleaph_changes::{Author, Change, Entry, History};
use oleaph_codec::DecodeError;
use oleaph_consensus::Transaction;
use oleaph_crypto::Principal;
use oleaph_shard::SpaceId;
use oleaph_storage::{AppName, Edition, KvStateOn, Medium};

use super::controllers::Installer;
use crate::{Result, Unread};

pub(crate) mod pauses;

/// What the key of an entry begins with.
const HISTORY: &[u8] = b"history/";
/// How many entries of an app stay.
const KEPT: usize = 100;

/// Who `installer` is, as it is told later.
pub(crate) fn author(installer: Installer<'_>) -> Author {
    match installer {
        Installer::Operator => Author::Operator,
        Installer::Client(key) => Author::Controller(Principal::of(key)),
    }
}

/// Who does something, and when, in seconds since 1970.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Act {
    by: Author,
    at: u64,
}

impl Act {
    pub(crate) const fn new(by: Author, at: u64) -> Self {
        Self { by, at }
    }

    /// When it is done.
    pub(crate) const fn at(&self) -> u64 {
        self.at
    }
}

/// Its text form is when, in seconds since 1970, and the [`Author`]'s.
impl fmt::Display for Act {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.at, self.by)
    }
}

impl FromStr for Act {
    type Err = DecodeError;

    fn from_str(text: &str) -> std::result::Result<Self, DecodeError> {
        let (at, by) = text.split_once(' ').ok_or(DecodeError::Invalid)?;
        let at = at.parse().map_err(|_| DecodeError::Invalid)?;
        Ok(Self::new(by.parse().map_err(|_| DecodeError::Invalid)?, at))
    }
}

/// The history of `app` of `space`, as the meta shard's replica whose keys are
/// `kv` applied it: there may be newer entries.
///
/// # Errors
///
/// When `kv` cannot be read, or a record in it does not decode.
pub fn history<M: Medium>(
    kv: &KvStateOn<M>,
    space: SpaceId,
    app: &AppName,
) -> std::result::Result<History, Unread<M::Error>> {
    let (start, end) = keys(space, app);
    let held = kv.range(Bound::Included(&start), Bound::Excluded(&end));
    let entries = held.map(|entry| {
        let (_, value) = entry.map_err(Unread::Medium)?;
        Ok(super::spelled(&value)?)
    });
    let mut entries = entries.collect::<std::result::Result<Vec<Entry>, Unread<M::Error>>>()?;
    entries.reverse();
    Ok(History::new(entries))
}

/// Records in `txn` that `change` was made to `app` of `space` with `version`,
/// by `act`, and forgets the oldest that are more than [`KEPT`].
pub(super) fn note(
    txn: &mut impl Transaction,
    (space, app): (SpaceId, &AppName),
    (change, version): (Change, Edition),
    act: &Act,
) -> Result<()> {
    let held = held(txn, space, app)?;
    let last = held.last().map(|(key, _)| number(key)).transpose()?;
    let next = last.map_or(0, |last| last.saturating_add(1));
    let over = held.len().saturating_add(1).saturating_sub(KEPT);
    for (key, _) in held.into_iter().take(over) {
        txn.delete(key);
    }
    let entry = Entry::new(act.at, (change, version), act.by.clone());
    let key = [prefix(space, app).as_slice(), &next.to_be_bytes()].concat();
    txn.put(key, entry.to_string());
    Ok(())
}

/// The history that `txn` reads of `app` of `space`.
pub(crate) fn read(txn: &mut impl Transaction, space: SpaceId, app: &AppName) -> Result<History> {
    let entries = held(txn, space, app)?;
    let entries = entries.iter().rev().map(|(_, entry)| super::spelled(entry));
    let entries: std::result::Result<_, _> = entries.collect();
    Ok(History::new(entries?))
}

/// Takes the history of `app` off the records of `space`, and what nobody may
/// ask it for a while.
pub(super) fn forget(txn: &mut impl Transaction, space: SpaceId, app: &AppName) -> Result<()> {
    for (key, _) in held(txn, space, app)? {
        txn.delete(key);
    }
    pauses::forget(txn, (space, app));
    Ok(())
}

/// The entries of `app` in `space` with their keys, the oldest first.
fn held(
    txn: &mut impl Transaction,
    space: SpaceId,
    app: &AppName,
) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
    let (start, end) = keys(space, app);
    Ok(txn.range(Bound::Included(&start), Bound::Excluded(&end))?)
}

/// The keys that those of the entries of `app` in `space` are between.
fn keys(space: SpaceId, app: &AppName) -> (Vec<u8>, Vec<u8>) {
    let start = prefix(space, app);
    let end = [start.as_slice(), &[u8::MAX; 9]].concat();
    (start, end)
}

/// The number of the entry whose key is `key`.
fn number(key: &[u8]) -> Result<u64> {
    let number = key.last_chunk().ok_or(DecodeError::Invalid)?;
    Ok(u64::from_be_bytes(*number))
}

/// What the keys of the entries of `app` in `space` begin with. No app's name
/// has the `/` in it that ends it.
fn prefix(space: SpaceId, app: &AppName) -> Vec<u8> {
    [super::named_key(HISTORY, space, app).as_slice(), b"/"].concat()
}

#[cfg(test)]
pub(crate) mod tests;
