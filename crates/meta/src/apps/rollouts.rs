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
//!
//! What the shards [see](Sighting) of it decides what becomes of it when nobody
//! says: it takes its next step once its step's time is over and every shard
//! has that step, it is stopped when it fails more people than the version
//! before, and held when that one fails more than it did before, too.

use std::collections::BTreeSet;
use std::fmt;
use std::io;
use std::ops::Bound;
use std::str::FromStr;

use oleaph_changes::{Author, Change};
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::Transaction;
use oleaph_rollout::{Next, Pace, Plan, Tally, Underway};
use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::{
    AppName, Candidate, Cohort, Deadline, Debut, Digest, Edition, Editions, KvStateOn, Medium,
    Others, Share,
};

use self::seen::{Seen, Sighting};
use super::data::{self, Misfit};
use super::history::{self, Act};
use super::{editions, publications, turn};
use crate::{Result, Space, SpaceName, Unread};

pub(crate) mod seen;

/// What the key of a version on its way begins with.
const ROLLOUTS: &[u8] = b"rollout/";
/// The first key after those.
const ROLLOUTS_END: &[u8] = b"rollout0";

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
    tally: Tally,
    others: Others,
}

impl Rollout {
    fn new((candidate, live): (&Candidate, Digest), underway: Underway, seen: &Seen) -> Self {
        Self {
            turn: candidate.cohort().turn(),
            version: Edition::of(candidate.digest()),
            live: Edition::of(live),
            underway,
            tally: seen.tally(),
            others: seen.others(),
        }
    }

    /// The one of `app` of `space`, whose versions are `kept`, if one is on its
    /// way, as the meta shard's replica whose keys are `kv` applied it: it may
    /// have gone on.
    ///
    /// # Errors
    ///
    /// When `kv` cannot be read, or a record in it does not decode.
    pub fn read<M: Medium>(
        kv: &KvStateOn<M>,
        (space, app): (SpaceId, &AppName),
        kept: &Editions,
    ) -> std::result::Result<Option<Self>, Unread<M::Error>> {
        let Some(candidate) = kept.candidate() else {
            return Ok(None);
        };
        let held = |key: &[u8]| kv.get(key).map_err(Unread::Medium);
        let underway = held(&rollout_key(space, app))?.ok_or(DecodeError::Invalid)?;
        let underway = decoded(&underway)?;
        let seen = held(&seen::seen_key(space, app))?;
        let seen = Seen::of(seen.as_deref(), candidate.cohort().turn())?;
        Ok(Some(Self::new((&candidate, kept.live()), underway, &seen)))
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

    /// How many people each of the two failed.
    #[must_use]
    pub const fn tally(&self) -> Tally {
        self.tally
    }

    /// How those fare who get the version before. Once they fare worse, that
    /// stays so.
    #[must_use]
    pub const fn others(&self) -> Others {
        self.others
    }

    /// Appends `turn u64 | bytes(version) | bytes(live) | underway | tally |
    /// others`, the versions as text.
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.turn.to_le_bytes());
        for version in [self.version, self.live] {
            put_bytes(out, version.to_string().as_bytes())?;
        }
        self.underway.encode(out);
        self.tally.encode(out);
        self.others.encode(out);
        Ok(())
    }

    /// Reads what [`Rollout::encode`] wrote off the front of `reader`.
    fn decode(reader: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        Ok(Self {
            turn: reader.read()?,
            version: super::spelled(reader.bytes()?)?,
            live: super::spelled(reader.bytes()?)?,
            underway: Underway::decode(reader)?,
            tally: Tally::decode(reader)?,
            others: Others::decode(reader)?,
        })
    }
}

/// What became of a version on its way that someone steers.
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
    /// The version does not go with the format of the data that the app has, as
    /// this says. Nothing changed.
    Misfit(Space, Misfit),
}

const UNDERWAY: u8 = 1;
const SETTLED: u8 = 2;
const OVERTAKEN: u8 = 3;
const UNKEPT: u8 = 4;
const UNCONTROLLED: u8 = 5;
const UNRECORDED: u8 = 6;
const UNKNOWN: u8 = 7;
const MISFIT: u8 = 8;

impl Rolling {
    /// Appends
    ///
    /// ```text
    /// 1 underway bytes(space) rollout | 2 settled bytes(space) bytes(version)
    /// 3 overtaken bytes(space) | 4 unkept bytes(space)
    /// 5 uncontrolled bytes(space) | 6 unrecorded bytes(space)
    /// 7 unknown bytes(name) | 8 misfit bytes(space) misfit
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
            Self::Misfit(space, _) => (MISFIT, space),
        };
        out.push(tag);
        space.put(out)?;
        match self {
            Self::Underway(_, rollout) => rollout.encode(out),
            Self::Settled(_, version) => put_bytes(out, version.to_string().as_bytes()),
            Self::Misfit(_, misfit) => {
                misfit.encode(out);
                Ok(())
            }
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
            MISFIT => Self::Misfit(space, Misfit::decode(reader)?),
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
    let named = |turn: u64| kept.candidate().filter(|had| had.cohort().turn() == turn);
    match steering {
        Steering::Tell => {}
        Steering::Begin(version, plan) => {
            let Some(digest) = kept.shown(Some(*version)) else {
                return Ok(Rolling::Unkept(space));
            };
            if let Err(misfit) = begin(txn, of, (digest, plan), act)? {
                return Ok(Rolling::Misfit(space, misfit));
            }
        }
        Steering::Next(turn, nth) => {
            if named(*turn).is_none() || !go_on(txn, of, (&kept, *nth), act)? {
                return Ok(Rolling::Overtaken(space));
            }
        }
        Steering::Pace(turn, pace) => {
            let Some(candidate) = named(*turn) else {
                return Ok(Rolling::Overtaken(space));
            };
            let version = Edition::of(candidate.digest());
            pace_it(txn, of, (version, *pace), act)?;
        }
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
    let seen = seen::seen(txn, of, candidate.cohort().turn())?;
    let rollout = Rollout::new((&candidate, kept.live()), underway, &seen);
    Ok(Rolling::Underway(space, rollout))
}

/// Has the version of `digest` of an app, which keeps it, set out by `plan`,
/// by `act`. One that is on its way by the same plan already stays where it
/// is, and one that the app runs for everybody stays so. One that cannot write
/// what the version before reads does not set out.
///
/// # Errors
///
/// As [`steer`].
pub(crate) fn begin(
    txn: &mut impl Transaction,
    of: (SpaceId, &AppName),
    (digest, plan): (Digest, &Plan),
    act: &Act,
) -> Result<std::result::Result<(), Misfit>> {
    let Some(kept) = editions(txn, of.0, of.1)? else {
        return Ok(Ok(()));
    };
    let has_begun = kept.candidate().is_some_and(|had| had.digest() == digest)
        && underway(txn, of)?.is_some_and(|underway| underway.goes_by(plan));
    let Some(underway) = Underway::new(plan.clone(), moment(act)).filter(|_| !has_begun) else {
        return Ok(Ok(()));
    };
    let share = underway.step().share();
    let turn_of_it = publications::next(txn, of)?;
    let mut begun = kept.clone();
    if begun.begin(Candidate::new(digest, Cohort::new(turn_of_it, share))) {
        if let Err(misfit) = data::beside(txn, of, (&kept, digest))? {
            return Ok(Err(misfit));
        }
        let change = (Change::Shared(share), digest);
        turn(txn, of, (Some(&kept), &begun), change, act)?;
        put(txn, of, &underway);
    }
    Ok(Ok(()))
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
        if widened.candidate().is_none() {
            // It could write what the app does as it set out, and no other
            // format came since.
            let Ok(turned) = data::turned(txn, of, widened, Debut::Live)? else {
                return Ok(false);
            };
            widened = turned;
        }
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
        data::alone(txn, of, &stopped)?;
        turn(txn, of, (Some(kept), &stopped), change, act)?;
    }
    Ok(())
}

/// Has `version` of an app, which is on its way, go on by itself or not, by
/// `act`.
fn pace_it(
    txn: &mut impl Transaction,
    of: (SpaceId, &AppName),
    (version, pace): (Edition, Pace),
    act: &Act,
) -> Result<()> {
    let Some(underway) = underway(txn, of)?.filter(|underway| underway.pace() != pace) else {
        return Ok(());
    };
    put(txn, of, &underway.paced(pace));
    let change = match pace {
        Pace::Held => Change::Held,
        Pace::Going => Change::Resumed,
    };
    history::note(txn, of, (change, version), act)
}

/// Adds in `txn` what a replica saw of a version on its way to what was seen
/// of it before, at `now`, in seconds since 1970: whether that changes
/// anything.
///
/// A version that fails more people than the one before, for all that was
/// seen, is stopped. One is held once the version before fails more than
/// before too, as whom each fails says nothing then; if someone has it go on,
/// it is not held again.
///
/// # Errors
///
/// As [`steer`].
pub(crate) fn sight(txn: &mut impl Transaction, sighting: &Sighting, now: u64) -> Result<bool> {
    let (space, app) = sighting.of();
    let of = (space, app);
    let Some(kept) = editions(txn, space, app)? else {
        return Ok(false);
    };
    let candidate = kept.candidate();
    let Some(candidate) = candidate.filter(|had| had.cohort().turn() == sighting.turn()) else {
        return Ok(false);
    };
    let before = seen::seen(txn, of, candidate.cohort().turn())?;
    let mut after = before.clone();
    after.join(sighting);
    if after == before {
        return Ok(false);
    }
    seen::put(txn, of, &after);
    let act = Act::new(Author::Rollout(after.tally()), now);
    if after.is_failing() {
        stop(txn, of, &kept, &act)?;
    } else if after.others() != before.others() {
        let version = Edition::of(candidate.digest());
        pace_it(txn, of, (version, Pace::Held), &act)?;
    }
    Ok(true)
}

/// Has the version of an app that is on its way take its next step in `txn`
/// at `now`, in seconds since 1970, if the time of the one it is at is over
/// and each of `shards`, those of the space, has that one: whether it does.
///
/// # Errors
///
/// As [`steer`].
pub(crate) fn advance(
    txn: &mut impl Transaction,
    of: (SpaceId, &AppName),
    shards: &BTreeSet<ShardId>,
    now: u64,
) -> Result<bool> {
    let (Some(kept), Some(underway)) = (editions(txn, of.0, of.1)?, underway(txn, of)?) else {
        return Ok(false);
    };
    let Some(candidate) = kept.candidate() else {
        return Ok(false);
    };
    let seen = seen::seen(txn, of, candidate.cohort().turn())?;
    let act = Act::new(Author::Rollout(seen.tally()), now);
    if !is_over(&underway, moment(&act)) || !seen.is_everywhere(shards, candidate.cohort().share())
    {
        return Ok(false);
    }
    go_on(txn, of, (&kept, underway.nth()), &act)
}

/// Whether the time of the step that a version is at is over at `now`, and it
/// goes on by itself.
fn is_over(underway: &Underway, now: Deadline) -> bool {
    underway.over().is_some_and(|over| over <= now)
}

/// The apps of the spaces that `kv`, the state of the meta shard, records with
/// a version on its way whose step's time is over at `now`.
///
/// # Errors
///
/// When the medium fails, or a record does not decode.
pub fn due<M: Medium>(
    kv: &KvStateOn<M>,
    now: Deadline,
) -> std::result::Result<Vec<(SpaceId, AppName)>, Unread<M::Error>> {
    let mut due = Vec::new();
    for entry in kv.range(Bound::Included(ROLLOUTS), Bound::Excluded(ROLLOUTS_END)) {
        let (key, record) = entry.map_err(Unread::Medium)?;
        if is_over(&Underway::decode(&mut Reader::new(&record))?, now) {
            due.push(super::named_in(&key, ROLLOUTS)?);
        }
    }
    Ok(due)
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
    let record = txn.get(&rollout_key(space, app))?;
    Ok(record.map(|record| decoded(&record)).transpose()?)
}

/// What the `record` of a version on its way says.
fn decoded(record: &[u8]) -> std::result::Result<Underway, DecodeError> {
    let mut reader = Reader::new(record);
    let underway = Underway::decode(&mut reader)?;
    reader.finish()?;
    Ok(underway)
}

fn put(txn: &mut impl Transaction, (space, app): (SpaceId, &AppName), underway: &Underway) {
    let mut record = Vec::new();
    underway.encode(&mut record);
    txn.put(rollout_key(space, app), record);
}

/// Has no version of `app` be on its way in the records of `space`.
pub(super) fn forget(txn: &mut impl Transaction, space: SpaceId, app: &AppName) {
    txn.delete(rollout_key(space, app));
    seen::forget(txn, space, app);
}

fn rollout_key(space: SpaceId, app: &AppName) -> Vec<u8> {
    super::named_key(ROLLOUTS, space, app)
}

#[cfg(test)]
pub(crate) mod tests;
