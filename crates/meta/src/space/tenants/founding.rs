//! Shards that the directory asks the committee of another to found.
//!
//! A steward asks for one beside a shard that is there already, for a
//! space to have to itself or for all to share, under an id no shard has.
//! The directory keeps one such ask of each shard, by its round: the count of
//! all it ever asked. What comes of it takes three steps, which the directory
//! takes as it learns of the one before.
//!
//! 1. The members of the committee read the ask, each posts the key it is to
//!    vote with in the new shard, and a quorum of them consents to the
//!    [`Founding`](oleaph_bft::Founding) that names those.
//! 2. On that consent the directory says where the new shard stands, and
//!    records that it was born beside the other: whose ledger, as it follows
//!    the directory next, hands its members the empty start of it
//!    ([`Listing::founding`](oleaph_bft::Listing::founding)).
//! 3. Once a proof of the new shard itself shows that it runs, the directory
//!    places on it whom it was asked for. No space moves before that, so
//!    that none waits for a shard to start.
//!
//! ```text
//! tenants/founded                  how many shards it ever asked for, u64:
//!                                  the round of the last
//! tenants/founding/<shard>         what it asks of the committee of a shard
//! tenants/born/<shard><shard>      of a shard born beside the first: how
//!                                  often the directory had said where a
//!                                  shard stands, then, u64; gone once
//!                                  that is [removed](super::removing)
//! ```

use std::ops::Bound;

use oleaph_bft::{Change, Consented, Epoch, Errand, Proofs, Reshaping, Tenant, Vouchers};
use oleaph_codec::{DecodeError, Reader};
use oleaph_shard::ShardId;
use oleaph_storage::{Deadline, FieldedState, Span, WriteBatch};

use super::{Unlistable, count, held, next, numbered, shard_of, standings, tenant};
use crate::nodes::standing::Standing;
use crate::{under, whole};

const FOUNDED: &[u8] = b"tenants/founded";
const FOUNDINGS: &[u8] = b"tenants/founding/";
const BORN: &[u8] = b"tenants/born/";

/// Whom a shard is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Purpose {
    /// All the directory opens or moves there.
    Shared,
    /// This space alone, which moves there.
    Only(Tenant),
}

impl Purpose {
    /// Writes 0 shared, or 1 and the number of the one it is for, `u64`.
    pub(super) fn put(self, out: &mut Vec<u8>) {
        match self {
            Self::Shared => out.push(0),
            Self::Only(tenant) => {
                out.push(1);
                out.extend_from_slice(&tenant.get().to_le_bytes());
            }
        }
    }

    /// Reads what [`Purpose::put`] wrote.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            0 => Ok(Self::Shared),
            1 => tenant(reader).map(Self::Only),
            tag => Err(DecodeError::Tag(tag)),
        }
    }
}

/// How far a shard that the directory asked for is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Stage {
    /// The committee it is to be founded by is to consent to it.
    Wanted,
    /// The committee did, and the directory says where it stands: nothing
    /// proved yet that it runs.
    Born,
}

/// A shard that the directory asked the committee of another for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wanted {
    round: u64,
    shard: ShardId,
    purpose: Purpose,
    stage: Stage,
}

impl Wanted {
    /// Which of all the directory's asks for a shard it is.
    #[must_use]
    pub const fn round(self) -> u64 {
        self.round
    }

    /// The id the shard is to have.
    #[must_use]
    pub const fn shard(self) -> ShardId {
        self.shard
    }

    /// Whom it is for.
    #[must_use]
    pub const fn purpose(self) -> Purpose {
        self.purpose
    }

    /// How far it is.
    #[must_use]
    pub const fn stage(self) -> Stage {
        self.stage
    }

    /// Reads the value under [`key`].
    ///
    /// # Errors
    ///
    /// When `bytes` hold anything else.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, DecodeError> {
        whole(bytes, Self::decode)
    }

    /// The round and the shard, `u64` each, the purpose, then the stage: 0
    /// wanted or 1 born.
    fn to_bytes(self) -> Vec<u8> {
        let mut bytes = [self.round, self.shard.get()]
            .map(u64::to_le_bytes)
            .concat();
        self.purpose.put(&mut bytes);
        bytes.push(match self.stage {
            Stage::Wanted => 0,
            Stage::Born => 1,
        });
        bytes
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            round: reader.read()?,
            shard: ShardId::new(reader.read()?),
            purpose: Purpose::decode(reader)?,
            stage: match reader.read::<u8>()? {
                0 => Stage::Wanted,
                1 => Stage::Born,
                tag => return Err(DecodeError::Tag(tag)),
            },
        })
    }
}

/// The key of what the directory asks of the committee of `beside`, which
/// [`Wanted::from_bytes`] reads.
#[must_use]
pub fn key(beside: ShardId) -> Vec<u8> {
    numbered(FOUNDINGS, beside.get())
}

/// The shard that the directory in `kv` asked for beside `beside`, if it waits
/// for one.
///
/// # Errors
///
/// When what `kv` holds of it does not read.
pub fn of(kv: &FieldedState, beside: ShardId) -> Result<Option<Wanted>, Unlistable> {
    held(kv, &key(beside), Wanted::decode)
}

/// Every shard that the directory in `kv` waits for, each with the one it is
/// to be founded beside, by the ids of those.
///
/// # Errors
///
/// When what `kv` holds of them does not read.
pub fn all(kv: &FieldedState) -> Result<Vec<(ShardId, Wanted)>, Unlistable> {
    let (first, last) = (key(ShardId::new(0)), key(ShardId::new(u64::MAX)));
    let records = kv.range(Bound::Included(&first), Bound::Included(&last));
    let wanted = records.map(|record| {
        let (key, bytes) = record?;
        let wanted = Wanted::from_bytes(&bytes).map_err(Unlistable::Unreadable)?;
        Ok((shard_of(&key, FOUNDINGS)?, wanted))
    });
    wanted.collect()
}

/// The key of when `shard` was born beside `beside`.
pub(super) fn born_key(beside: ShardId, shard: ShardId) -> Vec<u8> {
    [
        numbered(BORN, beside.get()).as_slice(),
        &shard.get().to_be_bytes(),
    ]
    .concat()
}

/// Every shard that was born beside another and is there yet, each after that
/// one, by the ids of those.
pub(super) fn born(kv: &FieldedState) -> Result<Vec<(ShardId, ShardId)>, Unlistable> {
    let [first, last] = [0, u64::MAX].map(ShardId::new).map(|id| born_key(id, id));
    let records = kv.range(Bound::Included(&first), Bound::Included(&last));
    let born = records.map(|record| {
        let (key, _since) = record?;
        let ids = key
            .strip_prefix(BORN)
            .and_then(|ids| ids.split_last_chunk());
        let (beside, shard) = ids.ok_or(Unlistable::Unreadable(DecodeError::Invalid))?;
        let shard = ShardId::new(u64::from_be_bytes(*shard));
        Ok((shard_of(beside, b"")?, shard))
    });
    born.collect()
}

/// The span of the shards that were born beside `beside`.
pub(super) fn births(beside: ShardId) -> Option<Span> {
    under(&numbered(BORN, beside.get()))
}

/// The shard born beside another that the record under `key` with the value
/// `bytes` is of, and from which count on the directory says so; `None` of
/// another record.
pub(super) fn birth(key: &[u8], bytes: &[u8]) -> Result<Option<(ShardId, u64)>, Unlistable> {
    let Some((_beside, shard)) = key
        .strip_prefix(BORN)
        .and_then(|ids| ids.split_first_chunk::<8>())
    else {
        return Ok(None);
    };
    let shard = shard_of(shard, b"")?;
    let since = whole(bytes, count).map_err(Unlistable::Unreadable)?;
    Ok(Some((shard, since)))
}

/// What the directory in `kv` holds once it asks the committee of `beside`,
/// which stands somewhere, to found `shard` for `purpose`: in place of any it
/// asked of that before.
pub(super) fn ask(
    kv: &FieldedState,
    (beside, shard): (ShardId, ShardId),
    purpose: Purpose,
) -> Result<WriteBatch, Unlistable> {
    let is_wanted = |(other, wanted): &(ShardId, Wanted)| *other != beside && wanted.shard == shard;
    if standings::of(kv, shard)?.is_some() || all(kv)?.iter().any(is_wanted) {
        return Err(Unlistable::Founded(shard));
    }
    let round = next(held(kv, FOUNDED, count)?.unwrap_or(0))?;
    let wanted = Wanted {
        round,
        shard,
        purpose,
        stage: Stage::Wanted,
    };
    Ok(WriteBatch::new()
        .put(FOUNDED, round.to_le_bytes())
        .put(key(beside), wanted.to_bytes()))
}

/// What the directory in `kv` holds once the committee of `beside` founded the
/// shard it was asked for, if `consented` is its consent to that, at `now`.
pub(super) fn bear(
    kv: &FieldedState,
    (beside, consented): (ShardId, Consented),
    now: Deadline,
) -> Result<WriteBatch, Unlistable> {
    let wanted = of(kv, beside)?.filter(|wanted| wanted.stage == Stage::Wanted);
    let wanted = wanted.ok_or(Unlistable::Unasked(beside))?;
    let unconsented = || Unlistable::Unconsented(beside);
    let parent = standings::of(kv, beside)?.ok_or(Unlistable::Unplaced(beside))?;
    let Some((Reshaping::Found(founding), _signatures)) = consented.open(beside, parent.vouchers())
    else {
        return Err(unconsented());
    };
    let asked = (founding.round(), founding.shard()) == (wanted.round, wanted.shard);
    let seated = founding.seats(parent.vouchers().committee());
    if !asked || seated.is_err() {
        return Err(unconsented());
    }
    let heirs = founding.heirs().clone();
    let first = Change::new(Epoch::FIRST, heirs, parent.peers().clone());
    let vouchers = Vouchers::first(wanted.shard, &first.ok_or_else(unconsented)?);
    let standing = Standing::new(vouchers, parent.peers().clone());
    let batch = standings::say(kv, (wanted.shard, &standing), now)?;
    let since = next(standings::said(kv)?)?;
    let born = born_key(beside, wanted.shard);
    let stage = Stage::Born;
    Ok(batch
        .put(born, since.to_le_bytes())
        .put(key(beside), Wanted { stage, ..wanted }.to_bytes()))
}

/// The shard that was born beside `beside`, if the directory in `kv` waits for
/// a proof that it runs and `proofs` show that.
pub(super) fn running(
    kv: &FieldedState,
    proofs: &Proofs<'_>,
    beside: ShardId,
) -> Result<Wanted, Unlistable> {
    let wanted = of(kv, beside)?.filter(|wanted| wanted.stage == Stage::Born);
    let wanted = wanted.ok_or(Unlistable::Unasked(beside))?;
    if Errand::shows_running(proofs, wanted.shard) {
        Ok(wanted)
    } else {
        Err(Unlistable::Unborn(wanted.shard))
    }
}
