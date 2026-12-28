//! Apps that are installed for the first time, each of which is set up before
//! it takes a call: what `specs/setup/setup.qnt` says of the records.
//!
//! ```text
//! starts/<id u32 BE>        how many first installs the space had, u64 LE
//! config/<id u32 BE><name>  what the app's setup is told
//! failed/<id u32 BE><name>  why the app's last first install failed, as text
//! ```
//!
//! A first install records the app as [`Start::Starting`], by a number that no
//! other install of the space has. The shard that holds the app's first key
//! sets it up, and its leader says what came of that here, by that number: the
//! app runs from then on, or it is not installed and its operator reads why.
//! What is said of an install that another one replaced changes nothing.

use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::Transaction;
use oleaph_shard::SpaceId;
use oleaph_storage::{AppName, Config, Digest, Editions, Start};

use super::data::{self, Unreadable};
use super::{app_key, editions, named_key, spelled, versions};
use crate::Result;

/// The prefix of the key of every space's count of first installs.
const STARTS: &[u8] = b"starts/";
/// The prefix of every app's config's key.
pub(super) const CONFIGS: &[u8] = b"config/";
/// The first key after every app's config's.
pub(super) const CONFIGS_END: &[u8] = b"config0";
/// The prefix of the key of why every app failed.
pub(super) const FAILED: &[u8] = b"failed/";
/// The first key after those.
pub(super) const FAILED_END: &[u8] = b"failed0";

/// The most bytes of a reason that are kept.
const MOST_TOLD: usize = 4096;

/// What came of setting an app up.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a setup ends or it fails, and who reports one has to say which"
)]
pub enum Came {
    /// The app is set up, and takes calls on the shard that did it.
    Up,
    /// The setup failed for this reason, and the shard kept nothing of it.
    Failed(String),
}

/// What the leader of the shard that holds an app's first key says came of
/// setting the app up there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Started {
    space: SpaceId,
    app: AppName,
    number: u64,
    came: Came,
}

/// How far the first install of an app is.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Progress {
    /// The app is not installed.
    Absent,
    /// It is to be set up yet.
    Starting,
    /// It is set up.
    Running,
    /// It is not installed: its setup failed last time, for this reason.
    Failed(String),
}

const UP: u8 = 0;
const DOWN: u8 = 1;
const ABSENT: u8 = 2;
const STARTING: u8 = 3;

impl Progress {
    /// Writes `0 running | 1 failed bytes(reason) | 2 absent | 3 starting`.
    ///
    /// # Errors
    ///
    /// When the reason is too long for its prefix.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Running => out.push(UP),
            Self::Failed(reason) => {
                out.push(DOWN);
                put_bytes(out, reason.as_bytes())?;
            }
            Self::Absent => out.push(ABSENT),
            Self::Starting => out.push(STARTING),
        }
        Ok(())
    }

    /// Reads what [`Progress::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            UP => Self::Running,
            DOWN => Self::Failed(spelled(reader.bytes()?)?),
            ABSENT => Self::Absent,
            STARTING => Self::Starting,
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

/// As much of `reason` as is kept.
pub(super) fn beginning(mut reason: String) -> String {
    let ends = |at: &usize| reason.is_char_boundary(*at);
    let end = (0..=MOST_TOLD).rev().find(ends);
    reason.truncate(end.unwrap_or(0));
    reason
}

impl Started {
    /// That `came` of the install `number` of `app` in `space`: of a reason,
    /// its beginning.
    #[must_use]
    pub fn new((space, app): (SpaceId, AppName), number: u64, came: Came) -> Self {
        let came = match came {
            Came::Up => Came::Up,
            Came::Failed(reason) => Came::Failed(beginning(reason)),
        };
        Self {
            space,
            app,
            number,
            came,
        }
    }

    /// Writes `space u32 | bytes(name) | number u64 | (0 up | 1 failed
    /// bytes(reason))`.
    ///
    /// # Errors
    ///
    /// When the reason is too long for its prefix.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.space.get().to_le_bytes());
        put_bytes(out, self.app.as_str().as_bytes())?;
        out.extend_from_slice(&self.number.to_le_bytes());
        match &self.came {
            Came::Up => out.push(UP),
            Came::Failed(reason) => {
                out.push(DOWN);
                put_bytes(out, reason.as_bytes())?;
            }
        }
        Ok(())
    }

    /// Reads what [`Started::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        let space = SpaceId::new(reader.read()?);
        let app = spelled(reader.bytes()?)?;
        let number = reader.read()?;
        let came = match reader.read::<u8>()? {
            UP => Came::Up,
            DOWN => Came::Failed(spelled(reader.bytes()?)?),
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self::new((space, app), number, came))
    }
}

/// The versions of `app`, which `space` does not run yet, at its first install
/// of `live`, in place of `kept`, which is not set up, if there is any.
pub(super) fn begin(
    txn: &mut impl Transaction,
    (space, app): (SpaceId, &AppName),
    (kept, live): (Option<&Editions>, Digest),
) -> Result<std::result::Result<Editions, Unreadable>> {
    let key = [STARTS, &space.get().to_be_bytes()].concat();
    let count = match txn.get(&key)? {
        None => 0,
        Some(count) => u64::from_le_bytes(count.try_into().map_err(|_| DecodeError::Invalid)?),
    };
    let number = count.saturating_add(1);
    let writing = match data::begin(txn, (space, app), (kept, live), number)? {
        Ok(writing) => writing,
        Err(unreadable) => return Ok(Err(unreadable)),
    };
    txn.put(key, number.to_le_bytes());
    txn.delete(failed_key(space, app));
    let begun = Editions::new(live).at(Start::Starting(number));
    Ok(Ok(begun.writes(writing)))
}

/// Records in `txn` what `started` says: whether that is news.
///
/// # Errors
///
/// When the versions of the app do not read.
pub(crate) fn settle(txn: &mut impl Transaction, started: &Started) -> Result<bool> {
    let (space, app) = (started.space, &started.app);
    let Some(kept) = editions(txn, space, app)? else {
        return Ok(false);
    };
    if kept.start() != Start::Starting(started.number) {
        return Ok(false);
    }
    match &started.came {
        Came::Up => {
            data::began(txn, (space, app), &kept)?;
            txn.put(app_key(space, app), versions(&kept.at(Start::Running)));
        }
        Came::Failed(reason) => {
            txn.delete(app_key(space, app));
            txn.put(failed_key(space, app), reason.as_bytes());
        }
    }
    Ok(true)
}

/// How far the first install of `app` in `space` is, by what `txn` reads.
pub(crate) fn progress(
    txn: &mut impl Transaction,
    (space, app): (SpaceId, &AppName),
) -> Result<Progress> {
    if let Some(kept) = editions(txn, space, app)? {
        return Ok(match kept.start() {
            Start::Running => Progress::Running,
            Start::Starting(_) => Progress::Starting,
        });
    }
    let failed = txn.get(&failed_key(space, app))?;
    Ok(match failed {
        Some(reason) => Progress::Failed(spelled(&reason)?),
        None => Progress::Absent,
    })
}

/// Has the setup of `other` told what that of `app` is.
pub(super) fn lend(
    txn: &mut impl Transaction,
    space: SpaceId,
    (app, other): (&AppName, &AppName),
) -> Result<()> {
    let key = named_key(CONFIGS, space, other);
    match txn.get(&named_key(CONFIGS, space, app))? {
        Some(config) => txn.put(key, config),
        None => txn.delete(key),
    }
    Ok(())
}

/// Records in `txn` what the setup of `app` is told.
pub(super) fn tell(txn: &mut impl Transaction, (space, app): (SpaceId, &AppName), config: &Config) {
    let key = named_key(CONFIGS, space, app);
    if *config == Config::default() {
        txn.delete(key);
    } else {
        txn.put(key, config.bytes());
    }
}

/// Forgets in `txn` what `app` was told and why it failed.
pub(super) fn forget(txn: &mut impl Transaction, (space, app): (SpaceId, &AppName)) {
    txn.delete(named_key(CONFIGS, space, app));
    txn.delete(failed_key(space, app));
}

/// The config a record holds: some, since an app told nothing keeps no record.
pub(super) fn told(bytes: &[u8]) -> std::result::Result<Config, DecodeError> {
    Config::new(bytes)
        .ok()
        .filter(|config| *config != Config::default())
        .ok_or(DecodeError::Invalid)
}

/// The key of why the app `app` of the space `space` failed.
fn failed_key(space: SpaceId, app: &AppName) -> Vec<u8> {
    named_key(FAILED, space, app)
}

#[cfg(test)]
pub(crate) mod tests;
