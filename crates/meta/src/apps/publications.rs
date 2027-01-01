//! Versions that publishers put of the apps of a crash fault tolerant space,
//! by the tokens of their jobs: what `specs/publish/publish.qnt` says of a
//! ledger, which the meta shard is here.
//!
//! ```text
//! turns/<space u32 BE><app>    how often the app's live version changed, u64
//! passes/<space u32 BE><token> until when the token's pass holds and is kept,
//!                              u64 each, and whether its version is in place
//! ```
//!
//! A node checks a job's token, and that its publisher may do what it asks:
//! [`Admission::of`]. The meta shard's leader, which believes the nodes,
//! does the rest. It takes a token once, while it holds, and gives it a pass
//! that lasts [`LIFE`], for the version to arrive in. Then it puts the version
//! in place, if the publisher is one still, and, for one to go live, if the
//! live version has changed as often as the job knew of. One may go to some
//! people first, by a [plan](super::rollouts). A version for a pull request
//! goes to the app's [stand-in](super::data::stand_ins) instead, if there is room for
//! one.

use std::io;
use std::ops::Bound;
use std::time::{SystemTime, UNIX_EPOCH};

use oleaph_changes::Author;
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::Transaction;
use oleaph_jobs::{Ask, Origin, PublisherId, Refused, Right, Vouched};
use oleaph_rollout::Plan;
use oleaph_shard::SpaceId;
use oleaph_storage::{AppName, Debut, Digest};

use super::bodies::Consignment;
use super::data::stand_ins::{self, Room, Tenure};
use super::history::Act;
use super::publishers::{self, Enrolment};
use super::{Installing, editions, named_key};
use crate::{Result, Space};

/// What the key of how often an app's live version changed begins with.
const TURNS: &[u8] = b"turns/";
/// What the key of a pass begins with.
const PASSES: &[u8] = b"passes/";
/// For how many seconds a pass holds once its token was taken.
pub(crate) const LIFE: u64 = 15 * 60;

/// A version that a job puts, by a token that a node checked: what
/// [`Admission::brings`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Publication {
    publisher: PublisherId,
    token: Slip,
    origin: Origin,
    deed: Deed,
}

/// What a job does.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Deed {
    /// It puts a version of the publisher's app, after this many changes of
    /// the live one.
    Version { turn: u64, consignment: Consignment },
    /// It puts one to be tried, after as many, and has it set out by the plan
    /// at once.
    Rollout {
        turn: u64,
        plan: Plan,
        consignment: Consignment,
    },
    /// It puts a version of the app's stand-in for a pull request.
    StandIn {
        number: u64,
        consignment: Consignment,
    },
    /// It removes that.
    Closing { number: u64 },
}

const VERSION: u8 = 1;
const STAND_IN: u8 = 2;
const CLOSING: u8 = 3;
const ROLLOUT: u8 = 4;

impl Deed {
    /// Which app this is done to, for a publisher of `app`: none if its name
    /// is too long.
    fn done_to(&self, app: &AppName) -> Option<AppName> {
        match self {
            Self::Version { .. } | Self::Rollout { .. } => Some(app.clone()),
            Self::StandIn { number, .. } | Self::Closing { number } => app.stand_in(*number),
        }
    }

    /// The version it brings, if it brings any.
    const fn consignment(&self) -> Option<&Consignment> {
        match self {
            Self::Version { consignment, .. }
            | Self::Rollout { consignment, .. }
            | Self::StandIn { consignment, .. } => Some(consignment),
            Self::Closing { .. } => None,
        }
    }

    /// Appends `1 version turn u64 consignment | 2 stand-in number u64
    /// consignment | 3 closing number u64 | 4 rollout turn u64 plan
    /// consignment`.
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        let (tag, number) = match self {
            Self::Version { turn, .. } => (VERSION, turn),
            Self::StandIn { number, .. } => (STAND_IN, number),
            Self::Closing { number } => (CLOSING, number),
            Self::Rollout { turn, .. } => (ROLLOUT, turn),
        };
        out.push(tag);
        out.extend_from_slice(&number.to_le_bytes());
        if let Self::Rollout { plan, .. } = self {
            plan.encode(out);
        }
        self.consignment()
            .map_or(Ok(()), |consignment| consignment.encode(out))
    }

    /// Reads what [`Deed::encode`] wrote off the front of `reader`.
    fn decode(reader: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        let (tag, number) = (reader.read()?, reader.read()?);
        Ok(match tag {
            VERSION => Self::Version {
                turn: number,
                consignment: Consignment::decode(reader)?,
            },
            STAND_IN => Self::StandIn {
                number,
                consignment: Consignment::decode(reader)?,
            },
            CLOSING => Self::Closing { number },
            ROLLOUT => Self::Rollout {
                turn: number,
                plan: Plan::decode(reader)?,
                consignment: Consignment::decode(reader)?,
            },
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

/// A token as the records know it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Slip {
    /// The hash of its issuer and of its id.
    id: [u8; 32],
    /// From when until when it holds, in seconds since 1970.
    from: u64,
    until: u64,
}

impl Slip {
    const fn holds_at(&self, now: u64) -> bool {
        self.from <= now && now < self.until
    }
}

/// Why a job may not put a version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Inadmissible {
    /// The publisher is not for that.
    #[error(transparent)]
    Refused(#[from] Refused),
    /// The token is for something else than what was sent with it.
    #[error("the token is for something else")]
    Otherwise,
    /// The app's name with the pull request's number is too long for that of
    /// an app.
    #[error("the app's name is too long for one to stand in for it")]
    Long,
}

/// What a node found that a job may do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Admission {
    publisher: PublisherId,
    token: Slip,
    origin: Origin,
    /// The app that it does it to.
    app: AppName,
    asked: Asked,
}

/// What a job may do, whose version is still to come.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Asked {
    /// Put the version of this body, after `turn` changes.
    Version {
        turn: u64,
        debut: Debut,
        body: [u8; 32],
    },
    /// Have it set out by the plan, after `turn` changes.
    Rollout {
        turn: u64,
        plan: Plan,
        body: [u8; 32],
    },
    /// Put it in the stand-in for a pull request.
    StandIn { number: u64, body: [u8; 32] },
    /// Remove that.
    Closing { number: u64 },
}

impl Admission {
    /// What the job that `vouched` is of asks by `ask`, as the publisher that
    /// `enrolment` says, whose issuer vouched.
    ///
    /// # Errors
    ///
    /// When it may not have that, or its token is for something else.
    pub fn of(
        enrolment: &Enrolment,
        ask: &Ask,
        vouched: &Vouched,
    ) -> std::result::Result<Self, Inadmissible> {
        enrolment.publisher().admits(vouched, ask.right())?;
        if vouched.audience() != ask.audience() {
            return Err(Inadmissible::Otherwise);
        }
        let (turn, body) = (ask.turn(), *ask.contents().body());
        let asked = match ask.right() {
            Right::Live if !ask.plan().is_empty() => {
                let plan = ask.plan().parse().map_err(|_| Inadmissible::Otherwise)?;
                Asked::Rollout { turn, plan, body }
            }
            _ if !ask.plan().is_empty() => return Err(Inadmissible::Otherwise),
            Right::Live => {
                let debut = Debut::Live;
                Asked::Version { turn, debut, body }
            }
            Right::Candidate => {
                let debut = Debut::Trial;
                Asked::Version { turn, debut, body }
            }
            Right::PullRequest(number) => Asked::StandIn { number, body },
            Right::Closing(number) => Asked::Closing { number },
            _ => return Err(Inadmissible::Otherwise),
        };
        Ok(Self {
            publisher: ask.publisher(),
            token: Slip {
                id: vouched.fingerprint(),
                from: vouched.from(),
                until: vouched.until(),
            },
            origin: Origin::of(vouched),
            app: enrolment.app_for(ask.right()).ok_or(Inadmissible::Long)?,
            asked,
        })
    }

    /// Whether the token that it is by holds at `at`.
    #[must_use]
    pub fn holds_at(&self, at: SystemTime) -> bool {
        self.token.holds_at(seconds(at))
    }

    /// The version it is of, that `consignment` brings.
    ///
    /// # Errors
    ///
    /// When that is another.
    pub fn brings(
        self,
        consignment: Consignment,
    ) -> std::result::Result<Publication, Inadmissible> {
        let is_it = |is_live, body: &[u8]| {
            consignment.is_of(&self.app)
                && consignment.debut().is_live() == is_live
                && consignment.body().bytes() == body
        };
        let deed = match self.asked {
            Asked::Version { turn, debut, body } if is_it(debut.is_live(), &body) => {
                Deed::Version { turn, consignment }
            }
            Asked::Rollout { turn, plan, body } if is_it(false, &body) => Deed::Rollout {
                turn,
                plan,
                consignment,
            },
            Asked::StandIn { number, body } if is_it(true, &body) => Deed::StandIn {
                number,
                consignment,
            },
            Asked::Version { .. }
            | Asked::Rollout { .. }
            | Asked::StandIn { .. }
            | Asked::Closing { .. } => {
                return Err(Inadmissible::Otherwise);
            }
        };
        Ok(Publication {
            publisher: self.publisher,
            token: self.token,
            origin: self.origin,
            deed,
        })
    }

    /// That a stand-in is removed, if it is of that.
    ///
    /// # Errors
    ///
    /// When it is of a version.
    pub fn closes(self) -> std::result::Result<Publication, Inadmissible> {
        let Asked::Closing { number } = self.asked else {
            return Err(Inadmissible::Otherwise);
        };
        Ok(Publication {
            publisher: self.publisher,
            token: self.token,
            origin: self.origin,
            deed: Deed::Closing { number },
        })
    }
}

impl Publication {
    /// The hash of its token's issuer and of its id.
    #[must_use]
    pub const fn fingerprint(&self) -> &[u8; 32] {
        &self.token.id
    }

    /// The version it brings, if it brings any.
    #[must_use]
    pub const fn consignment(&self) -> Option<&Consignment> {
        self.deed.consignment()
    }

    /// That its job does it at `now`.
    pub(crate) fn act(&self, now: u64) -> Act {
        Act::new(Author::Publisher(self.publisher, self.origin.clone()), now)
    }

    /// The steps that the version is to set out by, once it is in place, if it
    /// is to go to some people first.
    #[must_use]
    pub const fn plan(&self) -> Option<&Plan> {
        match &self.deed {
            Deed::Rollout { plan, .. } => Some(plan),
            Deed::Version { .. } | Deed::StandIn { .. } | Deed::Closing { .. } => None,
        }
    }

    /// Appends the publisher's number, the token's hash, from when until when
    /// it holds, `bytes(origin)`, which is of the job as text, and what is done.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(self.publisher.as_bytes());
        out.extend_from_slice(&self.token.id);
        for number in [self.token.from, self.token.until] {
            out.extend_from_slice(&number.to_le_bytes());
        }
        put_bytes(out, self.origin.to_string().as_bytes())?;
        self.deed.encode(out)
    }

    /// Reads what [`Publication::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        Ok(Self {
            publisher: PublisherId::new(reader.read()?),
            token: Slip {
                id: reader.read()?,
                from: reader.read()?,
                until: reader.read()?,
            },
            origin: origin(reader)?,
            deed: Deed::decode(reader)?,
        })
    }
}

/// Reads where a version came from off the front of `reader`.
fn origin(reader: &mut Reader<'_>) -> std::result::Result<Origin, DecodeError> {
    let text = std::str::from_utf8(reader.bytes()?).ok();
    let origin = text.and_then(|text| text.parse().ok());
    origin.ok_or(DecodeError::Invalid)
}

/// What came of a [`Publication`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Published {
    /// What installing its version came to.
    Installing(Installing),
    /// Its publisher is none, or none any more. Nothing changed.
    Struck,
    /// The token holds no more, or its pass does not. Nothing changed.
    Expired,
    /// The live version has changed as often as this, which the job did not
    /// know. Nothing changed.
    Overtaken(u64),
    /// The app has as many stand-ins for pull requests as it may. Nothing
    /// changed.
    Crowded,
    /// An app that stands in for none has the name of the stand-in. Nothing
    /// changed.
    Occupied,
}

const INSTALLING: u8 = 1;
const STRUCK: u8 = 2;
const EXPIRED: u8 = 3;
const OVERTAKEN: u8 = 4;
const CROWDED: u8 = 5;
const OCCUPIED: u8 = 6;

impl Published {
    /// Appends `1 installing installing | 2 struck | 3 expired |
    /// 4 overtaken u64 | 5 crowded | 6 occupied`.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Installing(installing) => {
                out.push(INSTALLING);
                installing.encode(out)?;
            }
            Self::Struck => out.push(STRUCK),
            Self::Expired => out.push(EXPIRED),
            Self::Overtaken(turn) => {
                out.push(OVERTAKEN);
                out.extend_from_slice(&turn.to_le_bytes());
            }
            Self::Crowded => out.push(CROWDED),
            Self::Occupied => out.push(OCCUPIED),
        }
        Ok(())
    }

    /// Reads what [`Published::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            INSTALLING => Self::Installing(Installing::decode(reader)?),
            STRUCK => Self::Struck,
            EXPIRED => Self::Expired,
            OVERTAKEN => Self::Overtaken(reader.read()?),
            CROWDED => Self::Crowded,
            OCCUPIED => Self::Occupied,
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

/// A publisher as it stands: what for, and how often the live version of its
/// app has changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Standing {
    enrolment: Enrolment,
    turn: u64,
    live: Option<Digest>,
}

impl Standing {
    /// The publisher that `enrolment` says, of an app whose live version has
    /// changed `turn` times.
    #[must_use]
    pub const fn new(enrolment: Enrolment, turn: u64) -> Self {
        Self {
            enrolment,
            turn,
            live: None,
        }
    }

    /// The same, whose app is to have the version of `digest` live: its shards
    /// may not have it yet.
    #[must_use]
    pub fn towards(self, digest: Digest) -> Self {
        Self {
            live: Some(digest),
            ..self
        }
    }

    /// Appends `bytes(enrolment) | turn u64 | live digest?`, the enrolment as its text.
    ///
    /// # Errors
    ///
    /// When the text is too long for its prefix.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_bytes(out, self.enrolment.to_string().as_bytes())?;
        out.extend_from_slice(&self.turn.to_le_bytes());
        out.push(u8::from(self.live.is_some()));
        if let Some(live) = self.live {
            live.encode(out);
        }
        Ok(())
    }

    /// Reads what [`Standing::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it is something else.
    pub fn decode(reader: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        let text = std::str::from_utf8(reader.bytes()?).ok();
        let enrolment = text.and_then(|text| text.parse().ok());
        Ok(Self {
            enrolment: enrolment.ok_or(DecodeError::Invalid)?,
            turn: reader.read()?,
            live: match reader.read()? {
                0_u8 => None,
                1 => Some(Digest::decode(reader)?),
                _ => return Err(DecodeError::Invalid),
            },
        })
    }

    /// The publisher, and the app whose versions it puts.
    #[must_use]
    pub const fn enrolment(&self) -> &Enrolment {
        &self.enrolment
    }

    /// How often the app's live version has changed, which a job that makes
    /// one live says.
    #[must_use]
    pub const fn turn(&self) -> u64 {
        self.turn
    }

    /// The version that the app's shards are to have live, where others than
    /// these say which.
    #[must_use]
    pub const fn live(&self) -> Option<Digest> {
        self.live
    }
}

/// The publisher `id` of `space`, by the records `txn` reads.
pub(crate) fn standing(
    txn: &mut impl Transaction,
    space: SpaceId,
    id: PublisherId,
) -> Result<Option<Standing>> {
    let Some(enrolment) = publishers::one(txn, space, id)? else {
        return Ok(None);
    };
    let turn = turn(txn, space, enrolment.app())?;
    let live = editions(txn, space, enrolment.app())?.map(|kept| kept.live());
    Ok(Some(Standing {
        enrolment,
        turn,
        live,
    }))
}

/// What is left to do for a publication, by the records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Due<'a> {
    /// To put this version in place, once it is all there, for an app that is
    /// there for what this says.
    Placing(&'a Consignment, Tenure),
    /// To remove the app of this name, if it is a stand-in.
    Closing(AppName),
    /// Nothing: this came of it.
    Settled(Published),
}

/// How many seconds after the epoch began `at` is, as tokens count: none if it
/// is before.
pub(crate) fn seconds(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// Takes the token of `publication`, for `space`, in `txn`, at `now`, in
/// seconds since 1970, or finds its pass.
pub(crate) fn redeem<'a>(
    txn: &mut impl Transaction,
    space: Space,
    publication: &'a Publication,
    now: u64,
) -> Result<Due<'a>> {
    let id = space.id();
    let stands = standing(txn, id, publication.publisher)?;
    let done = stands.and_then(|standing| {
        let to = publication.deed.done_to(standing.enrolment.app())?;
        let brings = publication.deed.consignment();
        brings
            .is_none_or(|consignment| consignment.is_of(&to))
            .then_some((standing, to))
    });
    let Some((standing, to)) = done else {
        return Ok(Due::Settled(Published::Struck));
    };
    let key = pass_key(id, &publication.token.id);
    match txn.get(&key)?.as_deref().map(Pass::decode).transpose()? {
        Some(Pass {
            stage: Stage::Placed,
            ..
        }) => {
            let installed = Published::Installing(Installing::Installed(space));
            return Ok(Due::Settled(installed));
        }
        Some(pass) if now < pass.until => {}
        Some(_) => return Ok(Due::Settled(Published::Expired)),
        None => {
            if !publication.token.holds_at(now) {
                return Ok(Due::Settled(Published::Expired));
            }
            sweep(txn, id, now)?;
            let holds = now.saturating_add(LIFE);
            let pass = Pass {
                until: holds,
                kept: publication.token.until.max(holds),
                stage: Stage::Open,
            };
            txn.put(key, pass.encode());
        }
    }
    match &publication.deed {
        Deed::Version { turn, consignment }
            if consignment.debut().is_live() && standing.turn != *turn =>
        {
            Ok(Due::Settled(Published::Overtaken(standing.turn)))
        }
        Deed::Rollout { turn, .. } if standing.turn != *turn => {
            Ok(Due::Settled(Published::Overtaken(standing.turn)))
        }
        Deed::Version { consignment, .. } | Deed::Rollout { consignment, .. } => {
            Ok(Due::Placing(consignment, Tenure::Own))
        }
        Deed::Closing { .. } => Ok(Due::Closing(to)),
        Deed::StandIn { consignment, .. } => {
            stand_ins::sweep(txn, id, now)?;
            let room = stand_ins::room(txn, id, (standing.enrolment.app(), &to), now)?;
            Ok(match room {
                Room::Free => Due::Placing(consignment, Tenure::Lent),
                Room::Full => Due::Settled(Published::Crowded),
                Room::Taken => Due::Settled(Published::Occupied),
            })
        }
    }
}

/// Uses the pass of `publication`, which `txn` does.
pub(crate) fn spend(
    txn: &mut impl Transaction,
    space: SpaceId,
    publication: &Publication,
) -> Result<()> {
    let key = pass_key(space, &publication.token.id);
    if let Some(record) = txn.get(&key)? {
        let pass = Pass {
            stage: Stage::Placed,
            ..Pass::decode(&record)?
        };
        txn.put(key, pass.encode());
    }
    Ok(())
}

/// A token that was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Pass {
    /// Until when its version may be put in place.
    until: u64,
    /// Until when the records keep it, so that nobody takes the token again.
    kept: u64,
    stage: Stage,
}

/// How far the version of a pass is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// It may still be put in place.
    Open,
    /// It was.
    Placed,
}

impl Stage {
    const fn tag(self) -> u8 {
        match self {
            Self::Open => 1,
            Self::Placed => 2,
        }
    }

    const fn from_tag(tag: u8) -> std::result::Result<Self, DecodeError> {
        match tag {
            1 => Ok(Self::Open),
            2 => Ok(Self::Placed),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

impl Pass {
    fn encode(self) -> Vec<u8> {
        let mut record = Vec::new();
        record.extend_from_slice(&self.until.to_le_bytes());
        record.extend_from_slice(&self.kept.to_le_bytes());
        record.push(self.stage.tag());
        record
    }

    fn decode(record: &[u8]) -> std::result::Result<Self, DecodeError> {
        let mut reader = Reader::new(record);
        let pass = Self {
            until: reader.read()?,
            kept: reader.read()?,
            stage: Stage::from_tag(reader.read()?)?,
        };
        reader.finish()?;
        Ok(pass)
    }
}

/// Removes the passes of `space` that need not be kept at `now`.
fn sweep(txn: &mut impl Transaction, space: SpaceId, now: u64) -> Result<()> {
    let start = pass_key(space, &[]);
    let end = pass_key(space, &[u8::MAX; 33]);
    for (key, record) in txn.range(Bound::Included(&start), Bound::Excluded(&end))? {
        if Pass::decode(&record)?.kept <= now {
            txn.delete(key);
        }
    }
    Ok(())
}

/// How often the live version of `app` has changed.
fn turn(txn: &mut impl Transaction, space: SpaceId, app: &AppName) -> Result<u64> {
    let Some(record) = txn.get(&turn_key(space, app))? else {
        return Ok(0);
    };
    let turn = record.try_into().map_err(|_| DecodeError::Invalid)?;
    Ok(u64::from_le_bytes(turn))
}

/// How often it has with the next change.
pub(super) fn next(txn: &mut impl Transaction, (space, app): (SpaceId, &AppName)) -> Result<u64> {
    Ok(turn(txn, space, app)?.saturating_add(1))
}

/// Counts in `txn` one more change of the live version of `app`. That some
/// people get another is one, and that nobody gets it any more.
pub(crate) fn count(txn: &mut impl Transaction, of: (SpaceId, &AppName)) -> Result<()> {
    let turn = next(txn, of)?;
    txn.put(turn_key(of.0, of.1), turn.to_le_bytes());
    Ok(())
}

/// Has `app` begin anew: it is uninstalled, and so are its publishers.
pub(crate) fn forget(txn: &mut impl Transaction, space: SpaceId, app: &AppName) {
    txn.delete(turn_key(space, app));
}

fn turn_key(space: SpaceId, app: &AppName) -> Vec<u8> {
    named_key(TURNS, space, app)
}

fn pass_key(space: SpaceId, token: &[u8]) -> Vec<u8> {
    [PASSES, &space.get().to_be_bytes(), token].concat()
}

#[cfg(test)]
pub(crate) mod tests;
