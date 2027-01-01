//! The directory of the spaces that share shards: which shard holds
//! which, and the errands it asks of each.
//!
//! It is a shard of its own, apart from the registry, which would otherwise
//! take a mutation for every space. Anyone opens a space there, or
//! only its openers if it has some ([`Tenants::opened_by`]), under a name none
//! goes by, or one it makes so ([`Naming`]), for themselves or for another, whose it is to erase; whoever proves that
//! it [ended](oleaph_bft::Standing::Ended), as nobody paid its shard for it,
//! has it erased too. A steward of the
//! directory moves one to another shard, or to one it has to itself from then
//! on, and whoever proves that one shard is busy, or about to be full, and
//! another is not has it move one from there. The directory gives it a
//! number none had before and places it where the fewest are. It tells the
//! shard by an [`Errand`], which it keeps under a key of its
//! own, so that a proof of that key alone shows the shard what to do.
//!
//! ```text
//! tenants/opened                   how many it ever opened, u64: the
//!                                  number of the last
//! tenants/moved                    how many moves it ever asked for, u64:
//!                                  the number of the last
//! tenants/entry/<number>           a space's name, owner, shard and
//!                                  stage
//! tenants/name/<name>              the number of the one that goes by it
//! tenants/asked/<name>/<owner>     instead, where it tags the names: the
//!                                  number of the one of this owner that was
//!                                  asked for by it
//! tenants/shared/<shard>           a shard that takes some: how many
//!                                  errands it was asked, how many
//!                                  spaces it has, the minute until
//!                                  which it is not relieved again, how
//!                                  much of its room is pledged, and
//!                                  whether it is busy or full, is to be
//!                                  empty, or whose alone it is
//! tenants/standing/<shard>         where the shard stands
//! tenants/pending/<number>         empty: the directory waits for a proof
//!                                  of what a shard did about this one
//! tenants/errand/<shard><place>    an errand of a shard, in its order
//! ```
//!
//! What it keeps to bring a space back as it was is in [`recalling`].
//!
//! Numbers, shards and places in keys are big-endian, so that they sort in
//! order. A space erased leaves nothing here once its shard is proved to
//! have erased it.
//!
//! One that moves is given up by its shard first, and is written to again
//! once all of it came to the other ([`Residence`]). Only when that is proved
//! here does the directory say that it is there, and has the first shard
//! erase what it kept: so no shard is ever to expect a space while it
//! holds an older copy of it, and nothing is erased that did not arrive.
//! `specs/tenants` models it.
//!
//! It also keeps where each shard stands, which a steward says first and
//! proofs carry on ([`standings`]): so whoever has the directory's charter
//! finds the committee of any shard it places spaces on. A steward has it
//! ask the committee of one of those for another shard ([`founding`]), which
//! then takes all, or one space alone, and is [removed](removing) once it holds
//! none.

mod adopting;
mod door;
pub mod emptying;
mod entry;
pub mod founding;
pub mod heirs;
pub(crate) mod listing;
mod load;
mod naming;
pub mod recalling;
pub mod removing;
pub mod standings;

use std::collections::BTreeSet;
use std::io;
use std::ops::Bound;

use oleaph_bft::{
    Admit, Burden, Consented, Disallowed, Errand, Fault, Move, Proofs, Rejection, Residence, Rules,
    Succession, Tenancy, Tenant, Undone, Writers, second_of,
};
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::Principal;
use oleaph_shard::ShardId;
use oleaph_storage::{Command, Deadline, FieldedState, PagedError, Span, WriteBatch};

use self::door::Door;
pub use self::door::Taking;
pub use self::entry::{Asking, Listed, Moving, Phase, Recalling};
use self::founding::Purpose;
use self::load::{Asked, Load, unasking};
pub use self::naming::{Naming, Sought};
use crate::SpaceName;
use crate::nodes::standing::Standing;
use crate::whole;

const OPENED: &[u8] = b"tenants/opened";
const MOVED: &[u8] = b"tenants/moved";
const NAMES: &[u8] = b"tenants/name/";
const SHARED: &[u8] = b"tenants/shared/";

const SHARE: u8 = 1;
const OPEN: u8 = 2;
const ERASE: u8 = 3;
const LEARN: u8 = 4;
const MOVE: u8 = 5;
const RELIEVE: u8 = 6;
const LAPSE: u8 = 7;
const WEIGH: u8 = 8;
const UNLOAD: u8 = 9;
const OPEN_FOR: u8 = 10;
const RESERVE: u8 = 11;
const STAND: u8 = 12;
const SUCCEED: u8 = 13;
const FOUND: u8 = 14;
const BEAR: u8 = 15;
const START: u8 = 16;
const REMOVE: u8 = 17;
const EMPTY: u8 = 18;
const REPLACE: u8 = 19;
const ADOPT: u8 = 20;
const CLEAR: u8 = 21;
const RECALL: u8 = 22;
const KEEP: u8 = 23;

/// From which percent of what its spaces may hold on a shard none is
/// opened there or moved there to relieve another: those on it are to have
/// room to grow.
const FULL: u8 = 85;

/// Below which percent of that some are again.
const ROOMY: u8 = 80;

/// From which percent of what its spaces may use past their shares in a
/// minute a shard is busy.
const BUSY: u8 = 80;

/// For how many minutes after the directory moved a space to relieve a
/// shard it takes no word of what that one or the other carried: by then the
/// space came, and a whole minute tells of both without it.
const SETTLES: u64 = 3;

/// The key of `number` under `prefix`.
fn numbered(prefix: &[u8], number: u64) -> Vec<u8> {
    [prefix, &number.to_be_bytes()].concat()
}

/// The shard whose record `key` is, one of those under `prefix`.
fn shard_of(key: &[u8], prefix: &[u8]) -> Result<ShardId, Unlistable> {
    let id = key.strip_prefix(prefix).and_then(|id| id.try_into().ok());
    let id = id.ok_or(Unlistable::Unreadable(DecodeError::Invalid))?;
    Ok(ShardId::new(u64::from_be_bytes(id)))
}

/// What its sender asks of the directory.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Ask {
    /// To place spaces on this shard from now on: a steward's to ask. One
    /// that was reserved is to hold none by then, and one that is to be
    /// [empty](Ask::Empty) is so no longer.
    Share(ShardId),
    /// To open a space by this name, which is then the sender's.
    Open(SpaceName),
    /// To open a space by this name for this principal, whose it then is.
    OpenFor(SpaceName, Principal),
    /// To erase this space, for good: its owner's to ask.
    Erase(Tenant),
    /// To take note, on a proof, of what the directory [waits
    /// for](Listed::awaits) of this space: that it came where it moves,
    /// or that a shard erased it, when its name is free again if none else
    /// holds it. Anyone's to ask.
    Learn(Tenant),
    /// To move this space to this shard: a steward's to ask.
    Move(Tenant, ShardId),
    /// To have this shard hold this space alone from now on, and move it
    /// there unless it is: a steward's to ask, of a shard that holds no other.
    /// None opens there, and what else the directory asks of spaces to
    /// relieve or unload shards passes it over.
    Reserve(Tenant, ShardId),
    /// To tell whoever asks that this shard stands so: a steward's to ask. Of
    /// one that is said to stand anywhere, only while it holds no space.
    Stand(ShardId, Box<Standing>),
    /// To go by the committee this shard went on to, which the one before
    /// closed its epoch for: anyone's to ask.
    Succeed(ShardId, Box<Succession>),
    /// To move the busiest space of the first shard to the second, on
    /// proofs of the [`Burden`] of both, if that relieves the first: anyone's
    /// to ask.
    Relieve(ShardId, ShardId),
    /// To erase this space, on a proof that it
    /// [ended](oleaph_bft::Standing::Ended) on its shard: anyone's to ask.
    Lapse(Tenant),
    /// To take note, on a proof of the [`Burden`] of this shard, that it became
    /// full or busy, or is so no more, for where the next spaces open:
    /// anyone's to ask.
    Weigh(ShardId),
    /// To move this space to this shard, on proofs of the [`Burden`] of
    /// this shard and of the one it is on, and of what that one keeps under
    /// [`Tenant::record`], if the one is about to be full and the other has
    /// ample room for it: anyone's to ask. One that is to be
    /// [empty](Ask::Empty) need not be full.
    Unload(Tenant, ShardId),
    /// To have the committee of the first shard found the second, which no
    /// shard is yet, for this purpose, instead of any other it was asked for:
    /// a steward's to ask.
    Found(ShardId, ShardId, Purpose),
    /// To tell of the shard that the committee of this one consented to found,
    /// as it was asked: anyone's to ask.
    Bear(ShardId, Box<Consented>),
    /// To place on the shard that was born beside this one whom it was asked
    /// for, on a proof that it runs: anyone's to ask.
    Start(ShardId),
    /// To [remove](removing) this shard, which the directory had founded and which
    /// holds no space: anyone's to ask of one that was a space's alone, and a
    /// steward's of any other, also of one that is only asked for yet.
    Remove(ShardId),
    /// To place no space on this shard any more, and [move](emptying) those that
    /// are there to others: a steward's to ask, of one that no space has to
    /// itself.
    Empty(ShardId),
    /// To have another shard go on in place of this one, whose [heir](heirs) that is,
    /// on a proof of it: anyone's to ask, once a quorum of the directory's own
    /// committee said so.
    Replace(ShardId),
    /// To lead this space on from a shard in place of which another goes on, on
    /// a proof of what that one has of it: anyone's to ask.
    Adopt(Tenant),
    /// To have this shard erase what it has of this space, which is not to be
    /// there, on a proof that it has it: anyone's to ask, of a shard that
    /// goes on in place of another.
    Clear(ShardId, Tenant),
    /// To [bring](recalling) this space back as it was at this moment: its owner's
    /// to ask, of one that shares a shard.
    Recall(Tenant, Deadline),
    /// To have this space stay as it is, and bring it back no more: its owner's
    /// to ask, until all that it once held came.
    Keep(Tenant),
}

impl Ask {
    /// The command that asks it: a tag, 1 share, 2 open, 3 erase, 4 learn,
    /// 5 move, 6 relieve, 7 lapse, 8 weigh, 9 unload, 10 open for another,
    /// 11 reserve, 12 stand, 13 succeed, 14 found, 15 bear, 16 start, 17 remove, 18 empty,
    /// 19 replace, 20 adopt, 21 clear, 22 recall or 23 keep, then the shard's id, `u64`, the name with its length, or
    /// the number, `u64`, and of a move, a relief, an unloading or a reservation the id of the
    /// shard it is to, of an opening for another who that is, with their length, and of a clearing
    /// the number, `u64`, and to recall one the moment in nanoseconds, `u64`.
    ///
    /// # Errors
    ///
    /// When the name is longer than a `u32` counts, as none is.
    pub fn to_bytes(&self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        match self {
            Self::Share(shard) => {
                out.push(SHARE);
                out.extend_from_slice(&shard.get().to_le_bytes());
            }
            Self::Open(name) => {
                out.push(OPEN);
                put_bytes(&mut out, name.as_str().as_bytes())?;
            }
            Self::OpenFor(name, owner) => {
                out.push(OPEN_FOR);
                put_bytes(&mut out, name.as_str().as_bytes())?;
                put_bytes(&mut out, owner.as_bytes())?;
            }
            Self::Erase(tenant) => {
                out.push(ERASE);
                out.extend_from_slice(&tenant.get().to_le_bytes());
            }
            Self::Learn(tenant) => {
                out.push(LEARN);
                out.extend_from_slice(&tenant.get().to_le_bytes());
            }
            Self::Move(tenant, shard) => {
                out.push(MOVE);
                out.extend_from_slice(&tenant.get().to_le_bytes());
                out.extend_from_slice(&shard.get().to_le_bytes());
            }
            Self::Relieve(from, to) => {
                out.push(RELIEVE);
                out.extend_from_slice(&from.get().to_le_bytes());
                out.extend_from_slice(&to.get().to_le_bytes());
            }
            Self::Lapse(tenant) => {
                out.push(LAPSE);
                out.extend_from_slice(&tenant.get().to_le_bytes());
            }
            Self::Weigh(shard) => {
                out.push(WEIGH);
                out.extend_from_slice(&shard.get().to_le_bytes());
            }
            Self::Unload(tenant, shard) => {
                out.push(UNLOAD);
                out.extend_from_slice(&tenant.get().to_le_bytes());
                out.extend_from_slice(&shard.get().to_le_bytes());
            }
            Self::Reserve(tenant, shard) => {
                out.push(RESERVE);
                out.extend_from_slice(&tenant.get().to_le_bytes());
                out.extend_from_slice(&shard.get().to_le_bytes());
            }
            Self::Stand(shard, standing) => {
                out.push(STAND);
                out.extend_from_slice(&shard.get().to_le_bytes());
                out.extend_from_slice(&standing.to_bytes());
            }
            Self::Succeed(shard, succession) => {
                out.push(SUCCEED);
                out.extend_from_slice(&shard.get().to_le_bytes());
                succession.encode(&mut out)?;
            }
            Self::Found(beside, shard, purpose) => {
                out.push(FOUND);
                out.extend_from_slice(&beside.get().to_le_bytes());
                out.extend_from_slice(&shard.get().to_le_bytes());
                purpose.put(&mut out);
            }
            Self::Bear(beside, consented) => {
                out.push(BEAR);
                out.extend_from_slice(&beside.get().to_le_bytes());
                consented.encode(&mut out)?;
            }
            Self::Start(beside) => {
                out.push(START);
                out.extend_from_slice(&beside.get().to_le_bytes());
            }
            Self::Empty(shard) => {
                out.push(EMPTY);
                out.extend_from_slice(&shard.get().to_le_bytes());
            }
            Self::Remove(shard) => {
                out.push(REMOVE);
                out.extend_from_slice(&shard.get().to_le_bytes());
            }
            Self::Replace(shard) => {
                out.push(REPLACE);
                out.extend_from_slice(&shard.get().to_le_bytes());
            }
            Self::Adopt(tenant) => {
                out.push(ADOPT);
                out.extend_from_slice(&tenant.get().to_le_bytes());
            }
            Self::Clear(shard, tenant) => {
                out.push(CLEAR);
                out.extend_from_slice(&shard.get().to_le_bytes());
                out.extend_from_slice(&tenant.get().to_le_bytes());
            }
            Self::Recall(tenant, at) => {
                out.push(RECALL);
                out.extend_from_slice(&tenant.get().to_le_bytes());
                out.extend_from_slice(&at.nanos().to_le_bytes());
            }
            Self::Keep(tenant) => {
                out.push(KEEP);
                out.extend_from_slice(&tenant.get().to_le_bytes());
            }
        }
        Ok(out)
    }

    /// Reads what [`Ask::to_bytes`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            SHARE => Ok(Self::Share(ShardId::new(reader.read()?))),
            OPEN => SpaceName::from_bytes(reader.bytes()?).map(Self::Open),
            ERASE => tenant(reader).map(Self::Erase),
            LEARN => tenant(reader).map(Self::Learn),
            MOVE => Ok(Self::Move(tenant(reader)?, ShardId::new(reader.read()?))),
            RELIEVE => {
                let from = ShardId::new(reader.read()?);
                Ok(Self::Relieve(from, ShardId::new(reader.read()?)))
            }
            LAPSE => tenant(reader).map(Self::Lapse),
            WEIGH => Ok(Self::Weigh(ShardId::new(reader.read()?))),
            UNLOAD => {
                let tenant = tenant(reader)?;
                Ok(Self::Unload(tenant, ShardId::new(reader.read()?)))
            }
            OPEN_FOR => {
                let name = SpaceName::from_bytes(reader.bytes()?)?;
                let owner = Principal::from_bytes(reader.bytes()?);
                Ok(Self::OpenFor(name, owner.ok_or(DecodeError::Invalid)?))
            }
            RESERVE => {
                let tenant = tenant(reader)?;
                Ok(Self::Reserve(tenant, ShardId::new(reader.read()?)))
            }
            STAND => {
                let shard = ShardId::new(reader.read()?);
                Ok(Self::Stand(shard, Box::new(Standing::decode(reader)?)))
            }
            SUCCEED => {
                let shard = ShardId::new(reader.read()?);
                Ok(Self::Succeed(shard, Box::new(Succession::decode(reader)?)))
            }
            FOUND => {
                let (beside, shard) = (ShardId::new(reader.read()?), ShardId::new(reader.read()?));
                Ok(Self::Found(beside, shard, Purpose::decode(reader)?))
            }
            BEAR => {
                let beside = ShardId::new(reader.read()?);
                Ok(Self::Bear(beside, Box::new(Consented::decode(reader)?)))
            }
            START => Ok(Self::Start(ShardId::new(reader.read()?))),
            EMPTY => Ok(Self::Empty(ShardId::new(reader.read()?))),
            REMOVE => Ok(Self::Remove(ShardId::new(reader.read()?))),
            REPLACE => Ok(Self::Replace(ShardId::new(reader.read()?))),
            ADOPT => tenant(reader).map(Self::Adopt),
            CLEAR => {
                let shard = ShardId::new(reader.read()?);
                Ok(Self::Clear(shard, tenant(reader)?))
            }
            RECALL => {
                let tenant = tenant(reader)?;
                Ok(Self::Recall(tenant, Deadline::from_nanos(reader.read()?)))
            }
            KEEP => tenant(reader).map(Self::Keep),
            tag => Err(DecodeError::Tag(tag)),
        }
    }
}

/// How loaded a shard is, with what it proved to carry.
type Carrying = (Load, Burden);

/// The number after `count`.
fn next(count: u64) -> Result<u64, Unlistable> {
    count.checked_add(1).ok_or(Unlistable::Exhausted)
}

/// Why the directory does not do what it is asked.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unlistable {
    /// The command asks nothing.
    #[error("not an ask of the directory: {0}")]
    Garbled(DecodeError),
    /// What the directory records could not be read: this replica failed.
    #[error(transparent)]
    Fault(#[from] Fault),
    /// What the directory holds does not read.
    #[error("the directory does not read: {0}")]
    Unreadable(DecodeError),
    /// A shard shared at the word of someone who is no steward.
    #[error("{0} is no steward of the directory")]
    Unentrusted(Principal),
    /// A space opened by someone other than the directory's openers.
    #[error("{0} may not open spaces here")]
    Uninvited(Principal),
    /// A shard shared before.
    #[error("{0} is shared already")]
    Shared(ShardId),
    /// A shard that is another space's alone.
    #[error("{0} is reserved for {1}")]
    Reserved(ShardId, Tenant),
    /// A shard that is to be empty, to which a space is to move, or which is to
    /// be emptied again.
    #[error("{0} is being emptied")]
    Shut(ShardId),
    /// A shard reserved for a space while it holds another, or is to.
    #[error("{0} holds other spaces")]
    Occupied(ShardId),
    /// A shard said to stand elsewhere than it is while it holds spaces.
    #[error("{0} stands somewhere already, and holds spaces")]
    Standing(ShardId),
    /// A shard nobody said where it stands.
    #[error("nobody said where {0} stands")]
    Unplaced(ShardId),
    /// A shard asked for that is there already, or is asked for beside
    /// another.
    #[error("{0} is there already, or is to be")]
    Founded(ShardId),
    /// A shard beside which the directory waits for no other, or not for what
    /// it was told of that.
    #[error("nothing is awaited beside {0}")]
    Unasked(ShardId),
    /// A shard whose committee did not consent to found the one asked for.
    #[error("the committee of {0} did not consent to found that")]
    Unconsented(ShardId),
    /// A shard of which nothing proves that it runs.
    #[error("no proof shows that {0} runs")]
    Unborn(ShardId),
    /// A shard asked to be removed that the directory did not have founded.
    #[error("{0} was not founded beside another")]
    Unfounded(ShardId),
    /// A shard asked to be removed before one that was founded beside it.
    #[error("{1} was founded beside {0}, or is to be, and has to go first")]
    Founder(ShardId, ShardId),
    /// A shard asked to be removed while it holds spaces, or did not prove yet
    /// that it erased them.
    #[error("{0} holds spaces, or is yet to erase some")]
    Inhabited(ShardId),
    /// A shard in place of which another goes on.
    #[error("another shard goes on in place of {0}")]
    Replaced(ShardId),
    /// A shard that the directory's own committee named no heir of.
    #[error("the directory's operators named no shard to go on in place of {0}")]
    Heirless(ShardId),
    /// A shard that was named to go on in place of another, and stands otherwise
    /// than it was named, or was not shown to run.
    #[error(
        "{0} does not stand as the directory's operators named it, or no proof shows that it runs"
    )]
    Misnamed(ShardId),
    /// A space on a shard in place of which another goes on, or on its way there.
    #[error("{0} is yet to be led to the shard that goes on in place of its own")]
    Behind(Tenant),
    /// A space that is not on such a shard, or of which nothing proves what the
    /// other has.
    #[error(
        "nothing is to be led on of {0}, or no proof shows what the shard that goes on has of it"
    )]
    Ahead(Tenant),
    /// A space that is no more: it was on a shard that is gone, and came there
    /// after the moment that shard was taken back to.
    #[error("{0} was lost with its shard, and can only be erased")]
    Lost(Tenant),
    /// A shard of which nothing proves that it holds what it should not.
    #[error("no proof shows that {0} holds anything of {1} that is not to be there")]
    Clean(ShardId, Tenant),
    /// An id that a shard had which is no more.
    #[error("{0} was removed, and its id is not used again")]
    Removed(ShardId),
    /// A committee that the one before did not hand its shard on to.
    #[error("the committee before did not hand {0} on so: {1}")]
    Unsucceeded(ShardId, Rejection),
    /// A space opened while no shard takes any.
    #[error("no shard takes spaces")]
    Homeless,
    /// A space opened while every shard that takes any is nearly full.
    #[error("every shard that takes spaces is nearly full")]
    Crowded,
    /// A shard of which nothing proves that it became busy or full, or is so
    /// no more.
    #[error("no proof shows anything new of what {0} carries")]
    Unweighed(ShardId),
    /// A name a space goes by already.
    #[error("the name {0} is taken")]
    Taken(SpaceName),
    /// A name that leaves no room for the tag the directory puts after it.
    #[error("the name {0} is too long: the directory puts a tag after it")]
    Lengthy(SpaceName),
    /// A space the directory does not list.
    #[error("{0} is not listed")]
    Unlisted(Tenant),
    /// An ask that needs no proof, which came with some.
    #[error("what is asked takes no proofs")]
    Needless,
    /// A space of which nothing proves what the directory waits for, if it
    /// does for anything.
    #[error("no proof shows {0} moved or erased")]
    Unproved(Tenant),
    /// A space of which nothing proves that it ended where it is.
    #[error("no proof shows that {0} ended")]
    Unended(Tenant),
    /// A shard that takes no spaces.
    #[error("{0} is not shared")]
    Unshared(ShardId),
    /// A space that is on the shard it is to move to.
    #[error("{0} is on {1} already")]
    Settled(Tenant, ShardId),
    /// A space that moves, or whose last move left a copy that is not
    /// erased yet.
    #[error("{0} is still moving")]
    Moving(Tenant),
    /// A space that is being brought back as it was.
    #[error("{0} is being brought back as it was")]
    Recalling(Tenant),
    /// A space that is not being brought back, or of which all it once held came
    /// already.
    #[error("{0} is not being brought back, or is about to take the place of what it is now")]
    Kept(Tenant),
    /// A space that has its shard to itself.
    #[error("{0} has its shard to itself, which is to be restored whole")]
    Alone(Tenant),
    /// A moment that is yet to come, or too long gone.
    #[error("nothing is kept of what was there at {0}")]
    Unrecorded(Deadline),
    /// A shard that is not proved to be busy or full enough, or for which
    /// moving its busiest space, or the one asked for, to the other would
    /// not do enough, or that has not room for it.
    #[error("no proof shows that {0} is relieved by {1}")]
    Unstrained(ShardId, ShardId),
    /// A space of which nothing proves that it is on a shard about to be
    /// full, or that the shard it is to move to has room for it.
    #[error("no proof shows that {0} is to make room by moving")]
    Unladen(Tenant),
    /// A space that is another's.
    #[error("{0} is not the owner")]
    Foreign(Principal),
    /// A space erased before.
    #[error("{0} is being erased already")]
    Erasing(Tenant),
    /// More spaces or errands than it counts.
    #[error("the directory's numbers are exhausted")]
    Exhausted,
}

impl From<PagedError> for Unlistable {
    fn from(error: PagedError) -> Self {
        Self::Fault(error.into())
    }
}

/// The rules of the shard that keeps the directory of the spaces that
/// share shards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tenants {
    stewards: BTreeSet<Principal>,
    openers: Writers,
    naming: Naming,
}

impl Tenants {
    /// The directory whose `stewards` say which shards take spaces, and
    /// where anyone opens one.
    #[must_use]
    pub fn new(stewards: impl IntoIterator<Item = Principal>) -> Self {
        Self {
            stewards: stewards.into_iter().collect(),
            openers: Writers::Anyone,
            naming: Naming::default(),
        }
    }

    /// The directory, where only `openers` open spaces. Keys cost nothing,
    /// so that no count per key keeps one person from taking every name and
    /// every place: whom the spaces pay is who opens them then, for whoever
    /// paid.
    #[must_use]
    pub fn opened_by(self, openers: Writers) -> Self {
        Self { openers, ..self }
    }

    /// The directory, where spaces go by what `naming` makes of the names they
    /// are asked for by. It is for good: those opened before would not be found.
    #[must_use]
    pub fn called(self, naming: Naming) -> Self {
        Self { naming, ..self }
    }

    /// What it calls the spaces it opens.
    #[must_use]
    pub const fn naming(&self) -> Naming {
        self.naming
    }

    /// Space `tenant`, if `kv` lists it.
    ///
    /// # Errors
    ///
    /// When what `kv` holds of it does not read.
    pub fn listed(kv: &FieldedState, tenant: Tenant) -> Result<Option<Listed>, Unlistable> {
        Listed::of(kv, tenant)
    }

    /// The first `most` spaces `kv` lists, by their numbers.
    ///
    /// # Errors
    ///
    /// When what `kv` holds of them does not read.
    pub fn first(kv: &FieldedState, most: usize) -> Result<Vec<(Tenant, Listed)>, Unlistable> {
        Self::under(kv, entry::ENTRIES, most)
    }

    /// The first `most` of those of which the directory [waits
    /// for](Listed::awaits) something, by their numbers.
    ///
    /// # Errors
    ///
    /// As [`Tenants::first`].
    pub fn pending(kv: &FieldedState, most: usize) -> Result<Vec<(Tenant, Listed)>, Unlistable> {
        Self::under(kv, entry::PENDING, most)
    }

    /// The spaces of the first `most` numbers under `prefix`.
    fn under(
        kv: &FieldedState,
        prefix: &[u8],
        most: usize,
    ) -> Result<Vec<(Tenant, Listed)>, Unlistable> {
        let (first, last) = (numbered(prefix, 0), numbered(prefix, u64::MAX));
        let held = kv.range(Bound::Included(&first), Bound::Included(&last));
        let named = held.take(most).map(|entry| {
            let (key, _value) = entry?;
            let number = key.strip_prefix(prefix).and_then(|id| id.try_into().ok());
            let number = number.ok_or(Unlistable::Unreadable(DecodeError::Invalid))?;
            let tenant = Tenant::new(u64::from_be_bytes(number));
            let listed = Self::listed(kv, tenant)?.ok_or(Unlistable::Unlisted(tenant))?;
            Ok((tenant, listed))
        });
        named.collect()
    }

    /// The errand of `shard` at `place`, if `kv` holds one.
    ///
    /// # Errors
    ///
    /// When what `kv` holds of it does not read.
    pub fn errand(
        kv: &FieldedState,
        shard: ShardId,
        place: u64,
    ) -> Result<Option<Errand>, Unlistable> {
        load::errand(kv, (shard, place))
    }

    /// The space whose number `bytes` are, the value under [`Naming::key`].
    ///
    /// # Errors
    ///
    /// When `bytes` hold anything else.
    pub fn number(bytes: &[u8]) -> Result<Tenant, DecodeError> {
        whole(bytes, tenant)
    }

    /// The key of what the directory records of `tenant`, which
    /// [`Listed::from_bytes`] reads.
    #[must_use]
    pub fn entry_key(tenant: Tenant) -> Vec<u8> {
        entry::key(tenant)
    }

    /// The shards that hold spaces, by their ids, each with whose it takes.
    ///
    /// # Errors
    ///
    /// When what `kv` holds of them does not read.
    pub fn sharers(kv: &FieldedState) -> Result<Vec<(ShardId, Taking)>, Unlistable> {
        let loads = Self::loads(kv)?.into_iter();
        Ok(loads.map(|(shard, load)| (shard, load.taking())).collect())
    }

    /// Between which of the shards of `burdens`, each with what it carries, an
    /// [`Ask::Relieve`] helps most: from the busiest that the idlest with room
    /// relieves.
    #[must_use]
    pub fn relief(burdens: &[(ShardId, Burden)]) -> Option<(ShardId, ShardId)> {
        let units = |(_, burden): &&(ShardId, Burden)| burden.strain().units();
        let roomy = burdens.iter().filter(|(_, burden)| !burden.is_filled(FULL));
        let (to, idler) = roomy.min_by_key(units)?;
        let busy = burdens
            .iter()
            .filter(|(_, burden)| burden.strain().most().is_some() && relieves(*burden, *idler));
        let (from, _) = busy.max_by_key(units)?;
        Some((*from, *to))
    }

    /// Between which of the shards of `burdens`, each with what it carries, an
    /// [`Ask::Unload`] may move a space: from the one that holds the most,
    /// if that is about to be full, to the one that holds the least, if that
    /// has ample room.
    #[must_use]
    pub fn unloading(
        burdens: &[(ShardId, Burden)],
    ) -> Option<((ShardId, Burden), (ShardId, Burden))> {
        let held = |(_, burden): &&(ShardId, Burden)| burden.held();
        let laden = burdens
            .iter()
            .filter(|(_, burden)| burden.is_filled(Burden::LADEN));
        let from = laden.max_by_key(held)?;
        let roomy = burdens
            .iter()
            .filter(|(_, burden)| !burden.is_filled(ROOMY));
        Some((*from, *roomy.min_by_key(held)?))
    }

    /// Which of `held`, spaces with the bytes each holds on a shard that
    /// carries `laden`, to move from there to one that carries `roomy`: the
    /// least of those without which the first has ample room again, or else
    /// the most there is room for.
    #[must_use]
    pub fn lightest((laden, roomy): (Burden, Burden), held: &[(Tenant, u64)]) -> Option<Tenant> {
        let movable = held
            .iter()
            .filter(|(_, bytes)| unloads((laden, roomy), *bytes));
        let (enough, less): (Vec<_>, Vec<_>) =
            movable.partition(|(_, bytes)| !laden.without(*bytes).is_filled(ROOMY));
        let least = enough.into_iter().min_by_key(|(_, bytes)| *bytes);
        let one = least.or_else(|| less.into_iter().max_by_key(|(_, bytes)| *bytes));
        one.map(|(tenant, _)| tenant)
    }

    /// Some of the spaces that stay on `shard`, `most` at most, others
    /// each `turn`.
    ///
    /// # Errors
    ///
    /// As [`Tenants::first`].
    pub fn staying(
        kv: &FieldedState,
        shard: ShardId,
        (turn, most): (u64, usize),
    ) -> Result<Vec<Tenant>, Unlistable> {
        let mut on = Self::first(kv, usize::MAX)?;
        on.retain(|(_, listed)| listed.shard() == shard && listed.phase() == Phase::Open);
        let slices = u64::try_from(on.chunks(most.max(1)).len()).unwrap_or(u64::MAX);
        let nth = turn.checked_rem(slices).unwrap_or(0);
        let nth = usize::try_from(nth).unwrap_or(usize::MAX);
        let slice = on.chunks(most.max(1)).nth(nth).unwrap_or_default();
        Ok(slice.iter().map(|(tenant, _)| *tenant).collect())
    }

    /// Whether an [`Ask::Weigh`] of `shard`, which carries `burden`, tells the
    /// directory whose state is `kv` anything new.
    ///
    /// # Errors
    ///
    /// When what `kv` holds of the shard does not read.
    pub fn is_news(kv: &FieldedState, shard: ShardId, burden: Burden) -> Result<bool, Unlistable> {
        let load = Load::of(kv, shard)?;
        Ok(load.and_then(|load| load.carrying(burden)).is_some())
    }

    /// Where the next space opens: the shard that has the fewest, the first
    /// of them, of those that are neither busy nor full, or else of the busy
    /// ones. How many a shard has is known here to the last; what the shards
    /// carry is told late, and all that open in between would go to the one
    /// that had carried the least. It is another than `but`.
    fn emptiest(kv: &FieldedState, but: Option<ShardId>) -> Result<(ShardId, Load), Unlistable> {
        let mut loads = Self::loads(kv)?;
        loads.retain(|(shard, load)| load.taking() == Taking::Any && Some(*shard) != but);
        let none = if loads.is_empty() {
            Unlistable::Homeless
        } else {
            Unlistable::Crowded
        };
        let roomy = loads
            .into_iter()
            .filter(|(_, load)| load.door() != Door::Full);
        roomy
            .min_by_key(|(_, load)| (load.door(), load.held()))
            .ok_or(none)
    }

    /// Notes that `shard` became busy or full, or is so no more, if `proofs`
    /// show it.
    fn weigh(
        kv: &FieldedState,
        proofs: &Proofs<'_>,
        shard: ShardId,
    ) -> Result<WriteBatch, Unlistable> {
        let load = Load::of(kv, shard)?.ok_or(Unlistable::Unshared(shard))?;
        let load = Burden::shown(proofs, shard)
            .and_then(|burden| load.carrying(burden))
            .ok_or(Unlistable::Unweighed(shard))?;
        Ok(WriteBatch::new().put(numbered(SHARED, shard.get()), load.to_bytes()))
    }

    /// How loaded each shard is that takes spaces, by their ids.
    fn loads(kv: &FieldedState) -> Result<Vec<(ShardId, Load)>, Unlistable> {
        let (first, last) = (numbered(SHARED, 0), numbered(SHARED, u64::MAX));
        let records = kv.range(Bound::Included(&first), Bound::Included(&last));
        let loads = records.map(|record| {
            let (key, bytes) = record?;
            let load = whole(&bytes, Load::decode).map_err(Unlistable::Unreadable)?;
            Ok((shard_of(&key, SHARED)?, load))
        });
        loads.collect()
    }

    /// What `ask`, which `sender` signed, changes in `kv` at `now`.
    fn answer(
        &self,
        kv: &FieldedState,
        (sender, now): (Principal, Deadline),
        ask: Ask,
    ) -> Result<WriteBatch, Unlistable> {
        match ask {
            Ask::Share(shard) => self.share(kv, sender, shard),
            Ask::Open(name) => self.open(kv, (sender, now), (name, sender)),
            Ask::OpenFor(name, owner) => self.open(kv, (sender, now), (name, owner)),
            Ask::Erase(tenant) => Self::erase(kv, sender, tenant),
            Ask::Move(tenant, to) => self.shift(kv, sender, (tenant, to)),
            Ask::Reserve(tenant, to) => self.reserve(kv, sender, (tenant, to)),
            Ask::Stand(shard, standing) => self.place(kv, (sender, now), (shard, &standing)),
            Ask::Succeed(shard, succession) => standings::succeed(kv, (shard, &succession), now),
            Ask::Found(beside, shard, purpose) => {
                self.found(kv, sender, ((beside, shard), purpose))
            }
            Ask::Bear(beside, consented) => founding::bear(kv, (beside, *consented), now),
            Ask::Start(beside) => Err(founding::of(kv, beside)?
                .map_or(Unlistable::Unasked(beside), |wanted| {
                    Unlistable::Unborn(wanted.shard())
                })),
            Ask::Remove(shard) => self.remove(kv, (sender, now), shard),
            Ask::Empty(shard) => {
                self.entrusted(sender)?;
                emptying::empty(kv, shard)
            }
            Ask::Recall(tenant, at) => recalling::recall(kv, (sender, now), (tenant, at)),
            Ask::Keep(tenant) => recalling::keep(kv, sender, tenant),
            Ask::Learn(tenant) => Err(Unlistable::Unproved(tenant)),
            Ask::Relieve(from, to) => Err(Unlistable::Unstrained(from, to)),
            Ask::Lapse(tenant) => Err(Unlistable::Unended(tenant)),
            Ask::Weigh(shard) => Err(Unlistable::Unweighed(shard)),
            Ask::Unload(tenant, _) => Err(Unlistable::Unladen(tenant)),
            Ask::Replace(shard) => Err(Unlistable::Heirless(shard)),
            Ask::Adopt(tenant) => Err(Unlistable::Ahead(tenant)),
            Ask::Clear(shard, tenant) => Err(Unlistable::Clean(shard, tenant)),
        }
    }

    /// `sender`, if they are a steward.
    fn entrusted(&self, sender: Principal) -> Result<(), Unlistable> {
        if self.stewards.contains(&sender) {
            Ok(())
        } else {
            Err(Unlistable::Unentrusted(sender))
        }
    }

    fn share(
        &self,
        kv: &FieldedState,
        sender: Principal,
        shard: ShardId,
    ) -> Result<WriteBatch, Unlistable> {
        self.entrusted(sender)?;
        Self::placed(kv, shard)?;
        let load = match Load::of(kv, shard)? {
            None => Load::default(),
            Some(load) => match load.taking() {
                Taking::Only(tenant) if load.held() > 0 => {
                    return Err(Unlistable::Reserved(shard, tenant));
                }
                Taking::Only(_) | Taking::Nothing => load.behind(Door::Open),
                Taking::Any => return Err(Unlistable::Shared(shard)),
            },
        };
        Ok(WriteBatch::new().put(numbered(SHARED, shard.get()), load.to_bytes()))
    }

    /// Says at the word of `sender` that `shard` stands as `standing` tells from
    /// `now` on.
    fn place(
        &self,
        kv: &FieldedState,
        (sender, now): (Principal, Deadline),
        (shard, standing): (ShardId, &Standing),
    ) -> Result<WriteBatch, Unlistable> {
        self.entrusted(sender)?;
        let is_heir = heirs::before(kv, shard)?.is_some();
        if is_heir || Load::of(kv, shard)?.is_some_and(|load| load.held() > 0) {
            return Err(Unlistable::Standing(shard));
        }
        removing::unused(kv, shard)?;
        standings::say(kv, (shard, standing), now)
    }

    /// That the directory was told where `shard` stands: no space goes to
    /// a shard whose committee neither its owner nor the other shards could
    /// tell.
    fn placed(kv: &FieldedState, shard: ShardId) -> Result<(), Unlistable> {
        let standing = standings::of(kv, shard)?;
        standing.map(drop).ok_or(Unlistable::Unplaced(shard))
    }

    /// Has the shard `to` hold `tenant` alone, at the word of `sender`, and the
    /// one that holds it give it there, if that is another.
    fn reserve(
        &self,
        kv: &FieldedState,
        sender: Principal,
        (tenant, to): (Tenant, ShardId),
    ) -> Result<WriteBatch, Unlistable> {
        self.entrusted(sender)?;
        Self::placed(kv, to)?;
        Self::devote(kv, (tenant, to))
    }

    /// Has the shard `to` hold `tenant` alone, and the one that holds it give
    /// it there, if that is another.
    fn devote(
        kv: &FieldedState,
        (tenant, to): (Tenant, ShardId),
    ) -> Result<WriteBatch, Unlistable> {
        let entry = heirs::settled(kv, tenant)?;
        entry.stays(tenant)?;
        let load = Load::of(kv, to)?.unwrap_or_default();
        let is_there = entry.shard() == to;
        if load.held() != u64::from(is_there) {
            return Err(Unlistable::Occupied(to));
        }
        let own = load.behind(Door::Only(tenant));
        if is_there {
            return Ok(WriteBatch::new().put(numbered(SHARED, to.get()), own.to_bytes()));
        }
        let giver = Load::holding(kv, entry.shard())?;
        Self::rehouse(kv, (tenant, entry), giver, (to, own))
    }

    /// Asks the committee of `beside` at the word of `sender` to found `shard`
    /// for `purpose`.
    fn found(
        &self,
        kv: &FieldedState,
        sender: Principal,
        ((beside, shard), purpose): ((ShardId, ShardId), Purpose),
    ) -> Result<WriteBatch, Unlistable> {
        self.entrusted(sender)?;
        Self::placed(kv, beside)?;
        if let Purpose::Only(tenant) = purpose {
            let entry = heirs::settled(kv, tenant)?;
            entry.stays(tenant)?;
        }
        removing::unused(kv, shard)?;
        founding::ask(kv, (beside, shard), purpose)
    }

    /// Removes `shard` at `now`, at the word of `sender` unless it is for nobody.
    fn remove(
        &self,
        kv: &FieldedState,
        (sender, now): (Principal, Deadline),
        shard: ShardId,
    ) -> Result<WriteBatch, Unlistable> {
        if !removing::is_idle(kv, shard)? {
            self.entrusted(sender)?;
        }
        removing::remove(kv, shard, now)
    }

    /// Places on the shard that was born beside `beside` whom it was asked for,
    /// if `proofs` show that it runs.
    ///
    /// A steward may have placed others there since, or the space it was
    /// for be gone or going: then it stays as it is, for a steward to say what
    /// becomes of it.
    fn start(
        kv: &FieldedState,
        proofs: &Proofs<'_>,
        beside: ShardId,
    ) -> Result<WriteBatch, Unlistable> {
        let wanted = founding::running(kv, proofs, beside)?;
        let shard = wanted.shard();
        let placed = if Load::of(kv, shard)?.is_some() {
            WriteBatch::new()
        } else {
            match wanted.purpose() {
                Purpose::Shared => {
                    WriteBatch::new().put(numbered(SHARED, shard.get()), Load::default().to_bytes())
                }
                Purpose::Only(tenant) => match Self::devote(kv, (tenant, shard)) {
                    Err(Unlistable::Unlisted(_) | Unlistable::Erasing(_)) => WriteBatch::new(),
                    devoted => devoted?,
                },
            }
        };
        Ok(placed.delete(founding::key(beside)))
    }

    /// Opens a space by `name` for `owner`, at the word of `sender`, at `now`.
    fn open(
        &self,
        kv: &FieldedState,
        (sender, now): (Principal, Deadline),
        (name, owner): (SpaceName, Principal),
    ) -> Result<WriteBatch, Unlistable> {
        if self.openers.admit(sender) == Admit::Forbidden {
            return Err(Unlistable::Uninvited(sender));
        }
        let key = self.naming.key(&name, owner);
        if held(kv, &key, tenant)?.is_some() {
            return Err(Unlistable::Taken(name));
        }
        let (shard, load) = Self::emptiest(kv, None)?;
        let opened = held(kv, OPENED, tenant)?.map_or(0, Tenant::get);
        let tenant = Tenant::new(next(opened)?);
        let given = self.naming.given(&name, tenant)?;
        let number = tenant.get().to_le_bytes();
        let tenancy = Tenancy::new([owner]).opened(second_of(now));
        let errand = Errand::Open(tenant, tenancy, given.as_str().into());
        let batch = load
            .ask(WriteBatch::new(), shard, &errand)?
            .put(OPENED, number)
            .put(key, number);
        let entry = Listed::opening(given, owner, (shard, load.asked()));
        entry.list(batch, tenant)
    }

    fn erase(
        kv: &FieldedState,
        sender: Principal,
        tenant: Tenant,
    ) -> Result<WriteBatch, Unlistable> {
        Self::erasing(kv, tenant, recalling::owned(kv, sender, tenant)?)
    }

    /// Has the shard of `tenant` erase it, if `proofs` show that it ended
    /// there. That is for good, so that an old proof is as good as a new one.
    fn lapse(
        kv: &FieldedState,
        proofs: &Proofs<'_>,
        tenant: Tenant,
    ) -> Result<WriteBatch, Unlistable> {
        let entry = heirs::settled(kv, tenant)?;
        if Residence::shown_ended(proofs, entry.shard(), tenant) {
            Self::erasing(kv, tenant, entry)
        } else {
            Err(Unlistable::Unended(tenant))
        }
    }

    /// Has the shard of `tenant`, of `entry`, erase it.
    fn erasing(kv: &FieldedState, tenant: Tenant, entry: Listed) -> Result<WriteBatch, Unlistable> {
        let (batch, entry) = recalling::dropped(kv, WriteBatch::new(), (tenant, entry))?;
        if entry.phase() != Phase::Lost {
            entry.stays(tenant)?;
        }
        let load = Load::holding(kv, entry.shard())?;
        let batch = load.ask(batch, entry.shard(), &Errand::Erase(tenant))?;
        let phase = Phase::Erasing(load.asked());
        entry.in_phase(phase).list(batch, tenant)
    }

    /// Has the shard of `tenant` give it to the shard `to`, and that one
    /// expect it, at the word of `sender`.
    fn shift(
        &self,
        kv: &FieldedState,
        sender: Principal,
        (tenant, to): (Tenant, ShardId),
    ) -> Result<WriteBatch, Unlistable> {
        self.entrusted(sender)?;
        let entry = heirs::settled(kv, tenant)?;
        if entry.shard() == to {
            return Err(Unlistable::Settled(tenant, to));
        }
        let taker = Load::of(kv, to)?.ok_or(Unlistable::Unshared(to))?;
        match taker.taking() {
            Taking::Only(other) if other != tenant => return Err(Unlistable::Reserved(to, other)),
            Taking::Nothing => return Err(Unlistable::Shut(to)),
            Taking::Only(_) | Taking::Any => {}
        }
        let giver = Load::holding(kv, entry.shard())?;
        Self::rehouse(kv, (tenant, entry), giver, (to, taker))
    }

    /// Has the shard of `tenant`, which `entry` and `giver` are of, give it to
    /// the shard `to`, which `taker` is of, and that one expect it.
    fn rehouse(
        kv: &FieldedState,
        (tenant, entry): (Tenant, Listed),
        giver: Load,
        (to, taker): (ShardId, Load),
    ) -> Result<WriteBatch, Unlistable> {
        entry.stays(tenant)?;
        if entry.copy().is_some() {
            return Err(Unlistable::Moving(tenant));
        }
        let number = next(held(kv, MOVED, count)?.unwrap_or(0))?;
        let going = Move::new(number, to);
        let moving = Moving::new(going, giver.asked(), taker.asked());
        let expect = Errand::Expect(tenant, Move::new(number, entry.shard()));
        let give = Errand::Give(tenant, going);
        let batch = giver.ask(WriteBatch::new(), entry.shard(), &give)?;
        let batch = taker
            .ask(batch, to, &expect)?
            .put(MOVED, number.to_le_bytes());
        entry.in_phase(Phase::Moving(moving)).list(batch, tenant)
    }

    /// Moves the busiest space of `from` to `to`, if `proofs` show that
    /// this relieves it.
    ///
    /// Nobody tells the directory the time: a proof tells of the last whole
    /// minute before it was made. An old one so moves a space that was
    /// busy once, and no more than one, as the next is to be of a later
    /// minute.
    fn relieve(
        kv: &FieldedState,
        proofs: &Proofs<'_>,
        (from, to): (ShardId, ShardId),
    ) -> Result<WriteBatch, Unlistable> {
        let unshown = || Unlistable::Unstrained(from, to);
        let ((giver, burden), (taker, idler)) =
            Self::settled(kv, proofs, (from, to))?.ok_or_else(unshown)?;
        let (tenant, _) = burden.strain().most().ok_or_else(unshown)?;
        if idler.is_filled(FULL) || !relieves(burden, idler) {
            return Err(unshown());
        }
        let entry = Self::listed(kv, tenant)?.filter(|entry| entry.shard() == from);
        let entry = entry.ok_or(Unlistable::Unlisted(tenant))?;
        Self::rehouse(kv, (tenant, entry), giver, (to, taker))
    }

    /// Moves `tenant` to `to`, if `proofs` show that its shard is about to be
    /// full, and that `to` has ample room for what it holds. As
    /// [`Tenants::relieve`], old ones move one space at most.
    fn unload(
        kv: &FieldedState,
        proofs: &Proofs<'_>,
        (tenant, to): (Tenant, ShardId),
    ) -> Result<WriteBatch, Unlistable> {
        let unshown = || Unlistable::Unladen(tenant);
        let entry = heirs::settled(kv, tenant)?;
        let left = Load::holding(kv, entry.shard())?;
        if left.taking() == Taking::Nothing {
            let taker = emptying::taking(kv, proofs, (tenant, entry.shard(), to))?;
            return Self::rehouse(kv, (tenant, entry), left, (to, taker));
        }
        let ((giver, burden), (taker, idler)) =
            Self::settled(kv, proofs, (entry.shard(), to))?.ok_or_else(unshown)?;
        let stored = Residence::shown_holding(proofs, entry.shard(), tenant).ok_or_else(unshown)?;
        if entry.shard() == to || !unloads((burden, idler), stored.bytes()) {
            return Err(unshown());
        }
        Self::rehouse(kv, (tenant, entry), giver, (to, taker))
    }

    /// What `proofs` show that the shards `from` and `to` carry, of about the
    /// same minute, after one that was moved from or to either settled; with
    /// each, how loaded it is, once one moves between them. `None` when they
    /// do not show it, or when either does not take any space.
    fn settled(
        kv: &FieldedState,
        proofs: &Proofs<'_>,
        (from, to): (ShardId, ShardId),
    ) -> Result<Option<(Carrying, Carrying)>, Unlistable> {
        let giver = Load::of(kv, from)?.ok_or(Unlistable::Unshared(from))?;
        let taker = Load::of(kv, to)?.ok_or(Unlistable::Unshared(to))?;
        let shown = Burden::shown(proofs, from).zip(Burden::shown(proofs, to));
        let are_of_now = |(burden, idler): &(Burden, Burden)| {
            let (minute, then) = (burden.minute(), idler.minute());
            minute.abs_diff(then) <= 1 && giver.settles() < minute && taker.settles() < then
        };
        if [giver, taker].map(Load::taking) != [Taking::Any; 2] {
            return Ok(None);
        }
        Ok(shown.filter(are_of_now).map(|(burden, idler)| {
            let last = burden.minute().max(idler.minute());
            let until = last.saturating_add(SETTLES);
            (
                (giver.settling(until), burden),
                (taker.settling(until), idler),
            )
        }))
    }

    /// Notes what the directory [waits for](Listed::awaits) of `tenant`, if
    /// `proofs` show it. What they show stays so, so that an old proof is as
    /// good as a new one.
    fn learn(
        &self,
        kv: &FieldedState,
        proofs: &Proofs<'_>,
        tenant: Tenant,
    ) -> Result<WriteBatch, Unlistable> {
        let entry = heirs::settled(kv, tenant)?;
        let has_run = |(shard, place): Asked| Errand::shown_run(proofs, shard) > Some(place);
        if let Some(erase) = entry.copy() {
            return if has_run(erase) {
                Self::cleared(tenant, entry, erase)
            } else {
                Err(Unlistable::Unproved(tenant))
            };
        }
        match entry.phase() {
            Phase::Moving(moving) => {
                let landed = (moving.to(), moving.number());
                let since = Residence::shown_landed(proofs, landed, tenant)
                    .ok_or(Unlistable::Unproved(tenant))?;
                entry.land(
                    kv,
                    WriteBatch::new(),
                    (tenant, moving),
                    (Phase::Open, since),
                )
            }
            Phase::Recalling(recalling) => {
                recalling::recalled(kv, proofs, tenant, (entry, recalling))
            }
            Phase::Asking(asking) => adopting::answered(kv, proofs, tenant, (entry, asking)),
            Phase::Erasing(place) if has_run((entry.shard(), place)) => {
                self.buried(kv, tenant, (entry, place))
            }
            Phase::Open | Phase::Lost | Phase::Erasing(_) => Err(Unlistable::Unproved(tenant)),
        }
    }

    /// Lists `tenant`, of `entry`, without the copy that is erased, and all that
    /// the shard it was on was asked of it before.
    fn cleared(
        tenant: Tenant,
        entry: Listed,
        (shard, place): Asked,
    ) -> Result<WriteBatch, Unlistable> {
        let (entry, spent) = entry.unspent(shard);
        let batch = WriteBatch::new().delete(Errand::key(shard, place));
        entry.copied(None).list(unasking(batch, &spent), tenant)
    }

    /// Forgets `tenant`, of `entry`, with the errands about it: its shard
    /// erased it by the one at `place`.
    fn buried(
        &self,
        kv: &FieldedState,
        tenant: Tenant,
        (entry, place): (Listed, u64),
    ) -> Result<WriteBatch, Unlistable> {
        let shard = entry.shard();
        let load = Load::holding(kv, shard)?.less();
        let batch = WriteBatch::new()
            .put(numbered(SHARED, shard.get()), load.to_bytes())
            .delete(Self::entry_key(tenant))
            .delete(entry::pending(tenant))
            .delete(self.naming.key_of(entry.name(), entry.owner()))
            .delete(Errand::key(shard, entry.opened()))
            .delete(Errand::key(shard, place));
        let batch = recalling::erased(kv, batch, tenant)?;
        Ok(unasking(batch, &entry.unspent(shard).1))
    }
}

/// Whether a shard that carries `laden` is about to be full, and one that
/// carries `roomy` has ample room for a space from there that holds
/// `bytes`: it takes others after that.
fn unloads((laden, roomy): (Burden, Burden), bytes: u64) -> bool {
    bytes > 0 && laden.is_filled(Burden::LADEN) && !roomy.with(bytes, laden).is_filled(ROOMY)
}

/// Whether a shard whose spaces used `strain` of the units `allowed` is
/// busy, and moving the busiest of them to a shard with the strain of `idler`
/// helps: that one is then under no more than three quarters of the strain
/// that this one was. So each move leaves the busier of the two less so, and a
/// space that keeps a shard busy alone is not moved about for nothing.
fn relieves(burden: Burden, idler: Burden) -> bool {
    let units = u128::from(burden.strain().units());
    let busiest = burden.strain().most().map_or(0, |(_, most)| most);
    let after = u128::from(idler.strain().units()).saturating_add(busiest.into());
    burden.is_strained(BUSY) && after.saturating_mul(4) <= units.saturating_mul(3)
}

/// Reads a space's number, `u64`.
fn tenant(reader: &mut Reader<'_>) -> Result<Tenant, DecodeError> {
    reader.read().map(Tenant::new)
}

/// Reads a count, `u64`.
fn count(reader: &mut Reader<'_>) -> Result<u64, DecodeError> {
    reader.read()
}

/// What `kv` holds under `key`, as `decode` reads all of it.
fn held<T>(
    kv: &FieldedState,
    key: &[u8],
    decode: impl FnOnce(&mut Reader<'_>) -> Result<T, DecodeError>,
) -> Result<Option<T>, Unlistable> {
    kv.get(key)?
        .map(|bytes| whole(&bytes, decode))
        .transpose()
        .map_err(Unlistable::Unreadable)
}

/// The ask `command` encodes.
fn asked(command: &[u8]) -> Result<Ask, Unlistable> {
    whole(command, Ask::decode).map_err(Unlistable::Garbled)
}

/// `changes`, as a shard's rules tell them.
fn told(changes: Result<WriteBatch, Unlistable>) -> Result<Command, Undone<Disallowed>> {
    changes.map(Command::Kv).map_err(|refusal| {
        if let Unlistable::Fault(fault) = refusal {
            Undone::Fault(fault)
        } else {
            Disallowed::new(refusal).into()
        }
    })
}

impl Rules for Tenants {
    /// What `command`, an [`Ask`] as it encodes, changes.
    fn read(
        &self,
        kv: &FieldedState,
        (sender, now): (Principal, Deadline),
        command: &[u8],
    ) -> Result<Command, Undone<Disallowed>> {
        told(asked(command).and_then(|ask| self.answer(kv, (sender, now), ask)))
    }

    /// Which spaces there are, whose each is and where: whoever looks for
    /// one by its name reads that.
    fn shows(
        &self,
        _kv: &FieldedState,
        _guest: Option<Principal>,
        _spans: &[Span],
    ) -> Result<(), Undone<Disallowed>> {
        Ok(())
    }

    /// What `command`, an [`Ask::Learn`], [`Ask::Relieve`], [`Ask::Lapse`],
    /// [`Ask::Weigh`], [`Ask::Unload`], [`Ask::Start`], [`Ask::Replace`],
    /// [`Ask::Adopt`] or [`Ask::Clear`], changes on `proofs` of what shards
    /// hold. Nothing else is asked on proofs.
    fn shown(
        &self,
        kv: &FieldedState,
        proofs: &Proofs<'_>,
        command: &[u8],
    ) -> Result<Command, Undone<Disallowed>> {
        told(asked(command).and_then(|ask| match ask {
            Ask::Learn(tenant) => self.learn(kv, proofs, tenant),
            Ask::Relieve(from, to) => Self::relieve(kv, proofs, (from, to)),
            Ask::Lapse(tenant) => Self::lapse(kv, proofs, tenant),
            Ask::Weigh(shard) => Self::weigh(kv, proofs, shard),
            Ask::Unload(tenant, to) => Self::unload(kv, proofs, (tenant, to)),
            Ask::Start(beside) => Self::start(kv, proofs, beside),
            Ask::Replace(shard) => adopting::replace(kv, proofs, shard),
            Ask::Adopt(tenant) => adopting::adopt(kv, proofs, tenant),
            Ask::Clear(shard, tenant) => adopting::clear(kv, proofs, (shard, tenant)),
            Ask::Share(_)
            | Ask::Open(_)
            | Ask::OpenFor(..)
            | Ask::Erase(_)
            | Ask::Recall(..)
            | Ask::Keep(_)
            | Ask::Move(..)
            | Ask::Reserve(..)
            | Ask::Stand(..)
            | Ask::Succeed(..)
            | Ask::Found(..)
            | Ask::Bear(..)
            | Ask::Remove(_)
            | Ask::Empty(_) => Err(Unlistable::Needless),
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::net::SocketAddr;

    use oleaph_bft::{
        Committee, Domain, Epoch, Errand, Rules as _, Tenancy, Tenant, Undone, Vouchers, Writers,
        second_of,
    };
    use oleaph_consensus::{NodeId, Peer};
    use oleaph_crypto::{Algorithm, Principal, SigningKey};
    use oleaph_shard::ShardId;
    use oleaph_storage::{Deadline, FieldedState, Span, Version};

    use super::founding::Purpose;
    use super::{Ask, Naming, Phase, Tenants, held, tenant};
    use crate::SpaceName;
    use crate::nodes::standing::Standing;

    const EAST: ShardId = ShardId::new(3);
    const WEST: ShardId = ShardId::new(5);
    const FIRST: Tenant = Tenant::new(1);
    const SECOND: Tenant = Tenant::new(2);
    const NOW: Deadline = Deadline::from_nanos(70_500_000_000);

    fn principal(name: &str) -> Principal {
        Principal::from_bytes(name.as_bytes()).unwrap()
    }

    /// The tenancy of a space of `owner` opened by now.
    fn held_by(owner: &str) -> Tenancy {
        Tenancy::new([principal(owner)]).opened(second_of(NOW))
    }

    fn open(name: &str) -> Ask {
        Ask::Open(name.parse().unwrap())
    }

    /// Has the directory `sam` stewards do what `sender` asks, and returns
    /// why it does not; nothing when it does.
    fn ask(kv: &mut FieldedState, sender: &str, ask: &Ask) -> String {
        ask_of(&Tenants::new([principal("sam")]), kv, sender, ask)
    }

    /// The same, of the directory of these `rules`.
    fn ask_of(rules: &Tenants, kv: &mut FieldedState, sender: &str, ask: &Ask) -> String {
        let bytes = ask.to_bytes().unwrap();
        match rules.read(kv, (principal(sender), NOW), &bytes) {
            Ok(command) => {
                let version = Version::new(kv.version().get().strict_add(1));
                let _outcome = kv.apply(version, command).unwrap();
                String::new()
            }
            Err(Undone::Refused(why)) => why.to_string(),
            Err(other) => panic!("{other:?}"),
        }
    }

    /// A directory that places spaces on `EAST` and `WEST`.
    fn directory() -> FieldedState {
        let mut kv = FieldedState::default();
        for shard in [EAST, WEST] {
            for asked in [stand(shard), Ask::Share(shard)] {
                assert_eq!(ask(&mut kv, "sam", &asked), "");
            }
        }
        kv
    }

    /// Says that `shard` stands in the hands of one member.
    fn stand(shard: ShardId) -> Ask {
        let key = SigningKey::from_seed(Algorithm::MlDsa65, [1; 32]).verifying_key();
        let committee = Committee::new(BTreeMap::from([(NodeId::new(1), key.clone())])).unwrap();
        let peer = Peer::new(SocketAddr::from(([127, 0, 0, 1], 7001)), key);
        let peers = BTreeMap::from([(NodeId::new(1), peer)]);
        let vouchers = Vouchers::new(Epoch::FIRST, committee, Domain::new([1; 32]));
        Ask::Stand(shard, Box::new(Standing::new(vouchers, peers)))
    }

    fn refused(kv: &mut FieldedState, sender: &str, asked: &Ask, why: &str) {
        let refusal = ask(kv, sender, asked);
        assert!(refusal.contains(why), "{refusal}");
    }

    #[test]
    fn whoever_asks_reads_the_directory() {
        let shown = Tenants::new([principal("sam")]).shows(&directory(), None, &[Span::FULL]);
        assert!(shown.is_ok(), "{shown:?}");
    }

    //= docs/shared-shards.md#where-spaces-go
    //# New spaces go to the shard that has the fewest, among those filled to
    //# less than 85%.
    #[test]
    fn a_space_opens_where_the_fewest_are() {
        let mut kv = directory();
        for (name, owner) in [("shop", "ann"), ("game", "bob"), ("blog", "ann")] {
            assert_eq!(ask(&mut kv, owner, &open(name)), "", "{name}");
        }
        let shop: SpaceName = "shop".parse().unwrap();
        let key = Naming::AsAsked.key(&shop, principal("bob"));
        assert_eq!(held(&kv, &key, tenant).unwrap(), Some(FIRST));
        let listed = Tenants::listed(&kv, FIRST).unwrap().unwrap();
        assert_eq!(listed.name(), &shop);
        assert_eq!(listed.owner(), principal("ann"));
        assert_eq!((listed.shard(), listed.phase()), (EAST, Phase::Open));

        let errands = [
            (EAST, 0, FIRST, "ann", "shop"),
            (WEST, 0, SECOND, "bob", "game"),
            (EAST, 1, Tenant::new(3), "ann", "blog"),
        ];
        for (shard, place, tenant, owner, name) in errands {
            let wanted = Errand::Open(tenant, held_by(owner), name.into());
            let errand = Tenants::errand(&kv, shard, place).unwrap();
            assert_eq!(errand, Some(wanted), "{shard} {place}");
            let entry = Tenants::listed(&kv, tenant).unwrap().unwrap();
            assert_eq!(entry.opened(), place, "{tenant}");
        }
        assert_eq!(Tenants::errand(&kv, WEST, 1).unwrap(), None, "no more");
    }

    //= docs/shared-shards.md#use-a-space
    //# Only that key reads, writes and erases it.
    #[test]
    fn only_its_owner_erases_a_space_and_once() {
        let mut kv = directory();
        assert_eq!(ask(&mut kv, "ann", &open("shop")), "");
        let erase = Ask::Erase(FIRST);
        refused(&mut kv, "bob", &erase, "not the owner");
        assert_eq!(ask(&mut kv, "ann", &erase), "");
        let errand = Tenants::errand(&kv, EAST, 1).unwrap();
        assert_eq!(errand, Some(Errand::Erase(FIRST)), "asked");
        let listed = Tenants::listed(&kv, FIRST).unwrap().unwrap();
        assert_eq!(listed.phase(), Phase::Erasing(1));
        refused(&mut kv, "ann", &erase, "being erased already");
        refused(&mut kv, "ann", &Ask::Erase(SECOND), "t2 is not listed");
        // Nothing says yet that it is gone.
        refused(
            &mut kv,
            "bob",
            &Ask::Learn(FIRST),
            "no proof shows t1 moved or erased",
        );
        refused(&mut kv, "bob", &open("shop"), "is taken");
    }

    #[test]
    fn a_name_is_one_spaces() {
        let mut kv = directory();
        assert_eq!(ask(&mut kv, "ann", &open("shop")), "");
        refused(&mut kv, "bob", &open("shop"), "the name shop is taken");
        assert_eq!(Tenants::listed(&kv, SECOND).unwrap(), None, "none opened");
    }

    //= docs/shared-shards.md#tag-the-names
    //# Everybody can open a `shop`, and each gets a different tag.
    #[test]
    fn a_directory_that_tags_names_gives_each_owner_their_own() {
        let mut kv = directory();
        let rules = Tenants::new([principal("sam")]).called(Naming::Tagged);
        assert_eq!(rules.naming(), Naming::Tagged);
        let called = |listing: &FieldedState, tenant| {
            let listed = Tenants::listed(listing, tenant).unwrap().unwrap();
            listed.name().to_string()
        };
        for owner in ["ann", "bob"] {
            assert_eq!(ask_of(&rules, &mut kv, owner, &open("shop")), "", "{owner}");
        }
        assert_eq!(
            [FIRST, SECOND].map(|tenant| called(&kv, tenant)),
            ["shop-r6f6zyk", "shop-gbtczx4"]
        );
        // Whoever opened one by the name has that one.
        let again = ask_of(&rules, &mut kv, "ann", &open("shop"));
        assert!(again.contains("the name shop is taken"), "{again}");
        // What another goes by is only the start of one's own.
        assert_eq!(ask_of(&rules, &mut kv, "eve", &open("shop-r6f6zyk")), "");
        assert_eq!(called(&kv, Tenant::new(3)), "shop-r6f6zyk-6h7jzvn");
        let long = ask_of(&rules, &mut kv, "ann", &open(&"a".repeat(56)));
        assert!(long.contains("too long"), "{long}");
    }

    //= docs/shared-shards.md#charge-for-it
    //# It can neither write nor erase it afterwards.
    #[test]
    fn a_space_opened_for_another_is_theirs() {
        let mut kv = directory();
        let open_for = |name: &str, owner| Ask::OpenFor(name.parse().unwrap(), principal(owner));
        assert_eq!(ask(&mut kv, "bob", &open_for("shop", "ann")), "");
        let listed = Tenants::listed(&kv, FIRST).unwrap().unwrap();
        assert_eq!(listed.owner(), principal("ann"));
        let errand = Tenants::errand(&kv, EAST, 0).unwrap();
        assert_eq!(
            errand,
            Some(Errand::Open(FIRST, held_by("ann"), "shop".into())),
            "she writes to it"
        );
        refused(&mut kv, "bob", &Ask::Erase(FIRST), "not the owner");
        refused(&mut kv, "bob", &open_for("shop", "bob"), "is taken");
    }

    //= docs/shared-shards.md#charge-for-it
    //# only that principal opens spaces
    #[test]
    fn only_openers_open_where_there_are_some() {
        let mut kv = directory();
        let openers = Writers::Only([principal("cat")].into());
        let rules = Tenants::new([principal("sam")]).opened_by(openers);
        let for_ann = Ask::OpenFor("shop".parse().unwrap(), principal("ann"));
        for sender in ["ann", "sam"] {
            for asked in [&open("shop"), &for_ann] {
                let refusal = ask_of(&rules, &mut kv, sender, asked);
                assert!(refusal.contains("may not open spaces"), "{refusal}");
            }
        }
        assert_eq!(ask_of(&rules, &mut kv, "cat", &for_ann), "");
        assert_eq!(ask_of(&rules, &mut kv, "cat", &open("till")), "");
        let owner = |tenant| Tenants::listed(&kv, tenant).unwrap().unwrap().owner();
        assert_eq!([FIRST, SECOND].map(owner), ["ann", "cat"].map(principal));
        // What is hers she erases as before.
        assert_eq!(ask_of(&rules, &mut kv, "ann", &Ask::Erase(FIRST)), "");
    }

    #[test]
    fn the_directory_lists_its_spaces_and_those_it_waits_for() {
        let mut kv = directory();
        for name in ["shop", "game", "blog"] {
            assert_eq!(ask(&mut kv, "ann", &open(name)), "", "{name}");
        }
        assert_eq!(ask(&mut kv, "ann", &Ask::Erase(SECOND)), "");
        let numbers = |listed: Vec<(Tenant, super::Listed)>| -> Vec<u64> {
            listed.iter().map(|(tenant, _)| tenant.get()).collect()
        };
        assert_eq!(numbers(Tenants::first(&kv, 9).unwrap()), [1, 2, 3]);
        assert_eq!(numbers(Tenants::first(&kv, 2).unwrap()), [1, 2]);
        let erasing = Tenants::pending(&kv, 9).unwrap();
        assert_eq!(erasing.first().unwrap().1.shard(), WEST);
        assert_eq!(numbers(erasing), [2]);
    }

    //= docs/shared-shards.md#set-it-up
    //# `steward <principal>`: who may add shards to it
    #[test]
    fn a_steward_alone_says_which_shards_are_shared() {
        let mut kv = FieldedState::default();
        refused(&mut kv, "ann", &open("shop"), "no shard takes");
        refused(&mut kv, "ann", &Ask::Share(EAST), "no steward");
        refused(
            &mut kv,
            "sam",
            &Ask::Share(EAST),
            "nobody said where s3 stands",
        );
        assert_eq!(ask(&mut kv, "sam", &stand(EAST)), "");
        assert_eq!(ask(&mut kv, "sam", &Ask::Share(EAST)), "");
        refused(&mut kv, "sam", &Ask::Share(EAST), "shared already");
    }

    #[test]
    fn what_asks_nothing_is_refused() {
        let rules = Tenants::new([principal("sam")]);
        let mut long = Ask::Erase(FIRST).to_bytes().unwrap();
        long.push(0);
        let founding = Ask::Found(EAST, WEST, Purpose::Shared).to_bytes();
        let mut strange = founding.unwrap();
        assert_eq!(strange.pop(), Some(0), "for all");
        strange.push(2);
        for bytes in [vec![], vec![9], long, strange] {
            let read = rules.read(&directory(), (principal("sam"), Deadline::ZERO), &bytes);
            assert!(read.is_err(), "{bytes:?}");
        }
    }
}
