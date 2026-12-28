//! New versions of the apps of a crash fault tolerant space on their way to
//! everybody, some people first: what `specs/rollout/rollout.qnt` says of a
//! ledger, which the meta shard is here.
//!
//! ```text
//! rollout/<space u32 BE><app>  the plan, and the step that the app's
//!                              candidate is at, as [`Underway::encode`] says
//! ```
//!
//! The record is there as long as the app's versions name a candidate: whatever
//! ends one deletes it, in the same transaction. A candidate has the number
//! that the count of the changes of the app's live version came to with it,
//! its turn, which no other has: whoever steers one says its turn, and never
//! moves a later one by mistake.

use std::fmt;
use std::io;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::Transaction;
use oleaph_rollout::{Next, Pace, Plan, Underway};
use oleaph_shard::SpaceId;
use oleaph_storage::{AppName, Candidate, Deadline, Digest, Edition, Editions, Share};

use super::history::{Act, Change};
use super::{editions, publications, turn};
use crate::{Result, Space, SpaceName};

/// What the key of a version on its way begins with.
const ROLLOUTS: &[u8] = b"rollout/";

const TELL: &str = "tell";
const BEGIN: &str = "begin";
const NEXT: &str = "next";
const HOLD: &str = "hold";
const RESUME: &str = "resume";
const STOP: &str = "stop";

/// What is to become of the version of an app that is on its way to everybody.
///
/// Its text form is `tell`, `begin <version> <plan>`, `next <turn> <step>`,
/// `hold <turn>`, `resume <turn>` or `stop <turn>`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Steering {
    /// Nothing: it is only told.
    Tell,
    /// This version, which the app keeps, sets out by the plan, instead of
    /// another that was on its way.
    Begin(Edition, Plan),
    /// The one of this turn takes the step after the one of this number, now.
    Next(u64, u8),
    /// The one of this turn goes on by itself, or does not.
    Pace(u64, Pace),
    /// The one of this turn goes to nobody any more.
    Stop(u64),
}

/// The text does not say what is to become of a version on its way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not what is to become of a version on its way")]
#[non_exhaustive]
pub struct BadSteering;

impl fmt::Display for Steering {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Tell => f.write_str(TELL),
            Self::Begin(version, plan) => write!(f, "{BEGIN} {version} {plan}"),
            Self::Next(turn, nth) => write!(f, "{NEXT} {turn} {nth}"),
            Self::Pace(turn, Pace::Held) => write!(f, "{HOLD} {turn}"),
            Self::Pace(turn, Pace::Going) => write!(f, "{RESUME} {turn}"),
            Self::Stop(turn) => write!(f, "{STOP} {turn}"),
        }
    }
}

impl FromStr for Steering {
    type Err = BadSteering;

    fn from_str(text: &str) -> std::result::Result<Self, BadSteering> {
        let steering = || {
            let Some((verb, rest)) = text.split_once(' ') else {
                return (text == TELL).then_some(Self::Tell);
            };
            Some(match verb {
                BEGIN => {
                    let (version, plan) = rest.split_once(' ')?;
                    Self::Begin(version.parse().ok()?, plan.parse().ok()?)
                }
                NEXT => {
                    let (turn, nth) = rest.split_once(' ')?;
                    Self::Next(turn.parse().ok()?, nth.parse().ok()?)
                }
                HOLD => Self::Pace(rest.parse().ok()?, Pace::Held),
                RESUME => Self::Pace(rest.parse().ok()?, Pace::Going),
                STOP => Self::Stop(rest.parse().ok()?),
                _ => return None,
            })
        };
        steering().ok_or(BadSteering)
    }
}

/// A version of an app on its way to everybody.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rollout {
    turn: u64,
    version: Edition,
    live: Edition,
    underway: Underway,
}

impl Rollout {
    fn new(candidate: &Candidate, live: Digest, underway: Underway) -> Self {
        Self {
            turn: candidate.turn(),
            version: Edition::of(candidate.digest()),
            live: Edition::of(live),
            underway,
        }
    }

    /// Its number, which no other of the app has.
    #[must_use]
    pub const fn turn(&self) -> u64 {
        self.turn
    }

    /// The version that some people get.
    #[must_use]
    pub const fn version(&self) -> Edition {
        self.version
    }

    /// The version that the others get.
    #[must_use]
    pub const fn live(&self) -> Edition {
        self.live
    }

    /// The plan, and how far it is.
    #[must_use]
    pub const fn underway(&self) -> &Underway {
        &self.underway
    }

    /// Appends `turn u64 | bytes(version) | bytes(live) | underway`, the
    /// versions as text.
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.turn.to_le_bytes());
        for version in [self.version, self.live] {
            put_bytes(out, version.to_string().as_bytes())?;
        }
        self.underway.encode(out);
        Ok(())
    }

    /// Reads what [`Rollout::encode`] wrote off the front of `reader`.
    fn decode(reader: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        Ok(Self {
            turn: reader.read()?,
            version: super::spelled(reader.bytes()?)?,
            live: super::spelled(reader.bytes()?)?,
            underway: Underway::decode(reader)?,
        })
    }
}

/// What [`steer`](crate::client::steer) did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Rolling {
    /// This is on its way from now on.
    Underway(Space, Rollout),
    /// None is on its way: the app runs this one for everybody.
    Settled(Space, Edition),
    /// The version named is on its way no more, or at another step. Nothing
    /// changed.
    Overtaken(Space),
    /// The space has no such app, or it keeps no such version. Nothing
    /// changed.
    Unkept(Space),
    /// Whoever asked is no controller of the space. Nothing changed.
    Uncontrolled(Space),
    /// A Byzantine fault tolerant space's versions are not recorded here.
    /// Nothing changed.
    Unrecorded(Space),
    /// There is no space of this name. Nothing changed.
    Unknown(SpaceName),
}

const UNDERWAY: u8 = 1;
const SETTLED: u8 = 2;
const OVERTAKEN: u8 = 3;
const UNKEPT: u8 = 4;
const UNCONTROLLED: u8 = 5;
const UNRECORDED: u8 = 6;
const UNKNOWN: u8 = 7;

impl Rolling {
    /// Appends
    ///
    /// ```text
    /// 1 underway bytes(space) rollout | 2 settled bytes(space) bytes(version)
    /// 3 overtaken bytes(space) | 4 unkept bytes(space)
    /// 5 uncontrolled bytes(space) | 6 unrecorded bytes(space)
    /// 7 unknown bytes(name)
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
            Self::Underway(space, _) => (UNDERWAY, space),
            Self::Settled(space, _) => (SETTLED, space),
            Self::Overtaken(space) => (OVERTAKEN, space),
            Self::Unkept(space) => (UNKEPT, space),
            Self::Uncontrolled(space) => (UNCONTROLLED, space),
            Self::Unrecorded(space) => (UNRECORDED, space),
        };
        out.push(tag);
        space.put(out)?;
        match self {
            Self::Underway(_, rollout) => rollout.encode(out),
            Self::Settled(_, version) => put_bytes(out, version.to_string().as_bytes()),
            Self::Overtaken(_)
            | Self::Unkept(_)
            | Self::Uncontrolled(_)
            | Self::Unrecorded(_)
            | Self::Unknown(_) => Ok(()),
        }
    }

    /// Reads what [`Rolling::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        let tag: u8 = reader.read()?;
        if tag == UNKNOWN {
            return Ok(Self::Unknown(SpaceName::from_bytes(reader.bytes()?)?));
        }
        let space = Space::decode(reader.bytes()?)?;
        Ok(match tag {
            UNDERWAY => Self::Underway(space, Rollout::decode(reader)?),
            SETTLED => Self::Settled(space, super::spelled(reader.bytes()?)?),
            OVERTAKEN => Self::Overtaken(space),
            UNKEPT => Self::Unkept(space),
            UNCONTROLLED => Self::Uncontrolled(space),
            UNRECORDED => Self::Unrecorded(space),
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

/// Does with the version of `app` that is on its way in `space` what
/// `steering` says, in `txn`, by `act`.
///
/// # Errors
///
/// When the versions of the app do not read, or its rollout does not.
pub(crate) fn steer(
    txn: &mut impl Transaction,
    (space, app): (Space, &AppName),
    steering: &Steering,
    act: &Act,
) -> Result<Rolling> {
    let of = (space.id(), app);
    let Some(kept) = editions(txn, space.id(), app)? else {
        return Ok(Rolling::Unkept(space));
    };
    let named = |turn: u64| kept.candidate().filter(|had| had.turn() == turn);
    match steering {
        Steering::Tell => {}
        Steering::Begin(version, plan) => {
            let Some(digest) = kept.named(*version) else {
                return Ok(Rolling::Unkept(space));
            };
            begin(txn, of, (digest, plan), act)?;
        }
        Steering::Next(turn, nth) => {
            if named(*turn).is_none() || !go_on(txn, of, (&kept, *nth), act)? {
                return Ok(Rolling::Overtaken(space));
            }
        }
        Steering::Pace(turn, pace) => match named(*turn).and(underway(txn, of)?) {
            Some(underway) => put(txn, of, &underway.paced(*pace)),
            None => return Ok(Rolling::Overtaken(space)),
        },
        Steering::Stop(turn) => {
            if named(*turn).is_none() {
                return Ok(Rolling::Overtaken(space));
            }
            stop(txn, of, &kept, act)?;
        }
    }
    told(txn, space, app)
}

/// What is on its way of `app` in `space`, as `txn` reads it.
fn told(txn: &mut impl Transaction, space: Space, app: &AppName) -> Result<Rolling> {
    let of = (space.id(), app);
    let Some(kept) = editions(txn, space.id(), app)? else {
        return Ok(Rolling::Unkept(space));
    };
    let Some(candidate) = kept.candidate() else {
        return Ok(Rolling::Settled(space, Edition::of(kept.live())));
    };
    // The two are written together.
    let underway = underway(txn, of)?.ok_or(DecodeError::Invalid)?;
    let rollout = Rollout::new(&candidate, kept.live(), underway);
    Ok(Rolling::Underway(space, rollout))
}

/// Has the version of `digest` of an app, which keeps it, set out by `plan`,
/// by `act`. One that is on its way by the same plan already stays where it
/// is, and one that the app runs for everybody stays so.
///
/// # Errors
///
/// As [`steer`].
pub(crate) fn begin(
    txn: &mut impl Transaction,
    of: (SpaceId, &AppName),
    (digest, plan): (Digest, &Plan),
    act: &Act,
) -> Result<()> {
    let Some(kept) = editions(txn, of.0, of.1)? else {
        return Ok(());
    };
    let has_begun = kept.candidate().is_some_and(|had| had.digest() == digest)
        && underway(txn, of)?.is_some_and(|underway| underway.plan() == plan);
    let Some(underway) = Underway::new(plan.clone(), moment(act)).filter(|_| !has_begun) else {
        return Ok(());
    };
    let share = underway.step().share();
    let turn_of_it = publications::next(txn, of)?;
    let mut begun = kept.clone();
    if begun.begin(Candidate::new(digest, turn_of_it, share)) {
        let change = (Change::Shared(share), digest);
        turn(txn, of, (Some(&kept), &begun), change, act)?;
        put(txn, of, &underway);
    }
    Ok(())
}

/// Moves the candidate of `kept` on from the step `nth`, by `act`: whether it
/// was at that.
fn go_on(
    txn: &mut impl Transaction,
    of: (SpaceId, &AppName),
    (kept, nth): (&Editions, u8),
    act: &Act,
) -> Result<bool> {
    let (Some(mut underway), Some(candidate)) = (underway(txn, of)?, kept.candidate()) else {
        return Ok(false);
    };
    let Ok(next) = underway.go_on(nth, moment(act)) else {
        return Ok(false);
    };
    let share = match next {
        Next::Some(share) => share,
        Next::Everybody => Share::EVERYBODY,
    };
    let mut widened = kept.clone();
    if widened.widen(share) {
        let change = (Change::Shared(share), candidate.digest());
        turn(txn, of, (Some(kept), &widened), change, act)?;
        if next != Next::Everybody {
            put(txn, of, &underway);
        }
    }
    Ok(true)
}

/// Gives the candidate of `kept` to nobody any more, by `act`.
fn stop(
    txn: &mut impl Transaction,
    of: (SpaceId, &AppName),
    kept: &Editions,
    act: &Act,
) -> Result<()> {
    let mut stopped = kept.clone();
    if let Some(candidate) = kept.candidate().filter(|_| stopped.stop()) {
        let change = (Change::Stopped, candidate.digest());
        turn(txn, of, (Some(kept), &stopped), change, act)?;
    }
    Ok(())
}

/// When `act` is done, as a plan counts time.
const fn moment(act: &Act) -> Deadline {
    Deadline::from_millis(act.at().saturating_mul(1_000))
}

/// How far the version of an app is that is on its way.
fn underway(
    txn: &mut impl Transaction,
    (space, app): (SpaceId, &AppName),
) -> Result<Option<Underway>> {
    let Some(record) = txn.get(&rollout_key(space, app))? else {
        return Ok(None);
    };
    let mut reader = Reader::new(&record);
    let underway = Underway::decode(&mut reader)?;
    reader.finish()?;
    Ok(Some(underway))
}

fn put(txn: &mut impl Transaction, (space, app): (SpaceId, &AppName), underway: &Underway) {
    let mut record = Vec::new();
    underway.encode(&mut record);
    txn.put(rollout_key(space, app), record);
}

/// Has no version of `app` be on its way in the records of `space`.
pub(super) fn forget(txn: &mut impl Transaction, space: SpaceId, app: &AppName) {
    txn.delete(rollout_key(space, app));
}

fn rollout_key(space: SpaceId, app: &AppName) -> Vec<u8> {
    super::named_key(ROLLOUTS, space, app)
}

#[cfg(test)]
pub(crate) mod tests;
