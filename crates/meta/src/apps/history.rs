//! Which versions each app of a crash fault tolerant space was given, when,
//! and by whom.
//!
//! ```text
//! history/<space u32 BE><app>/<number u64 BE>  the entry, as text
//! ```
//!
//! An entry is there for each change of the versions that an app keeps, from
//! the transaction that makes it. The newest [`KEPT`] of an app stay, and all
//! go when the app is uninstalled.

use std::fmt;
use std::ops::Bound;
use std::str::FromStr;

use oleaph_codec::DecodeError;
use oleaph_consensus::Transaction;
use oleaph_crypto::{Principal, VerifyingKey};
use oleaph_jobs::{Origin, PublisherId};
use oleaph_rollout::{SHADOW, Tally};
use oleaph_shard::SpaceId;
use oleaph_storage::{AppName, Edition, KvStateOn, Medium, Share};

use super::controllers::Installer;
use crate::{Result, Unread};

/// What the key of an entry begins with.
const HISTORY: &[u8] = b"history/";
/// How many entries of an app stay.
const KEPT: usize = 100;

/// What an entry says was done with its version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Change {
    /// It was put, and runs from then on.
    Live,
    /// It was put beside the one that runs, to be tried.
    Tried,
    /// It was kept, and runs from then on: the app went back to it, or it had
    /// been tried.
    Switched,
    /// This share of the people get it from then on: some, or everybody at the
    /// end. Nobody does while it is tried in the shadow.
    Shared(Share),
    /// Some people got it, and nobody does from then on.
    Stopped,
    /// As many people get it as before, and no more do by themselves.
    Held,
    /// It goes on to more people, after it was held.
    Resumed,
}

/// Who changed the versions of an app.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Author {
    /// The operator, at the console of a node.
    Operator,
    /// The controller whose key has this principal.
    Controller(Principal),
    /// A job of the publisher with this number, which may be one no more.
    Publisher(PublisherId, Origin),
    /// Nobody: a version on its way took its next step, was held or was
    /// stopped by itself, when it and the one before had failed so many.
    Rollout(Tally),
}

impl Author {
    /// `installer`, as it is told later.
    pub(crate) fn of(installer: Installer<'_>) -> Self {
        match installer {
            Installer::Operator => Self::Operator,
            Installer::Client(key) => Self::controller(key),
        }
    }

    fn controller(key: &VerifyingKey) -> Self {
        Self::Controller(Principal::of(key))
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
    type Err = BadEntry;

    fn from_str(text: &str) -> std::result::Result<Self, BadEntry> {
        let (at, by) = text.split_once(' ').ok_or(BadEntry)?;
        let at = at.parse().map_err(|_| BadEntry)?;
        Ok(Self::new(by.parse()?, at))
    }
}

/// One change of an app's versions.
///
/// Its text form is a line: when, in seconds since 1970, `live`, `tried`,
/// `switched`, `stopped`, `held`, `resumed`, `shadow` or a share such as `5%`, the version,
/// and `operator`, `controller <principal>`, `publisher <number>` and where
/// the version [came from](Origin), or `rollout` and a [`Tally`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Entry {
    at: u64,
    change: Change,
    version: Edition,
    by: Author,
}

/// The text tells of no change of an app's versions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not a change of an app's versions")]
#[non_exhaustive]
pub struct BadEntry;

impl Entry {
    /// When it was made, in seconds since 1970, as the meta shard's leader
    /// had it.
    #[must_use]
    pub const fn at(&self) -> u64 {
        self.at
    }

    /// What was done with the version.
    #[must_use]
    pub const fn change(&self) -> Change {
        self.change
    }

    /// The version.
    #[must_use]
    pub const fn version(&self) -> Edition {
        self.version
    }

    /// Who did it.
    #[must_use]
    pub const fn by(&self) -> &Author {
        &self.by
    }
}

const LIVE: &str = "live";
const TRIED: &str = "tried";
const SWITCHED: &str = "switched";
const STOPPED: &str = "stopped";
const HELD: &str = "held";
const RESUMED: &str = "resumed";
const OPERATOR: &str = "operator";
const CONTROLLER: &str = "controller";
const PUBLISHER: &str = "publisher";
const ROLLOUT: &str = "rollout";

impl fmt::Display for Change {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Live => LIVE,
            Self::Tried => TRIED,
            Self::Switched => SWITCHED,
            Self::Shared(Share::NOBODY) => SHADOW,
            Self::Shared(share) => return share.fmt(f),
            Self::Stopped => STOPPED,
            Self::Held => HELD,
            Self::Resumed => RESUMED,
        })
    }
}

impl FromStr for Change {
    type Err = BadEntry;

    fn from_str(text: &str) -> std::result::Result<Self, BadEntry> {
        match text {
            LIVE => Ok(Self::Live),
            TRIED => Ok(Self::Tried),
            SWITCHED => Ok(Self::Switched),
            STOPPED => Ok(Self::Stopped),
            HELD => Ok(Self::Held),
            RESUMED => Ok(Self::Resumed),
            SHADOW => Ok(Self::Shared(Share::NOBODY)),
            share => share.parse().map(Self::Shared).map_err(|_| BadEntry),
        }
    }
}

impl fmt::Display for Author {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Operator => f.write_str(OPERATOR),
            Self::Controller(principal) => write!(f, "{CONTROLLER} {principal}"),
            Self::Publisher(id, origin) => write!(f, "{PUBLISHER} {id} {origin}"),
            Self::Rollout(tally) => write!(f, "{ROLLOUT} {tally}"),
        }
    }
}

impl FromStr for Author {
    type Err = BadEntry;

    fn from_str(text: &str) -> std::result::Result<Self, BadEntry> {
        let author = || match text.split_once(' ') {
            None => (text == OPERATOR).then_some(Self::Operator),
            Some((CONTROLLER, principal)) => principal.parse().ok().map(Self::Controller),
            Some((ROLLOUT, tally)) => tally.parse().ok().map(Self::Rollout),
            Some((PUBLISHER, rest)) => {
                let (id, origin) = rest.split_once(' ')?;
                Some(Self::Publisher(id.parse().ok()?, origin.parse().ok()?))
            }
            Some(_) => None,
        };
        author().ok_or(BadEntry)
    }
}

impl fmt::Display for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            at,
            change,
            version,
            by,
        } = self;
        write!(f, "{at} {change} {version} {by}")
    }
}

impl FromStr for Entry {
    type Err = BadEntry;

    fn from_str(text: &str) -> std::result::Result<Self, BadEntry> {
        let mut words = text.splitn(4, ' ');
        let mut word = || words.next().ok_or(BadEntry);
        Ok(Self {
            at: word()?.parse().map_err(|_| BadEntry)?,
            change: word()?.parse()?,
            version: word()?.parse().map_err(|_| BadEntry)?,
            by: word()?.parse()?,
        })
    }
}

/// The changes of an app's versions that are still told, the newest first.
///
/// Their text form has a line for each [`Entry`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct History(Vec<Entry>);

impl History {
    /// That of `app` of `space`, as the meta shard's replica whose keys are
    /// `kv` applied it: there may be newer entries.
    ///
    /// # Errors
    ///
    /// When `kv` cannot be read, or a record in it does not decode.
    pub fn read<M: Medium>(
        kv: &KvStateOn<M>,
        space: SpaceId,
        app: &AppName,
    ) -> std::result::Result<Self, Unread<M::Error>> {
        let (start, end) = keys(space, app);
        let held = kv.range(Bound::Included(&start), Bound::Excluded(&end));
        let entries = held.map(|entry| {
            let (_, value) = entry.map_err(Unread::Medium)?;
            Ok(super::spelled(&value)?)
        });
        let mut entries = entries.collect::<std::result::Result<Vec<Entry>, Unread<M::Error>>>()?;
        entries.reverse();
        Ok(Self(entries))
    }

    /// Each, the newest first.
    pub fn iter(&self) -> impl Iterator<Item = &Entry> {
        self.0.iter()
    }
}

impl fmt::Display for History {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.iter().try_for_each(|entry| writeln!(f, "{entry}"))
    }
}

impl FromStr for History {
    type Err = BadEntry;

    fn from_str(text: &str) -> std::result::Result<Self, BadEntry> {
        let entries: std::result::Result<_, _> = text.lines().map(str::parse).collect();
        entries.map(Self)
    }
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
    let entry = Entry {
        at: act.at,
        change,
        version,
        by: act.by.clone(),
    };
    let key = [prefix(space, app).as_slice(), &next.to_be_bytes()].concat();
    txn.put(key, entry.to_string());
    Ok(())
}

/// The history that `txn` reads of `app` of `space`.
pub(crate) fn read(txn: &mut impl Transaction, space: SpaceId, app: &AppName) -> Result<History> {
    let entries = held(txn, space, app)?;
    let entries = entries.iter().rev().map(|(_, entry)| super::spelled(entry));
    let entries: std::result::Result<_, _> = entries.collect();
    Ok(History(entries?))
}

/// Takes the history of `app` off the records of `space`.
pub(super) fn forget(txn: &mut impl Transaction, space: SpaceId, app: &AppName) -> Result<()> {
    for (key, _) in held(txn, space, app)? {
        txn.delete(key);
    }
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
