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
use std::io;
use std::ops::Bound;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::Transaction;
use oleaph_jobs::{Publisher, PublisherId, Right};
use oleaph_shard::SpaceId;
use oleaph_storage::{AppName, BucketName, KvStateOn, Medium};

use super::stand_ins::stand_in;
use crate::{Result, Space, SpaceName, Unread};

/// The prefix of every publisher's key.
const PUBLISHERS: &[u8] = b"publishers/";
/// What the name of a bucket comes after.
const BUCKET: &str = "bucket:";
const LIST: &str = "list";
const ADD: &str = "add";
const REMOVE: &str = "remove";

/// A publisher, and the app whose versions it puts in place.
///
/// Its text form is the app, the bucket that the app's files go to, if it has
/// any, and the publisher, such as `shop bucket:site github
/// https://token.actions.githubusercontent.com 123 45
/// .github/workflows/deploy.yml live branch:main`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Enrolment {
    app: AppName,
    bucket: Option<BucketName>,
    publisher: Publisher,
}

impl Enrolment {
    /// `publisher`, for versions of `app`.
    #[must_use]
    pub const fn new(app: AppName, publisher: Publisher) -> Self {
        Self {
            app,
            bucket: None,
            publisher,
        }
    }

    /// The same, whose versions may have files, which go to `bucket`.
    #[must_use]
    pub fn with_files(self, bucket: BucketName) -> Self {
        Self {
            bucket: Some(bucket),
            ..self
        }
    }

    /// The app.
    #[must_use]
    pub const fn app(&self) -> &AppName {
        &self.app
    }

    /// The app that what `right` says is done to: the publisher's own, or the
    /// one that stands in for it for a pull request, unless its name were too
    /// long.
    #[must_use]
    pub fn app_for(&self, right: Right) -> Option<AppName> {
        match right {
            Right::PullRequest(number) | Right::Closing(number) => stand_in(&self.app, number),
            Right::Live | Right::Candidate | _ => Some(self.app.clone()),
        }
    }

    /// The bucket that its files go to, if its versions may have any.
    #[must_use]
    pub const fn bucket(&self) -> Option<&BucketName> {
        self.bucket.as_ref()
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
    /// Those of `space` that the meta shard's replica whose keys are `kv`
    /// applied: there may be newer ones.
    ///
    /// # Errors
    ///
    /// When `kv` cannot be read, or a record in it does not decode.
    pub fn read<M: Medium>(
        kv: &KvStateOn<M>,
        space: SpaceId,
    ) -> std::result::Result<Self, Unread<M::Error>> {
        let (start, end) = space_keys(space);
        let held = kv.range(Bound::Included(&start), Bound::Excluded(&end));
        let held = held.map(|entry| {
            let (key, value) = entry.map_err(Unread::Medium)?;
            Ok(enrolled(space, &key, &value)?)
        });
        held.collect::<std::result::Result<_, _>>().map(Self)
    }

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
        write!(f, "{} ", self.app)?;
        if let Some(bucket) = &self.bucket {
            write!(f, "{BUCKET}{bucket} ")?;
        }
        write!(f, "{}", self.publisher)
    }
}

impl FromStr for Enrolment {
    type Err = BadEnrolment;

    fn from_str(text: &str) -> std::result::Result<Self, BadEnrolment> {
        let (app, rest) = text.split_once(' ').ok_or(BadEnrolment)?;
        let (bucket, publisher) = match rest.strip_prefix(BUCKET) {
            Some(rest) => {
                let (bucket, publisher) = rest.split_once(' ').ok_or(BadEnrolment)?;
                let bucket = bucket.parse().map_err(|_| BadEnrolment)?;
                (Some(bucket), publisher)
            }
            None => (None, rest),
        };
        Ok(Self {
            app: app.parse().map_err(|_| BadEnrolment)?,
            bucket,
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

/// The publisher `id` that `txn` reads of `space`, if it is one.
pub(crate) fn one(
    txn: &mut impl Transaction,
    space: SpaceId,
    id: PublisherId,
) -> Result<Option<Enrolment>> {
    let Some(record) = txn.get(&publisher_key(space, id))? else {
        return Ok(None);
    };
    let enrolment = std::str::from_utf8(&record).ok();
    let enrolment = enrolment.and_then(|text| text.parse().ok());
    Ok(Some(enrolment.ok_or(DecodeError::Invalid)?))
}

/// The publishers `txn` reads of `space`.
pub(crate) fn read(txn: &mut impl Transaction, space: SpaceId) -> Result<Publishers> {
    let (start, end) = space_keys(space);
    let held = txn.range(Bound::Included(&start), Bound::Excluded(&end))?;
    let held = held.iter().map(|(key, value)| enrolled(space, key, value));
    let publishers: std::result::Result<_, _> = held.collect();
    Ok(Publishers(publishers?))
}

/// The publisher of `space` that is recorded as `value` at `key`.
fn enrolled(
    space: SpaceId,
    key: &[u8],
    value: &[u8],
) -> std::result::Result<(PublisherId, Enrolment), DecodeError> {
    let id = key.strip_prefix(space_key(space).as_slice());
    let id = id.and_then(|id| id.try_into().ok());
    let id = id.ok_or(DecodeError::Invalid)?;
    Ok((PublisherId::new(id), super::spelled(value)?))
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

/// The keys that those of the publishers of the space `space` are between.
fn space_keys(space: SpaceId) -> (Vec<u8>, Vec<u8>) {
    let start = space_key(space);
    let end = [start.as_slice(), &[u8::MAX; 17]].concat();
    (start, end)
}

/// The key of the publisher `id` of the space `space`.
fn publisher_key(space: SpaceId, id: PublisherId) -> Vec<u8> {
    [space_key(space).as_slice(), id.as_bytes()].concat()
}

/// What [`enrol`](crate::remote::client::enrol) did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Enrolled {
    /// These are the space's publishers from now on.
    Enrolled(Space, Publishers),
    /// Another publisher of the space has the number. Nothing changed.
    Taken(Space),
    /// Whoever asked is no controller of the space. Nothing changed.
    Uncontrolled(Space),
    /// A Byzantine fault tolerant space's publishers are not recorded here.
    /// Nothing changed.
    Unrecorded(Space),
    /// There is no space of this name. Nothing changed.
    Unknown(SpaceName),
}

const ENROLLED: u8 = 1;
const TAKEN: u8 = 2;
const UNKNOWN: u8 = 3;
const UNRECORDED: u8 = 4;
const UNCONTROLLED: u8 = 5;

impl Enrolled {
    /// Appends
    ///
    /// ```text
    /// 1 enrolled bytes(space) bytes(publishers) | 2 taken bytes(space)
    /// 3 unknown bytes(name) | 4 unrecorded bytes(space)
    /// 5 uncontrolled bytes(space)
    /// ```
    ///
    /// # Errors
    ///
    /// When it is too long for its length to be written.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        let (tag, space) = match self {
            Self::Unknown(name) => {
                out.push(UNKNOWN);
                return put_bytes(out, name.as_str().as_bytes());
            }
            Self::Enrolled(space, _) => (ENROLLED, space),
            Self::Taken(space) => (TAKEN, space),
            Self::Unrecorded(space) => (UNRECORDED, space),
            Self::Uncontrolled(space) => (UNCONTROLLED, space),
        };
        out.push(tag);
        space.put(out)?;
        if let Self::Enrolled(_, publishers) = self {
            put_bytes(out, publishers.to_string().as_bytes())?;
        }
        Ok(())
    }

    /// Reads what [`Enrolled::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        let tag: u8 = reader.read()?;
        if tag == UNKNOWN {
            return Ok(Self::Unknown(SpaceName::from_bytes(reader.bytes()?)?));
        }
        let space = Space::decode(reader.bytes()?)?;
        Ok(match tag {
            ENROLLED => Self::Enrolled(space, super::spelled(reader.bytes()?)?),
            TAKEN => Self::Taken(space),
            UNRECORDED => Self::Unrecorded(space),
            UNCONTROLLED => Self::Uncontrolled(space),
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

#[cfg(test)]
pub(crate) mod tests;
