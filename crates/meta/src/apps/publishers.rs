//! Which jobs of CI services put versions of the apps of a crash fault
//! tolerant space, without a key of their own.
//!
//! Its operator and its controllers enrol them. The meta shard records each
//! apart from the space:
//!
//! ```text
//! publishers/<id u32 BE><number>  the app and the publisher, as text
//! ```
//!
//! A publisher outlives the versions of its app, and goes when the app is
//! uninstalled: whoever may install it no more must not bring it back.

use std::collections::BTreeMap;
use std::fmt;
use std::ops::Bound;
use std::str::FromStr;

use oleaph_codec::DecodeError;
use oleaph_consensus::Transaction;
use oleaph_jobs::{Publisher, PublisherId};
use oleaph_shard::SpaceId;
use oleaph_storage::AppName;

use crate::Result;

/// The prefix of every publisher's key.
const PUBLISHERS: &[u8] = b"publishers/";
const LIST: &str = "list";
const ADD: &str = "add";
const REMOVE: &str = "remove";

/// A publisher, and the app whose versions it puts in place.
///
/// Its text form is the app and the publisher, such as `shop github
/// https://token.actions.githubusercontent.com 123 45
/// .github/workflows/deploy.yml live branch:main`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Enrolment {
    app: AppName,
    publisher: Publisher,
}

impl Enrolment {
    /// `publisher`, for versions of `app`.
    #[must_use]
    pub const fn new(app: AppName, publisher: Publisher) -> Self {
        Self { app, publisher }
    }

    /// The app.
    #[must_use]
    pub const fn app(&self) -> &AppName {
        &self.app
    }

    /// Who puts versions of it in place.
    #[must_use]
    pub const fn publisher(&self) -> &Publisher {
        &self.publisher
    }
}

/// The publishers of a space, by number.
///
/// Their text form has a line for each: its number and its [`Enrolment`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Publishers(BTreeMap<PublisherId, Enrolment>);

impl Publishers {
    /// Each with its number, in the order of these.
    pub fn iter(&self) -> impl Iterator<Item = (PublisherId, &Enrolment)> {
        self.0.iter().map(|(id, enrolment)| (*id, enrolment))
    }
}

/// What is to become of a space's publishers.
///
/// Its text form is `list`, `add <number> <enrolment>` or `remove
/// <number>`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Enrolling {
    /// Nothing: they are only told.
    List,
    /// One more, with a number drawn at random for it.
    Add(PublisherId, Enrolment),
    /// The one with this number is one no more.
    Remove(PublisherId),
}

/// The text says nothing of publishers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not an app and the publisher of its versions")]
#[non_exhaustive]
pub struct BadEnrolment;

impl fmt::Display for Enrolment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.app, self.publisher)
    }
}

impl FromStr for Enrolment {
    type Err = BadEnrolment;

    fn from_str(text: &str) -> std::result::Result<Self, BadEnrolment> {
        let (app, publisher) = text.split_once(' ').ok_or(BadEnrolment)?;
        Ok(Self {
            app: app.parse().map_err(|_| BadEnrolment)?,
            publisher: publisher.parse().map_err(|_| BadEnrolment)?,
        })
    }
}

/// The number and the enrolment that `text` says.
fn numbered(text: &str) -> std::result::Result<(PublisherId, Enrolment), BadEnrolment> {
    let (id, enrolment) = text.split_once(' ').ok_or(BadEnrolment)?;
    Ok((id.parse().map_err(|_| BadEnrolment)?, enrolment.parse()?))
}

impl fmt::Display for Publishers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.iter()
            .try_for_each(|(id, enrolment)| writeln!(f, "{id} {enrolment}"))
    }
}

impl FromStr for Publishers {
    type Err = BadEnrolment;

    fn from_str(text: &str) -> std::result::Result<Self, BadEnrolment> {
        text.lines()
            .map(numbered)
            .collect::<std::result::Result<_, _>>()
            .map(Self)
    }
}

impl fmt::Display for Enrolling {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::List => f.write_str(LIST),
            Self::Add(id, enrolment) => write!(f, "{ADD} {id} {enrolment}"),
            Self::Remove(id) => write!(f, "{REMOVE} {id}"),
        }
    }
}

impl FromStr for Enrolling {
    type Err = BadEnrolment;

    fn from_str(text: &str) -> std::result::Result<Self, BadEnrolment> {
        if text == LIST {
            return Ok(Self::List);
        }
        match text.split_once(' ') {
            Some((ADD, enrolment)) => {
                numbered(enrolment).map(|(id, enrolment)| Self::Add(id, enrolment))
            }
            Some((REMOVE, id)) => id.parse().map(Self::Remove).map_err(|_| BadEnrolment),
            _ => Err(BadEnrolment),
        }
    }
}

/// Whether [`record`] did what it was to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Entry {
    /// It is so now.
    Made,
    /// Another publisher has the number: nothing changed.
    Taken,
}

/// Records in `txn` what `enrolling` says of the publishers of `space`.
/// Saying it twice changes nothing.
pub(crate) fn record(
    txn: &mut impl Transaction,
    space: SpaceId,
    enrolling: &Enrolling,
) -> Result<Entry> {
    match enrolling {
        Enrolling::List => {}
        Enrolling::Add(id, enrolment) => {
            let key = publisher_key(space, *id);
            let text = enrolment.to_string().into_bytes();
            if txn.get(&key)?.is_some_and(|held| held != text) {
                return Ok(Entry::Taken);
            }
            txn.put(key, text);
        }
        Enrolling::Remove(id) => txn.delete(publisher_key(space, *id)),
    }
    Ok(Entry::Made)
}

/// The publishers `txn` reads of `space`.
pub(crate) fn read(txn: &mut impl Transaction, space: SpaceId) -> Result<Publishers> {
    let prefix = space_key(space);
    let end = [prefix.as_slice(), &[u8::MAX; 17]].concat();
    let held = txn.range(Bound::Included(&prefix), Bound::Excluded(&end))?;
    let publishers = held.iter().map(|(key, value)| {
        let id = key.strip_prefix(prefix.as_slice());
        let id = id.and_then(|id| id.try_into().ok());
        let enrolment = std::str::from_utf8(value).ok();
        let enrolment = enrolment.and_then(|text| text.parse().ok());
        Some((PublisherId::new(id?), enrolment?))
    });
    let publishers: Option<_> = publishers.collect();
    Ok(publishers.map(Publishers).ok_or(DecodeError::Invalid)?)
}

/// Takes the publishers of `app` off the records of `space`.
pub(crate) fn forget(txn: &mut impl Transaction, space: SpaceId, app: &AppName) -> Result<()> {
    for (id, enrolment) in read(txn, space)?.iter() {
        if enrolment.app() == app {
            txn.delete(publisher_key(space, id));
        }
    }
    Ok(())
}

/// What the keys of the publishers of the space `space` start with.
fn space_key(space: SpaceId) -> Vec<u8> {
    [PUBLISHERS, &space.get().to_be_bytes()].concat()
}

/// The key of the publisher `id` of the space `space`.
fn publisher_key(space: SpaceId, id: PublisherId) -> Vec<u8> {
    [space_key(space).as_slice(), id.as_bytes()].concat()
}

#[cfg(test)]
pub(crate) mod tests;
