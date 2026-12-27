//! Where a namespace is, as a shard's record of it says: on the shard, given
//! to another, or on its way from one.
//!
//! The directory moves a namespace by an errand to each of the two shards,
//! which know the move by its number. The giver takes no write to it from
//! then on, so that what it holds of it stays as it is until it erases it.
//! Anyone brings that to the taker, a [chunk](Awaited::chunk) at a time, in
//! the order of the keys, each with a proof that the giver held it. The
//! taker keeps how far it came. It holds the namespace once the giver's fence
//! came, which is the last of its keys, and lets no one write to it before.

use std::collections::BTreeSet;
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_shard::ShardId;
use oleaph_storage::{
    Command, End, FieldedState, KvOp, Limit, Order, Span, Version, Window, WriteBatch,
};

use super::{Account, Disallowed, Proofs, Roll, Standing, Stored, Tenancy, Tenant, Usage};
use crate::rejection::{Faulty as _, Undone};

const HERE: u8 = 1;
const GIVEN: u8 = 2;
const AWAITED: u8 = 3;

/// The most keys of a namespace on its way that one command brings, and how
/// many bytes of them are enough: more would keep the shard from the writes
/// of its other namespaces for too long, or not fit in a command.
const CHUNK: Limit = Limit::entries(1024).within(1 << 20);

/// A move of a namespace, as one of its two shards knows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Move {
    number: u64,
    other: ShardId,
}

impl Move {
    /// The directory's move `number`, of which `other` is the other shard.
    /// No two moves have the same number, and none has zero.
    #[must_use]
    pub const fn new(number: u64, other: ShardId) -> Self {
        Self { number, other }
    }

    /// Its number.
    #[must_use]
    pub const fn number(self) -> u64 {
        self.number
    }

    /// The other shard.
    #[must_use]
    pub const fn other(self) -> ShardId {
        self.other
    }

    /// Writes its number, then the other shard's id, `u64` each.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub fn encode(self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.number.to_le_bytes())?;
        out.write_all(&self.other.get().to_le_bytes())
    }

    /// Reads what [`Move::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When the bytes end early.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            number: reader.read()?,
            other: ShardId::new(reader.read()?),
        })
    }
}

/// How far a namespace on its way came.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Came {
    /// The giver's version the first of it was read at: it gave the
    /// namespace away by then.
    since: Version,
    /// The last key that came.
    last: Vec<u8>,
    /// What the giver kept of it.
    tenancy: Tenancy,
}

/// A namespace on its way to a shard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Awaited {
    by: Move,
    /// None before the first chunk.
    came: Option<Came>,
}

impl Awaited {
    /// The move that brings it.
    #[must_use]
    pub const fn by(&self) -> Move {
        self.by
    }

    /// What the next chunk of `tenant` holds of its giver's keys: a proof of
    /// this window is what the shard takes.
    #[must_use]
    pub fn chunk(&self, tenant: Tenant) -> Option<Window> {
        let came = self.came.as_ref();
        let first = came.map_or_else(
            || tenant.record(),
            |came| [came.last.as_slice(), &[0]].concat(),
        );
        let past = End::Before([tenant.fence().as_slice(), &[0]].concat());
        Some(Window::new(
            Span::new(first, past)?,
            Order::Ascending,
            CHUNK,
        ))
    }

    /// The namespaces on their way to the shard whose state is `kv`, by their
    /// numbers.
    ///
    /// # Errors
    ///
    /// When `kv` cannot be read, or holds something else in their place.
    pub fn all(kv: &FieldedState) -> Result<BTreeSet<Tenant>, Undone<Disallowed>> {
        Roll::AWAITED.of(kv)
    }
}

/// What has the shard whose state is `kv` expect `tenant` by the move `by`.
///
/// # Errors
///
/// As [`Awaited::all`], or when a record does not encode.
pub(super) fn expect(
    kv: &FieldedState,
    tenant: Tenant,
    by: Move,
) -> Result<WriteBatch, Undone<Disallowed>> {
    let awaited = Residence::Awaited(Awaited { by, came: None });
    awaited.put(tenant, Roll::AWAITED.with(kv, tenant, WriteBatch::new())?)
}

/// What a shard's record of a namespace says.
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

    /// What the shard knows of whose it is: nothing before the first of it
    /// came.
    pub(crate) fn whose(&self) -> Option<&Tenancy> {
        match self {
            Self::Here { tenancy, .. } | Self::Given(_, tenancy) => Some(tenancy),
            Self::Awaited(awaited) => awaited.came.as_ref().map(|came| &came.tenancy),
        }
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
        Ok(match Self::of(kv, tenant)? {
            Some(Self::Here { tenancy, .. }) => Some(tenancy),
            Some(Self::Given(..) | Self::Awaited(_)) | None => None,
        })
    }

    /// What a shard kept of a namespace, if `record`, its record of that,
    /// says that it gave it away by `to`.
    fn kept(record: &[u8], to: Move) -> Option<Tenancy> {
        match Self::from_bytes(record).ok()? {
            Self::Given(by, tenancy) if by == to => Some(tenancy),
            Self::Given(..) | Self::Here { .. } | Self::Awaited(_) => None,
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

    /// Whether `proofs` show that `shard` holds `tenant` since the move
    /// `number`. It is proved for good, as long as the directory asks for no
    /// move after that one.
    #[must_use]
    pub fn shown_landed(
        proofs: &Proofs<'_>,
        (shard, number): (ShardId, u64),
        tenant: Tenant,
    ) -> bool {
        let record = proofs.value(shard, &tenant.record());
        let residence = record.and_then(|record| Self::from_bytes(&record).ok());
        matches!(residence, Some(Self::Here { since, .. }) if since == number)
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

    /// What a namespace holds on a shard, if `record`, the shard's record of
    /// it, says that it is there.
    #[must_use]
    pub fn holding(record: &[u8]) -> Option<Stored> {
        match Self::from_bytes(record).ok()? {
            Self::Here { tenancy, .. } => Some(tenancy.usage().stored()),
            Self::Given(..) | Self::Awaited(_) => None,
        }
    }

    /// The same, of `tenant` on `shard`, as `proofs` show it.
    #[must_use]
    pub fn shown_holding(proofs: &Proofs<'_>, shard: ShardId, tenant: Tenant) -> Option<Stored> {
        Self::holding(&proofs.value(shard, &tenant.record())?)
    }

    /// The same, once the namespace used `usage`, and was billed as `billed`
    /// is: of one on its way, nothing.
    pub(super) fn having_used(self, usage: Usage, billed: Account) -> Self {
        match self {
            Self::Here { since, tenancy } => Self::Here {
                since,
                tenancy: tenancy.having_used(usage, billed),
            },
            Self::Given(to, tenancy) => Self::Given(to, tenancy.having_used(usage, billed)),
            awaited @ Self::Awaited(_) => awaited,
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

    /// Writes a tag, then: 1 here, the number of the move that brought it,
    /// `u64`, and its tenancy; 2 given, the move and its tenancy; 3 awaited,
    /// the move, then 0, or 1, the giver's version, `u64`, the last key
    /// that came, with its length, and its tenancy.
    fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        match self {
            Self::Here { since, tenancy } => {
                out.write_all(&[HERE])?;
                out.write_all(&since.to_le_bytes())?;
                tenancy.encode(out)
            }
            Self::Given(to, tenancy) => {
                out.write_all(&[GIVEN])?;
                to.encode(out)?;
                tenancy.encode(out)
            }
            Self::Awaited(Awaited { by, came }) => {
                out.write_all(&[AWAITED])?;
                by.encode(out)?;
                let Some(came) = came else {
                    return out.write_all(&[0]);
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
            AWAITED => {
                let by = Move::decode(reader)?;
                let came = match reader.read::<u8>()? {
                    0 => None,
                    1 => Some(Came {
                        since: Version::new(reader.read()?),
                        last: reader.bytes()?.to_vec(),
                        tenancy: Tenancy::decode(reader)?,
                    }),
                    tag => return Err(DecodeError::Tag(tag)),
                };
                Ok(Self::Awaited(Awaited { by, came }))
            }
            tag => Err(DecodeError::Tag(tag)),
        }
    }
}

/// What brings to `kv` the next chunk of `tenant`, which is on its way
/// there, as `proofs` show its giver held it.
///
/// # Errors
///
/// When it is on its way no more, no proof shows the chunk, or `kv` cannot
/// be read.
pub(super) fn land(
    kv: &FieldedState,
    proofs: &Proofs<'_>,
    tenant: Tenant,
) -> Result<Command, Undone<Disallowed>> {
    let Some(Residence::Awaited(awaited)) = Residence::of(kv, tenant)? else {
        let why = format_args!("{tenant} is not on its way to the shard");
        return Err(Disallowed::new(why).into());
    };
    let Move { number, other } = awaited.by;
    let unshown = || Disallowed::new(format_args!("no proof shows what {other} gave of {tenant}"));
    let chunk = awaited.chunk(tenant);
    let (at, entries) = chunk
        .and_then(|chunk| proofs.stored(other, &chunk))
        .ok_or_else(unshown)?;
    let mut entries = entries.into_iter();
    let (since, tenancy) = match awaited.came {
        // Its record comes first, and says whether it was given.
        None => {
            let to = Move::new(number, proofs.here());
            let record = entries.next();
            let gave = record.and_then(|(_, record, _)| Residence::kept(&record, to));
            (at, gave.ok_or_else(unshown)?)
        }
        Some(came) if came.since <= at => (came.since, came.tenancy),
        // The giver had not given it away yet.
        Some(_) => return Err(unshown().into()),
    };
    let batch = entries.fold(WriteBatch::new(), |batch, (key, value, lifetime)| {
        batch.put_for(key, value, lifetime)
    });
    let last = batch.ops().last().map(KvOp::key);
    let last = last.map_or_else(|| tenant.record(), <[u8]>::to_vec);
    let batch = if last == tenant.fence() {
        let batch = Roll::AWAITED.without(kv, tenant, batch)?;
        let batch = if tenancy.standing() == Standing::Ended {
            Roll::ENDED.with(kv, tenant, batch)?
        } else {
            batch
        };
        let here = Residence::Here {
            since: number,
            tenancy,
        };
        here.put(tenant, batch)?
    } else {
        let came = Some(Came {
            since,
            last,
            tenancy,
        });
        let by = awaited.by;
        Residence::Awaited(Awaited { by, came }).put(tenant, batch)?
    };
    Ok(Command::Kv(batch))
}

#[cfg(test)]
mod tests {
    use oleaph_codec::Reader;
    use oleaph_crypto::Principal;
    use oleaph_shard::ShardId;
    use oleaph_storage::{Command, FieldedState, Version, WriteBatch};
    use proptest::prelude::*;

    use super::{Awaited, Came, Move, Residence, Tenancy, Tenant, expect};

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
        (0..4, by, any::<u64>(), last, tenancy).prop_map(|(kind, by, since, last, tenancy)| {
            match kind {
                0 => Residence::Here { since, tenancy },
                1 => Residence::Given(by, tenancy),
                2 => Residence::Awaited(Awaited { by, came: None }),
                _ => {
                    let since = Version::new(since);
                    let came = Some(Came {
                        since,
                        last,
                        tenancy,
                    });
                    Residence::Awaited(Awaited { by, came })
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
        let awaited = encoded(&Residence::Awaited(Awaited { by: BY, came: None }));
        for (place, tag) in [(0, 0), (0, 4), (awaited.len() - 1, 2)] {
            let mut bytes = awaited.clone();
            bytes[place] = tag;
            let read = Residence::decode(&mut Reader::new(&bytes));
            assert!(read.is_err(), "{place} {tag}");
        }
    }

    #[test]
    fn a_shard_lists_what_is_on_its_way_to_it() {
        let mut kv = FieldedState::default();
        for tenant in [GAME, SHOP] {
            let batch = expect(&kv, tenant, BY).unwrap();
            apply(&mut kv, batch);
        }
        assert_eq!(Awaited::all(&kv).unwrap(), [SHOP, GAME].into());
    }
}
