//! How far each shard is with a change of the format of an app's data, as its
//! leader says while one is under way.

use std::fmt;
use std::io;
use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::Transaction;
use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::{AppName, KvStateOn, Medium, Snag, Spans, Writing};

use crate::Result;
use crate::apps::{beginning, named_key, spelled};

/// The prefix of the key of what every shard said.
const LOOKED: &[u8] = b"looked/";

/// The values that a shard has yet to look at, which may be in another format
/// than the app writes there.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a shard has some left or none, and who reports has to say which"
)]
pub enum Left {
    /// There are none.
    Nothing,
    /// There are some, and it goes on with them.
    Some,
    /// There are some, and the app could not rewrite one, for this reason.
    Stopped(String),
}

const NOTHING: u8 = 0;
const GOES_ON: u8 = 1;
const STOPPED: u8 = 2;

impl Left {
    /// What the shard whose keys are in `kv` has left of the values of `app`.
    #[must_use]
    pub fn of(kv: &KvStateOn<impl Medium>, app: &AppName) -> Self {
        let Some(rewriting) = kv.rewriting(app) else {
            return Self::Nothing;
        };
        rewriting.stopped().map_or(Self::Some, |stopped| {
            let reason = String::from_utf8_lossy(stopped.reason());
            Self::Stopped(beginning(match stopped.at() {
                Snag::Value(key) => format!("at the value of `{}`: {reason}", key.escape_ascii()),
                Snag::Change(format) => format!("at the change to format {format}: {reason}"),
                _ => reason.into_owned(),
            }))
        })
    }

    /// How far with a change the shard is that has this left.
    const fn far(&self) -> Far<'_> {
        match self {
            Self::Nothing => Far::Done,
            Self::Some => Far::Rewriting,
            Self::Stopped(reason) => Far::Stopped(reason.as_str()),
        }
    }

    /// Writes `0 nothing | 1 some | 2 stopped bytes(reason)`.
    ///
    /// # Errors
    ///
    /// When the reason is too long for its prefix.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Nothing => out.push(NOTHING),
            Self::Some => out.push(GOES_ON),
            Self::Stopped(reason) => {
                out.push(STOPPED);
                put_bytes(out, reason.as_bytes())?;
            }
        }
        Ok(())
    }

    /// Reads what [`Left::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode.
    pub fn decode(reader: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            NOTHING => Self::Nothing,
            GOES_ON => Self::Some,
            STOPPED => Self::Stopped(spelled(reader.bytes()?)?),
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

/// How far a shard is with the data of an app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Look {
    /// The stamp of the records that the shard goes by, and of the last change
    /// of the format in them.
    stamp: u64,
    changed: u64,
    /// The app's keys that it holds.
    keys: Spans,
    left: Left,
}

impl Look {
    /// That a shard which holds `keys` of the app goes by the records of
    /// `writing`, with those `left` to look at.
    #[must_use]
    pub const fn new(writing: Writing, keys: Spans, left: Left) -> Self {
        Self {
            stamp: writing.stamp(),
            changed: writing.changed(),
            keys,
            left,
        }
    }

    /// The stamp of the records that the shard goes by.
    pub(super) const fn stamp(&self) -> u64 {
        self.stamp
    }

    /// The app's keys that the shard holds.
    pub(super) const fn keys(&self) -> &Spans {
        &self.keys
    }

    /// How far the shard is, where the records say `writing`.
    pub(super) const fn far(&self, writing: Writing) -> Far<'_> {
        if self.stamp < writing.stamp() {
            return Far::Behind;
        }
        self.left.far()
    }

    /// Whether the shard rewrote all of its values since the change of the
    /// format of the stamp `changed`.
    pub(super) fn is_done_with(&self, changed: u64) -> bool {
        self.changed == changed && self.left == Left::Nothing
    }

    /// Writes `stamp u64 | changed u64 | spans | left`.
    ///
    /// # Errors
    ///
    /// When a key or the reason is too long for its prefix.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.stamp.to_le_bytes());
        out.extend_from_slice(&self.changed.to_le_bytes());
        self.keys.encode(out)?;
        self.left.encode(out)
    }

    /// Reads what [`Look::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        Ok(Self {
            stamp: reader.read()?,
            changed: reader.read()?,
            keys: Spans::decode(reader)?,
            left: Left::decode(reader)?,
        })
    }
}

/// The word for it, as in `s3 rewrites`.
impl fmt::Display for Left {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.far().fmt(f)
    }
}

/// How far a shard is with a change, by the records of now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Far<'a> {
    /// It has yet to learn of the last change of the records.
    Behind,
    /// It goes by the records of now, with some values yet to look at.
    Rewriting,
    /// It has none left.
    Done,
    /// The app could not rewrite one, for this reason.
    Stopped(&'a str),
}

impl fmt::Display for Far<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Behind => f.write_str("waits for this version"),
            Self::Rewriting => f.write_str("rewrites"),
            Self::Done => f.write_str("done"),
            Self::Stopped(reason) => write!(f, "stopped {reason}"),
        }
    }
}

/// How far `shard` of a space is with the data of an app, as its leader says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Looked {
    space: SpaceId,
    app: AppName,
    shard: ShardId,
    look: Look,
}

impl Looked {
    /// That `shard` of `space` is as far as `look` says with the data of `app`.
    #[must_use]
    pub fn new((space, app): (SpaceId, AppName), shard: ShardId, look: Look) -> Self {
        Self {
            space,
            app,
            shard,
            look,
        }
    }

    /// The space and the app.
    pub(super) const fn of(&self) -> (SpaceId, &AppName) {
        (self.space, &self.app)
    }

    /// Writes `space u32 | bytes(name) | shard u64 | look`.
    ///
    /// # Errors
    ///
    /// As [`Look::encode`].
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.space.get().to_le_bytes());
        put_bytes(out, self.app.as_str().as_bytes())?;
        out.extend_from_slice(&self.shard.get().to_le_bytes());
        self.look.encode(out)
    }

    /// Reads what [`Looked::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        Ok(Self {
            space: SpaceId::new(reader.read()?),
            app: spelled(reader.bytes()?)?,
            shard: ShardId::new(reader.read()?),
            look: Look::decode(reader)?,
        })
    }
}

/// Keeps `looked` in `txn` in the place of what the shard's leader said before:
/// whether that is another.
pub(super) fn keep(txn: &mut impl Transaction, looked: &Looked) -> Result<bool> {
    let shard = looked.shard.get().to_be_bytes();
    let key = [prefix(looked.of()).as_slice(), &shard].concat();
    let mut record = Vec::new();
    looked.look.encode(&mut record)?;
    if txn.get(&key)?.as_ref() == Some(&record) {
        return Ok(false);
    }
    txn.put(key, record);
    Ok(true)
}

/// What the leaders of the app's shards said, by shard.
pub(super) fn all(
    txn: &mut impl Transaction,
    of: (SpaceId, &AppName),
) -> Result<Vec<(ShardId, Look)>> {
    let read = |(key, record): (Vec<u8>, Vec<u8>)| {
        let shard = key.last_chunk().ok_or(DecodeError::Invalid)?;
        let mut reader = Reader::new(&record);
        let look = Look::decode(&mut reader)?;
        reader.finish()?;
        Ok((ShardId::new(u64::from_be_bytes(*shard)), look))
    };
    held(txn, of)?.into_iter().map(read).collect()
}

/// Forgets it.
pub(super) fn forget(txn: &mut impl Transaction, of: (SpaceId, &AppName)) -> Result<()> {
    for (key, _) in held(txn, of)? {
        txn.delete(key);
    }
    Ok(())
}

fn held(txn: &mut impl Transaction, of: (SpaceId, &AppName)) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
    let start = prefix(of);
    let end = [start.as_slice(), &[u8::MAX; 9]].concat();
    Ok(txn.range(Bound::Included(&start), Bound::Excluded(&end))?)
}

/// What the keys of what the shards of an app said begin with. No app's name
/// has the `/` in it that ends it.
fn prefix((space, app): (SpaceId, &AppName)) -> Vec<u8> {
    [named_key(LOOKED, space, app).as_slice(), b"/"].concat()
}
