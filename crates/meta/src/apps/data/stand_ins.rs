//! The apps that stand in for another one for its pull requests: each has the
//! version of one, and data of its own.
//!
//! ```text
//! stands/<space u32 BE><app>   until when the stand-in of this name lasts, u64
//! ```
//!
//! That of the app `shop` for the pull request 12 is `shop-pr-12`, and its setup
//! is told what that of `shop` is. It is
//! recorded as any app is, and here too, so that the shards know to erase what
//! it kept once it is uninstalled or has lasted as long as this says.
//!
//! They erase it for [`ERASING`] after that, and no app in its own right gets
//! the name for [`TAKEN`]: a node that leads a shard goes by its own replica of
//! the records, which may be behind, and must not erase what such an app keeps.

use std::ops::Bound;

use oleaph_codec::DecodeError;
use oleaph_consensus::Transaction;
use oleaph_shard::SpaceId;
use oleaph_storage::{AppName, Install};

use crate::Result;

/// What the key of a stand-in begins with.
pub(in crate::apps) const STANDS: &[u8] = b"stands/";
/// The first key after every stand-in's.
pub(in crate::apps) const STANDS_END: &[u8] = b"stands0";
/// How many seconds a stand-in lasts after its last version was put.
const LASTS: u64 = 14 * 24 * 60 * 60;
/// For how many seconds shards erase what a stand-in kept that is no more.
const ERASING: u64 = 24 * 60 * 60;
/// For how many its name is not given to an app in its own right.
const TAKEN: u64 = 2 * ERASING;
/// The most stand-ins that an app has at once.
const MOST: usize = 10;

/// What the name of the stand-in of `app` begins with, before the number of
/// the pull request.
fn prefix(app: &AppName) -> String {
    format!("{}-pr-", app.as_str())
}

/// The app that stands in for `app` for the pull request `number`, if its name
/// is not too long for one.
#[must_use]
pub fn stand_in(app: &AppName, number: u64) -> Option<AppName> {
    format!("{}{number}", prefix(app)).parse().ok()
}

/// Whether `name` is that of an app which stands in for `app`, unless it is one
/// in its own right.
#[must_use]
pub fn stands_for(name: &AppName, app: &AppName) -> bool {
    let number = name.as_str().strip_prefix(&prefix(app));
    let number = number.and_then(|number| number.parse().ok());
    number.and_then(|number| stand_in(app, number)).as_ref() == Some(name)
}

/// The app that `name` stands in for, unless it is one in its own right.
fn stood_for(name: &AppName) -> Option<AppName> {
    let (app, _) = name.as_str().rsplit_once("-pr-")?;
    let app = app.parse().ok()?;
    stands_for(name, &app).then_some(app)
}

/// Whether a stand-in may be put.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Room {
    /// It may.
    Free,
    /// Its app has as many others as one may.
    Full,
    /// An app that is no stand-in has its name.
    Taken,
}

/// Whether there is room at `now` for `name` as a stand-in of `app` in `space`,
/// by the records `txn` reads.
pub(crate) fn room(
    txn: &mut impl Transaction,
    space: SpaceId,
    (app, name): (&AppName, &AppName),
    now: u64,
) -> Result<Room> {
    let mut others = 0_usize;
    let mut stands = false;
    for (other, until) in all(txn, space)? {
        if other == *name {
            stands = true;
        } else if until > now && stands_for(&other, app) {
            others = others.saturating_add(1);
        }
    }
    let installed = txn.get(&crate::apps::app_key(space, name))?.is_some();
    Ok(if installed && !stands {
        Room::Taken
    } else if others >= MOST {
        Room::Full
    } else {
        Room::Free
    })
}

/// What an app is there for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tenure {
    /// It is one in its own right.
    Own,
    /// It stands in for another one.
    Lent,
}

/// Records that `name` of `space` is there for what `tenure` says, as of `now`,
/// and that a stand-in's setup is told what its app's is:
/// whether it may be, which one in its own right may not whose name a stand-in
/// had lately.
pub(crate) fn hold(
    txn: &mut impl Transaction,
    space: SpaceId,
    name: &AppName,
    (tenure, now): (Tenure, u64),
) -> Result<bool> {
    let key = key(space, name);
    if tenure == Tenure::Lent {
        if let Some(app) = stood_for(name) {
            super::starting::lend(txn, space, (&app, name))?;
        }
        txn.put(key, now.saturating_add(LASTS).to_le_bytes());
        return Ok(true);
    }
    let Some(until) = txn.get(&key)? else {
        return Ok(true);
    };
    let is_free = read(&until)?.saturating_add(TAKEN) <= now;
    if is_free {
        forget(txn, space, name)?;
    }
    Ok(is_free)
}

/// Whether what an app kept that stood in for another is to go with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Leaving {
    /// It is.
    Erased,
    /// It was, for long enough: whatever is left stays.
    Removed,
}

/// How a stand-in that lasts `until` then leaves at `now`, if it does.
pub(in crate::apps) fn leaving(until: u64, now: u64) -> Option<Leaving> {
    let since = now.checked_sub(until)?;
    Some(if since < ERASING {
        Leaving::Erased
    } else {
        Leaving::Removed
    })
}

/// Uninstalls `name` from `space`, and has it stand in for none.
fn forget(txn: &mut impl Transaction, space: SpaceId, name: &AppName) -> Result<()> {
    crate::apps::record(txn, space, &Install::Removal(name.clone()))?;
    super::forget(txn, (space, name))?;
    txn.delete(key(space, name));
    Ok(())
}

/// Uninstalls `name` from `space` at `now`, if it is a stand-in.
pub(crate) fn close(
    txn: &mut impl Transaction,
    space: SpaceId,
    name: &AppName,
    now: u64,
) -> Result<()> {
    let key = key(space, name);
    if let Some(until) = txn.get(&key)? {
        crate::apps::record(txn, space, &Install::Removal(name.clone()))?;
        txn.put(key, read(&until)?.min(now).to_le_bytes());
    }
    Ok(())
}

/// Uninstalls the stand-ins of `space` that lasted until `now`, and forgets
/// those that were for long enough.
pub(crate) fn sweep(txn: &mut impl Transaction, space: SpaceId, now: u64) -> Result<()> {
    for (name, until) in all(txn, space)? {
        if until <= now {
            crate::apps::record(txn, space, &Install::Removal(name.clone()))?;
        }
        if until.saturating_add(TAKEN) <= now {
            forget(txn, space, &name)?;
        }
    }
    Ok(())
}

/// The stand-ins of `space`, each with until when it lasts.
fn all(txn: &mut impl Transaction, space: SpaceId) -> Result<Vec<(AppName, u64)>> {
    let start = [STANDS, &space.get().to_be_bytes()].concat();
    let end = [start.as_slice(), &[u8::MAX]].concat();
    let within = txn.range(Bound::Included(&start), Bound::Excluded(&end))?;
    let read = |(key, until): (Vec<u8>, Vec<u8>)| {
        let (_, name) = crate::apps::named_in(&key, STANDS)?;
        Ok((name, read(&until)?))
    };
    within.into_iter().map(read).collect()
}

/// Until when a record says that a stand-in lasts.
pub(in crate::apps) fn read(until: &[u8]) -> std::result::Result<u64, DecodeError> {
    let until = until.try_into().map_err(|_| DecodeError::Invalid)?;
    Ok(u64::from_le_bytes(until))
}

fn key(space: SpaceId, name: &AppName) -> Vec<u8> {
    crate::apps::named_key(STANDS, space, name)
}
