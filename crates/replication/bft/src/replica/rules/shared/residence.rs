//! Where a space is, as a shard's record of it says: on the shard, given
//! to another, or on its way from one.
//!
//! The directory moves a space by an errand to each of the two shards,
//! which know the move by its number. Anyone brings what the giver holds to
//! the taker, a [chunk](Awaited::chunk) at a time, in the order of the keys,
//! each with a proof that the giver held it. The taker keeps how far it came.
//!
//! The giver takes writes to it meanwhile, and keeps what changes in a
//! [trail](Leaving) past the space's keys, which so comes after them.
//! Once the taker has nearly all, which anyone proves to the giver, that lets
//! it go: it takes no more writes, and ends the trail. The taker holds the
//! space once that end came, and lets no one write to it before. So
//! nobody writes to it only while the last chunk is brought. The giver keeps
//! what it held until it erases it.
//!
//! A space that is brought back [as it was](Bygone) moves too, but what it
//! holds comes from a record of then, not from its giver.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::merkle;
use oleaph_shard::ShardId;
use oleaph_storage::{
    AppName, Backed, Command, Deadline, Digest, FieldedState, Install, Installed, Lifetime, Limit,
    Order, Packed, Prefix, Span, Version, Window, WriteBatch,
};

use super::super::makeup::Makeup;
use super::{
    Account, Disallowed, Move, Prices, Proofs, Roll, Standing, Stored, Tenancy, Tenant, Usage,
    second_of,
};
use crate::rejection::{Faulty as _, Undone};

pub use self::bygone::{Bygone, Testimony};
pub use self::trail::Leaving;

use self::bygone::Recalled;
use self::trail::Change;

mod bygone;
mod trail;

const HERE: u8 = 1;
const GIVEN: u8 = 2;
const AWAITED: u8 = 3;
const LEAVING: u8 = 4;

/// The most keys of a space on its way that one command brings, and how
/// many bytes of them are enough: more would keep the shard from the writes
/// of its other spaces for too long, or not fit in a command.
const CHUNK: Limit = Limit::entries(4096).within(1 << 20);

/// How far a space on its way came.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Came {
    /// The giver's version the first of it was read at: the space was
    /// leaving by then.
    since: Version,
    /// The last key that came.
    last: Vec<u8>,
    /// What the giver kept of it.
    tenancy: Tenancy,
}

/// A space on its way to a shard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Awaited {
    by: Move,
    from: Source,
}

/// What a space on its way comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Source {
    /// What its giver holds, as far as that came: none before the first chunk.
    Giver(Option<Came>),
    /// What a shard held once.
    Record(Recalled),
}

impl Awaited {
    /// The move that brings it.
    #[must_use]
    pub const fn by(&self) -> Move {
        self.by
    }

    /// What the next chunk of `tenant` holds of its giver's keys: a proof of
    /// this window is what the shard takes. None of one that is brought back
    /// [as it was](Self::recalled), until all that it held then came: then its
    /// record, once the giver let it go.
    #[must_use]
    pub fn chunk(&self, tenant: Tenant) -> Option<Window> {
        let came = match &self.from {
            Source::Giver(came) => came.as_ref(),
            Source::Record(recalled) => {
                let record = Span::only(&tenant.record()).into();
                return recalled.is_copied(tenant).then_some(record);
            }
        };
        let first = came.map_or_else(
            || tenant.record(),
            |came| [came.last.as_slice(), &[0]].concat(),
        );
        Some(Window::new(
            Span::new(first, tenant.end())?,
            Order::Ascending,
            CHUNK,
        ))
    }

    /// Where the next chunk of `tenant` comes from, if it is brought back as it
    /// was, and not all that it held then came yet; the attested root of the state
    /// to read it in, once the first came; and what it holds: a proof of this
    /// window is what the shard takes.
    #[must_use]
    pub fn recalled(&self, tenant: Tenant) -> Option<(&Bygone, Option<merkle::Digest>, Window)> {
        let Source::Record(recalled) = &self.from else {
            return None;
        };
        let window = recalled.chunk(tenant)?;
        Some((recalled.from(), recalled.state(), window))
    }

    /// The same, if it is brought back by this move as `bygone` tells, whose
    /// giver is that of `by` now: what came so far is no less good for that.
    pub(super) fn given_by(&self, by: Move, bygone: &Bygone) -> Option<Self> {
        let Source::Record(recalled) = &self.from else {
            return None;
        };
        let is_same = self.by.number() == by.number() && recalled.from() == bygone;
        is_same.then(|| Self { by, ..self.clone() })
    }

    /// How many changes of the trail of `tenant` came; `None` while its keys
    /// did not all come.
    fn read(&self, tenant: Tenant) -> Option<u64> {
        let Source::Giver(came) = &self.from else {
            return None;
        };
        let last = came.as_ref()?.last.as_slice();
        if last == tenant.fence() {
            return Some(0);
        }
        tenant.trailed(last)?.checked_add(1)
    }

    /// Whether all the keys of `tenant` came, and only what changed since is
    /// left to bring.
    #[must_use]
    pub fn is_copied(&self, tenant: Tenant) -> bool {
        match &self.from {
            Source::Giver(_) => self.read(tenant).is_some(),
            Source::Record(recalled) => recalled.is_copied(tenant),
        }
    }

    /// Whether nearly all of `tenant` came, which is `leaving` its giver: that
    /// lets it go then. Of one that is brought back as it was, no change since
    /// is to come.
    #[must_use]
    pub fn is_near(&self, tenant: Tenant, leaving: &Leaving) -> bool {
        match &self.from {
            Source::Giver(_) => self.read(tenant).is_some_and(|read| leaving.is_near(read)),
            Source::Record(recalled) => recalled.is_copied(tenant),
        }
    }

    /// The spaces on their way to the shard whose state is `kv`, by their
    /// numbers.
    ///
    /// # Errors
    ///
    /// When `kv` cannot be read, or holds something else in their place.
    pub fn all(kv: &FieldedState) -> Result<BTreeSet<Tenant>, Undone<Disallowed>> {
        Roll::AWAITED.of(kv)
    }
}

/// `batch`, which also has the shard whose state is `kv` expect `tenant` by the
/// move `by`: as it was, if it is brought back.
///
/// # Errors
///
/// As [`Awaited::all`], or when a record does not encode.
pub(super) fn expect(
    kv: &FieldedState,
    (tenant, by, bygone): (Tenant, Move, Option<&Bygone>),
    batch: WriteBatch,
) -> Result<WriteBatch, Undone<Disallowed>> {
    let from = bygone.map_or(Source::Giver(None), |from| {
        Source::Record(Recalled::new(from.clone()))
    });
    let awaited = Residence::Awaited(Awaited { by, from });
    awaited.put(tenant, Roll::AWAITED.with(kv, tenant, batch)?)
}

/// What a shard's record of a space says.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Residence {
    /// It is on the shard, which its writers write to.
    Here {
        /// The number of the move that brought it; zero when it was opened
        /// there.
        since: u64,
        /// What the shard keeps of it.
        tenancy: Tenancy,
    },
    /// It is on the shard, which its writers write to, but is about to be
    /// given to another.
    Leaving(Leaving, Tenancy),
    /// The shard gave it to another by this move, and keeps what it held of
    /// it, as it was, until the directory has it erase that.
    Given(Move, Tenancy),
    /// It is on its way to the shard.
    Awaited(Awaited),
}

impl Residence {
    /// Where one is that is opened on the shard.
    pub(crate) const fn opened(tenancy: Tenancy) -> Self {
        Self::Here { since: 0, tenancy }
    }

    /// What the shard keeps of it, if it is there: its writers write to it.
    #[must_use]
    pub const fn there(&self) -> Option<&Tenancy> {
        match self {
            Self::Here { tenancy, .. } | Self::Leaving(_, tenancy) => Some(tenancy),
            Self::Given(..) | Self::Awaited(_) => None,
        }
    }

    /// The same, but that the shard keeps `tenancy` of it: of one on its way,
    /// nothing.
    pub(super) fn keeping(self, tenancy: Tenancy) -> Self {
        match self {
            Self::Here { since, .. } => Self::Here { since, tenancy },
            Self::Leaving(leaving, _) => Self::Leaving(leaving, tenancy),
            Self::Given(to, _) => Self::Given(to, tenancy),
            awaited @ Self::Awaited(_) => awaited,
        }
    }

    /// What the shard knows of whose it is: nothing before the first of it
    /// came, or of one that is brought back as it was.
    #[must_use]
    pub fn whose(&self) -> Option<&Tenancy> {
        match self {
            Self::Here { .. } | Self::Leaving(..) => self.there(),
            Self::Given(_, tenancy) => Some(tenancy),
            Self::Awaited(awaited) => match &awaited.from {
                Source::Giver(came) => came.as_ref().map(|came| &came.tenancy),
                Source::Record(_) => None,
            },
        }
    }

    /// What it held of the shard, if that had all of it: also once it gave it
    /// away.
    fn held(&self) -> Option<Stored> {
        let tenancy = match self {
            Self::Here { tenancy, .. } | Self::Leaving(_, tenancy) | Self::Given(_, tenancy) => {
                tenancy
            }
            Self::Awaited(_) => return None,
        };
        Some(tenancy.usage().stored())
    }

    /// Where `tenant` is, as `kv` says; `None` when it has no record of it.
    ///
    /// # Errors
    ///
    /// When `kv` cannot be read, or holds something else in its place.
    pub fn of(kv: &FieldedState, tenant: Tenant) -> Result<Option<Self>, Undone<Disallowed>> {
        let record = kv.get(&tenant.record()).faulty()?;
        record
            .map(|record| Self::from_bytes(&record))
            .transpose()
            .map_err(|_| Disallowed::new(format_args!("the record of {tenant} is garbled")).into())
    }

    /// The apps that `tenant` has installed, if `kv` says that it is there;
    /// `None` when it is not, or on its way from or to another shard.
    ///
    /// # Errors
    ///
    /// As [`Residence::of`].
    pub fn apps(
        kv: &FieldedState,
        tenant: Tenant,
    ) -> Result<Option<BTreeSet<AppName>>, Undone<Disallowed>> {
        if Self::tenancy(kv, tenant)?.is_none() {
            return Ok(None);
        }
        let installed = kv.installed(&tenant.prefix()).faulty()?;
        Ok(Some(installed.apps().map(|(app, _)| app.clone()).collect()))
    }

    /// What `kv` keeps of `tenant` if it is there; `None` when it is not, or
    /// on its way from or to another shard.
    ///
    /// # Errors
    ///
    /// As [`Residence::of`].
    pub fn tenancy(
        kv: &FieldedState,
        tenant: Tenant,
    ) -> Result<Option<Tenancy>, Undone<Disallowed>> {
        let residence = Self::of(kv, tenant)?;
        Ok(residence.and_then(|residence| residence.there().cloned()))
    }

    /// What a shard kept of a space, if `record`, its record of that,
    /// says that it leaves by `to`, or did.
    fn kept(record: &[u8], to: Move) -> Option<Tenancy> {
        match Self::from_bytes(record).ok()? {
            Self::Leaving(leaving, tenancy) if leaving.to() == to => Some(tenancy),
            Self::Given(by, tenancy) if by == to => Some(tenancy),
            Self::Leaving(..) | Self::Given(..) | Self::Here { .. } | Self::Awaited(_) => None,
        }
    }

    /// Reads the value a shard holds under [`Tenant::record`].
    ///
    /// # Errors
    ///
    /// When `bytes` hold anything else.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let residence = Self::decode(&mut reader)?;
        reader.finish()?;
        Ok(residence)
    }

    /// From when on `shard` held `tenant` by its clock, if `proofs` show that it
    /// does since the move `number`. It is proved for good, as long as the
    /// directory asks for no move after that one.
    #[must_use]
    pub fn shown_landed(
        proofs: &Proofs<'_>,
        (shard, number): (ShardId, u64),
        tenant: Tenant,
    ) -> Option<Deadline> {
        let record = proofs.value(shard, &tenant.record())?;
        match Self::from_bytes(&record).ok()? {
            Self::Here { since, tenancy } if since == number => tenancy.trace().since(),
            _ => None,
        }
    }

    /// Whether `proofs` show that all came to `shard` that `tenant` held at the
    /// moment as which the move `by` brings it back. It is proved as
    /// [`Residence::shown_landed`] is.
    #[must_use]
    pub fn shown_recalled(
        proofs: &Proofs<'_>,
        (shard, by): (ShardId, Move),
        tenant: Tenant,
    ) -> bool {
        let record = proofs.value(shard, &tenant.record());
        let residence = record.and_then(|record| Self::from_bytes(&record).ok());
        matches!(residence, Some(Self::Awaited(awaited))
            if awaited.by == by && awaited.is_copied(tenant))
    }

    /// Where `tenant` is, as the record of `shard` says that `proofs` show;
    /// `None` when they show that it has none.
    ///
    /// # Errors
    ///
    /// When they show neither.
    pub fn shown(
        proofs: &Proofs<'_>,
        shard: ShardId,
        tenant: Tenant,
    ) -> Result<Option<Self>, Disallowed> {
        let unshown =
            || Disallowed::new(format_args!("no proof shows what {shard} has of {tenant}"));
        let (_, record) = proofs.held(shard, &tenant.record()).ok_or_else(unshown)?;
        let residence = record.map(|record| Self::from_bytes(&record)).transpose();
        residence.map_err(|_| unshown())
    }

    /// Whether `proofs` show that `tenant` [ended](Standing::Ended) on
    /// `shard`. It is proved for good.
    #[must_use]
    pub fn shown_ended(proofs: &Proofs<'_>, shard: ShardId, tenant: Tenant) -> bool {
        let record = proofs.value(shard, &tenant.record());
        let residence = record.and_then(|record| Self::from_bytes(&record).ok());
        matches!(
            residence,
            Some(Self::Here { tenancy, .. }) if tenancy.standing() == Standing::Ended
        )
    }

    /// What a space holds on a shard, if `record`, the shard's record of
    /// it, says that it is there.
    #[must_use]
    pub fn holding(record: &[u8]) -> Option<Stored> {
        let residence = Self::from_bytes(record).ok()?;
        residence.there().map(|tenancy| tenancy.usage().stored())
    }

    /// The same, of `tenant` on `shard`, as `proofs` show it.
    #[must_use]
    pub fn shown_holding(proofs: &Proofs<'_>, shard: ShardId, tenant: Tenant) -> Option<Stored> {
        Self::holding(&proofs.value(shard, &tenant.record())?)
    }

    /// The same, once the space used `usage`, and was billed as `billed`
    /// is: of one on its way, nothing.
    pub(super) fn having_used(self, usage: Usage, billed: Account) -> Self {
        let kept = match &self {
            Self::Given(_, tenancy) => Some(tenancy),
            Self::Here { .. } | Self::Leaving(..) | Self::Awaited(_) => self.there(),
        };
        let used = kept.map(|tenancy| tenancy.clone().having_used(usage, billed));
        match used {
            Some(tenancy) => self.keeping(tenancy),
            None => self,
        }
    }

    /// `batch`, which also makes this the record of `tenant`.
    ///
    /// # Errors
    ///
    /// When it does not encode.
    pub(crate) fn put(
        &self,
        tenant: Tenant,
        batch: WriteBatch,
    ) -> Result<WriteBatch, Undone<Disallowed>> {
        let mut record = Vec::new();
        self.encode(&mut record)
            .map_err(|error| Disallowed::new(format_args!("no record of {tenant}: {error}")))?;
        Ok(batch.put(tenant.record(), record))
    }

    /// `batch`, which also makes this the record of `tenant` at the end of a
    /// height that wrote `keys` of it, as `kv` holds them by then. One that
    /// nobody copies as fast as it is written to does not leave a trail of
    /// more than `most` bytes: it is let go then.
    ///
    /// # Errors
    ///
    /// When `kv` cannot be read, or something does not encode.
    pub(super) fn close(
        self,
        (kv, tenant): (&FieldedState, Tenant),
        (keys, most): (BTreeSet<Vec<u8>>, u64),
        batch: WriteBatch,
    ) -> Result<WriteBatch, Undone<Disallowed>> {
        let Self::Leaving(leaving, tenancy) = self else {
            return self.put(tenant, batch);
        };
        let (left, noted) = leaving.wrote((kv, tenant), keys, batch)?;
        if left.is_past(most) {
            Self::gone(left, (tenant, tenancy), noted)
        } else {
            Self::Leaving(left, tenancy).put(tenant, noted)
        }
    }

    /// `batch`, which also lets `tenant` go, which is `leaving`.
    fn gone(
        leaving: Leaving,
        (tenant, tenancy): (Tenant, Tenancy),
        batch: WriteBatch,
    ) -> Result<WriteBatch, Undone<Disallowed>> {
        let to = leaving.to();
        let ended = leaving.end((tenant, &tenancy), batch)?;
        Self::Given(to, tenancy).put(tenant, ended)
    }

    /// Writes a tag, then: 1 here, the number of the move that brought it,
    /// `u64`, and its tenancy; 2 given, the move and its tenancy; 3 awaited,
    /// the move, then 0, or 1, the giver's version, `u64`, the last key
    /// that came, with its length, and its tenancy, or 2 and, as
    /// [`Recalled::encode`], one that is brought back as it was; 4 leaving, as
    /// [`Leaving::encode`].
    fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        match self {
            Self::Here { since, tenancy } => {
                out.write_all(&[HERE])?;
                out.write_all(&since.to_le_bytes())?;
                tenancy.encode(out)
            }
            Self::Leaving(leaving, tenancy) => {
                out.write_all(&[LEAVING])?;
                leaving.encode(out)?;
                tenancy.encode(out)
            }
            Self::Given(to, tenancy) => {
                out.write_all(&[GIVEN])?;
                to.encode(out)?;
                tenancy.encode(out)
            }
            Self::Awaited(Awaited { by, from }) => {
                out.write_all(&[AWAITED])?;
                by.encode(out)?;
                let came = match from {
                    Source::Giver(None) => return out.write_all(&[0]),
                    Source::Giver(Some(came)) => came,
                    Source::Record(recalled) => {
                        out.write_all(&[2])?;
                        return recalled.encode(out);
                    }
                };
                out.write_all(&[1])?;
                out.write_all(&came.since.get().to_le_bytes())?;
                put_bytes(out, &came.last)?;
                came.tenancy.encode(out)
            }
        }
    }

    /// Reads what [`Residence::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            HERE => Ok(Self::Here {
                since: reader.read()?,
                tenancy: Tenancy::decode(reader)?,
            }),
            GIVEN => Ok(Self::Given(Move::decode(reader)?, Tenancy::decode(reader)?)),
            LEAVING => Ok(Self::Leaving(
                Leaving::decode(reader)?,
                Tenancy::decode(reader)?,
            )),
            AWAITED => {
                let by = Move::decode(reader)?;
                let from = match reader.read::<u8>()? {
                    0 => Source::Giver(None),
                    1 => Source::Giver(Some(Came {
                        since: Version::new(reader.read()?),
                        last: reader.bytes()?.to_vec(),
                        tenancy: Tenancy::decode(reader)?,
                    })),
                    2 => Source::Record(Recalled::decode(reader)?),
                    tag => return Err(DecodeError::Tag(tag)),
                };
                Ok(Self::Awaited(Awaited { by, from }))
            }
            tag => Err(DecodeError::Tag(tag)),
        }
    }
}

/// What takes the move of `tenant` further on `kv`: brings the next chunk of
/// it, if it is on its way there, or lets it go, if it leaves. One that is
/// brought back as it was pays at `prices` for what it held until then.
///
/// # Errors
///
/// When it does neither, `proofs` do not show what it takes, or `kv` cannot
/// be read.
pub(super) fn go_on(
    kv: &FieldedState,
    proofs: &Proofs<'_>,
    (tenant, prices): (Tenant, Option<Prices>),
) -> Result<Command, Undone<Disallowed>> {
    let batch = match Residence::of(kv, tenant)? {
        Some(Residence::Awaited(Awaited { by, from })) => match from {
            Source::Giver(came) => land(kv, proofs, (tenant, by, came))?,
            Source::Record(recalled) => {
                let Some(stored) = recalled.stored(tenant) else {
                    let (recalled, batch) = recalled.further(proofs, tenant)?;
                    let from = Source::Record(recalled);
                    let awaited = Residence::Awaited(Awaited { by, from });
                    return awaited.put(tenant, batch).map(Command::Kv);
                };
                take_over(kv, proofs, (tenant, by), (stored, prices))?
            }
        },
        Some(Residence::Leaving(leaving, tenancy)) => let_go(proofs, leaving, (tenant, tenancy))?,
        Some(Residence::Here { .. } | Residence::Given(..)) | None => {
            let why = format_args!("{tenant} is not on its way to the shard");
            return Err(Disallowed::new(why).into());
        }
    };
    Ok(Command::Kv(batch))
}

/// What begins to bring back `testimony`'s space, as it was, to `kv`, where it
/// is expected: `proofs` show its record then.
///
/// # Errors
///
/// When it is not expected there as it was, or began already, or they do not
/// show that, or `kv` cannot be read.
pub(super) fn recall(
    kv: &FieldedState,
    proofs: &Proofs<'_>,
    testimony: &Testimony,
) -> Result<Command, Undone<Disallowed>> {
    let tenant = testimony.tenant();
    let Some(Residence::Awaited(Awaited {
        by,
        from: Source::Record(recalled),
    })) = Residence::of(kv, tenant)?
    else {
        let why = format_args!("{tenant} is not brought back to the shard");
        return Err(Disallowed::new(why).into());
    };
    let from = Source::Record(recalled.found(proofs, testimony)?);
    let awaited = Residence::Awaited(Awaited { by, from });
    awaited.put(tenant, WriteBatch::new()).map(Command::Kv)
}

/// What takes in `packed`, a part of the body of an app of the space of `area`,
/// which is on its way to `kv`: `proofs` show that its giver's apps are made of
/// it, or were, if it is brought back as it was.
///
/// # Errors
///
/// When the space is not on its way there, or they do not show that, or `kv`
/// cannot be read.
pub(super) fn part(
    kv: &FieldedState,
    proofs: &Proofs<'_>,
    (area, packed): (Prefix, Packed),
) -> Result<Command, Undone<Disallowed>> {
    let away = || Disallowed::new("it is of no space on its way to the shard");
    let tenant = Tenant::placed(&area).ok_or_else(away)?;
    let Some(Residence::Awaited(awaited)) = Residence::of(kv, tenant)? else {
        return Err(away().into());
    };
    let key = Installed::made_of(&area);
    let (other, made) = match &awaited.from {
        Source::Giver(_) => {
            let other = awaited.by.other();
            (other, proofs.value(other, &key))
        }
        Source::Record(recalled) => {
            let held = |state| proofs.within(state, &Span::only(&key).into());
            let held = recalled.state().and_then(held);
            let made = held.and_then(|mut held| held.pop());
            (recalled.from().shard(), made.map(|(_, made, _)| made))
        }
    };
    let made = made.and_then(|made| Makeup::from_bytes(&made).ok());
    // What it is packed over, the shard may not have.
    let whole = Backed::found(packed.clone(), |_| Ok::<_, Disallowed>(None))?;
    let whole = whole.ok_or_else(|| Disallowed::new("it is packed over another"))?;
    let digest = Digest::component(&whole.unpack().map_err(Disallowed::new)?);
    if !made.is_some_and(|made| made.names(digest)) {
        let why = format_args!("no proof shows it is of {tenant} on {other}");
        return Err(Disallowed::new(why).into());
    }
    Ok(Command::Install(Install::Within {
        area,
        install: Box::new(Install::Part(packed)),
    }))
}

/// What lets `tenant` go, which is `leaving`, once `proofs` show that the
/// shard it goes to has nearly all of it. It has no less later, so an old
/// proof is as good.
fn let_go(
    proofs: &Proofs<'_>,
    leaving: Leaving,
    (tenant, tenancy): (Tenant, Tenancy),
) -> Result<WriteBatch, Undone<Disallowed>> {
    let to = leaving.to();
    let by = Move::new(to.number(), proofs.here());
    let record = proofs.value(to.other(), &tenant.record());
    let is_near = record.is_some_and(|record| {
        matches!(
            Residence::from_bytes(&record),
            Ok(Residence::Awaited(awaited))
                if awaited.by == by && awaited.is_near(tenant, &leaving)
        )
    });
    if !is_near {
        let why = format_args!(
            "no proof shows that {} has nearly all of {tenant}",
            to.other()
        );
        return Err(Disallowed::new(why).into());
    }
    Residence::gone(leaving, (tenant, tenancy), WriteBatch::new())
}

/// What a chunk of a space on its way has its keys hold, each once, and
/// its tenancy if the chunk is the last.
#[derive(Default)]
struct Chunk {
    held: BTreeMap<Vec<u8>, Option<(Vec<u8>, Lifetime)>>,
    left: Option<Tenancy>,
}

impl Chunk {
    /// Takes `held`, which lives for `lives`, that the giver of `tenant`
    /// held under `key`: past the space's keys, a change of them.
    fn take(
        &mut self,
        tenant: Tenant,
        (key, held, lives): (Vec<u8>, Vec<u8>, Lifetime),
    ) -> Result<(), DecodeError> {
        if tenant.trailed(&key).is_none() {
            let _before = self.held.insert(key, Some((held, lives)));
            return Ok(());
        }
        let (own, now) = match Change::from_bytes(&held)? {
            Change::Removed(own) => (own, None),
            Change::Written(own, value, lifetime) => (own, Some((value, lifetime))),
            Change::Left(tenancy) => {
                self.left = Some(tenancy);
                return Ok(());
            }
        };
        let _before = self.held.insert(tenant.key(&own), now);
        Ok(())
    }
}

/// What brings to `kv` the next chunk of `tenant`, which is on its way there by
/// the move `by`, and of which that much `came`, as `proofs` show its giver
/// held it.
fn land(
    kv: &FieldedState,
    proofs: &Proofs<'_>,
    (tenant, by, came): (Tenant, Move, Option<Came>),
) -> Result<WriteBatch, Undone<Disallowed>> {
    let (number, other) = (by.number(), by.other());
    let unshown = || Disallowed::new(format_args!("no proof shows what {other} gave of {tenant}"));
    let from = Source::Giver(came.clone());
    let window = Awaited { by, from }.chunk(tenant);
    let (at, entries) = window
        .and_then(|window| proofs.stored(other, &window))
        .ok_or_else(unshown)?;
    // As far as the giver's changes go already: that is not to come twice.
    let last = entries.last().ok_or_else(unshown)?.0.clone();
    let mut entries = entries.into_iter();
    let (since, kept) = match came {
        // Its record comes first, and says whether it leaves.
        None => {
            let to = Move::new(number, proofs.here());
            let record = entries.next();
            let gave = record.and_then(|(_, record, _)| Residence::kept(&record, to));
            (at, gave.ok_or_else(unshown)?)
        }
        Some(came) if came.since <= at => (came.since, came.tenancy),
        // It did not leave yet: what changed since is in no trail.
        Some(_) => return Err(unshown().into()),
    };
    let mut chunk = Chunk::default();
    entries
        .try_for_each(|entry| chunk.take(tenant, entry))
        .map_err(|_| Disallowed::new(format_args!("the trail of {tenant} is garbled")))?;
    let Chunk { held, left } = chunk;
    let batch = held
        .into_iter()
        .fold(WriteBatch::new(), |batch, (key, held)| match held {
            Some((value, lifetime)) => batch.put_for(key, value, lifetime),
            None => batch.delete(key),
        });
    let Some(tenancy) = left else {
        let came = Some(Came {
            since,
            last,
            tenancy: kept,
        });
        let from = Source::Giver(came);
        return Residence::Awaited(Awaited { by, from }).put(tenant, batch);
    };
    arrive(kv, proofs, (tenant, by, tenancy), batch)
}

/// What has `kv` hold `tenant`, all of which came as it was, once `proofs` show
/// that the shard that had it since let it go by the other end of the move
/// `by`. Of what that held it takes nothing but the tenancy: the space holds
/// what it `stored` then from now on, and pays at `prices` for what it held
/// until now.
fn take_over(
    kv: &FieldedState,
    proofs: &Proofs<'_>,
    (tenant, by): (Tenant, Move),
    (stored, prices): (Stored, Option<Prices>),
) -> Result<WriteBatch, Undone<Disallowed>> {
    let other = by.other();
    let to = Move::new(by.number(), proofs.here());
    let record = proofs.value(other, &tenant.record());
    let given = record.and_then(|record| match Residence::from_bytes(&record).ok()? {
        Residence::Given(by, tenancy) if by == to => Some(tenancy),
        _ => None,
    });
    let tenancy = given.ok_or_else(|| {
        Disallowed::new(format_args!("no proof shows that {other} let {tenant} go"))
    })?;
    let tenancy = tenancy.holding(stored, prices, second_of(proofs.now()));
    arrive(kv, proofs, (tenant, by, tenancy), WriteBatch::new())
}

/// `batch`, which also has `kv` hold `tenant`, which the move `by` brought,
/// on this `tenancy`.
fn arrive(
    kv: &FieldedState,
    proofs: &Proofs<'_>,
    (tenant, by, tenancy): (Tenant, Move, Tenancy),
    batch: WriteBatch,
) -> Result<WriteBatch, Undone<Disallowed>> {
    let batch = Roll::AWAITED.without(kv, tenant, batch)?;
    let batch = if tenancy.standing() == Standing::Ended {
        Roll::ENDED.with(kv, tenant, batch)?
    } else {
        batch
    };
    let here = Residence::Here {
        since: by.number(),
        tenancy: tenancy.moved((by.other(), proofs.here()), second_of(proofs.now())),
    };
    here.put(tenant, batch)
}

#[cfg(test)]
mod tests {
    use oleaph_codec::Reader;
    use oleaph_crypto::Principal;
    use oleaph_shard::ShardId;
    use oleaph_storage::{Command, FieldedState, Install, Version, WriteBatch};
    use proptest::prelude::*;

    use super::bygone::tests::recalled;
    use super::{Awaited, Came, Leaving, Move, Residence, Source, Tenancy, Tenant, expect};

    const SHOP: Tenant = Tenant::new(7);
    const GAME: Tenant = Tenant::new(8);
    const BY: Move = Move::new(3, ShardId::new(5));

    fn encoded(residence: &Residence) -> Vec<u8> {
        let mut out = Vec::new();
        residence.encode(&mut out).unwrap();
        out
    }

    fn apply(kv: &mut FieldedState, batch: WriteBatch) {
        let version = Version::new(kv.version().get().strict_add(1));
        let _outcome = kv.apply(version, Command::Kv(batch)).unwrap();
    }

    fn residences() -> impl Strategy<Value = Residence> {
        let tenancy = prop::collection::vec("[a-z]{0,29}", 0..4).prop_map(|names| {
            let names = names.iter();
            Tenancy::new(names.map(|name| Principal::from_bytes(name.as_bytes()).unwrap()))
        });
        let by = any::<(u64, u64)>().prop_map(|(number, to)| Move::new(number, ShardId::new(to)));
        let last = prop::collection::vec(any::<u8>(), 0..20);
        let parts = (0..6, by, any::<u64>(), last, tenancy, recalled());
        parts.prop_map(|(kind, by, since, last, tenancy, recalled)| {
            let awaited = |from| Residence::Awaited(Awaited { by, from });
            match kind {
                0 => Residence::Here { since, tenancy },
                1 => Residence::Given(by, tenancy),
                2 => awaited(Source::Giver(None)),
                3 => Residence::Leaving(Leaving::new(by), tenancy),
                4 => awaited(Source::Record(recalled)),
                _ => {
                    let since = Version::new(since);
                    awaited(Source::Giver(Some(Came {
                        since,
                        last,
                        tenancy,
                    })))
                }
            }
        })
    }

    proptest! {
        #[test]
        fn a_residence_round_trips(residence in residences(), cut in any::<prop::sample::Index>()) {
            let mut bytes = encoded(&residence);
            prop_assert_eq!(Residence::from_bytes(&bytes), Ok(residence));
            prop_assert!(Residence::from_bytes(&bytes[..cut.index(bytes.len())]).is_err());
            bytes.push(0);
            prop_assert!(Residence::from_bytes(&bytes).is_err());
        }
    }

    #[test]
    fn what_is_no_residence_does_not_decode() {
        let from = Source::Giver(None);
        let awaited = encoded(&Residence::Awaited(Awaited { by: BY, from }));
        for (place, tag) in [(0, 0), (0, 5), (awaited.len() - 1, 3)] {
            let mut bytes = awaited.clone();
            bytes[place] = tag;
            let read = Residence::decode(&mut Reader::new(&bytes));
            assert!(read.is_err(), "{place} {tag}");
        }
    }

    #[test]
    fn a_shard_shows_what_it_keeps_only_for_the_move_that_takes_it() {
        let tenancy = Tenancy::new([]);
        let leaving = Residence::Leaving(Leaving::new(BY), tenancy.clone());
        let given = Residence::Given(BY, tenancy.clone());
        let again = Move::new(4, BY.other());
        for residence in [leaving, given] {
            let record = encoded(&residence);
            assert_eq!(Residence::kept(&record, BY), Some(tenancy.clone()));
            assert_eq!(Residence::kept(&record, again), None);
        }
    }

    #[test]
    fn a_shard_knows_the_apps_of_the_spaces_that_are_there() {
        let mut kv = FieldedState::default();
        for (tenant, app) in [(SHOP, "till"), (GAME, "chess")] {
            let app = app.parse().unwrap();
            let body = b"body".to_vec();
            let install = Command::Install(Install::App { app, body });
            let version = Version::new(kv.version().get().strict_add(1));
            let _installed = kv.apply(version, install.under(&tenant.prefix()).unwrap());
        }
        let tenancy = Tenancy::new([]);
        let apps = |held: &FieldedState| Residence::apps(held, SHOP).unwrap();
        assert_eq!(apps(&kv), None, "none is there");
        let here = Residence::opened(tenancy.clone());
        apply(&mut kv, here.put(SHOP, WriteBatch::new()).unwrap());
        assert_eq!(apps(&kv), Some(["till".parse().unwrap()].into()));
        let given = Residence::Given(BY, tenancy);
        apply(&mut kv, given.put(SHOP, WriteBatch::new()).unwrap());
        assert_eq!(apps(&kv), None, "another shard has it");
    }

    #[test]
    fn a_shard_lists_what_is_on_its_way_to_it() {
        let mut kv = FieldedState::default();
        for tenant in [GAME, SHOP] {
            let batch = expect(&kv, (tenant, BY, None), WriteBatch::new()).unwrap();
            apply(&mut kv, batch);
        }
        assert_eq!(Awaited::all(&kv).unwrap(), [SHOP, GAME].into());
    }
}
