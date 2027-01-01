//! A space on its way to a shard as it was at a moment gone by.
//!
//! Its owner has the directory bring it back, which asks a shard other than
//! the one that has it to take what a shard held of it then. That one may
//! hold none of it any more, or other keys by now: what it held comes from
//! the record of its heights that a member keeps, played again. So no proof of
//! it is as new as the committee that decides the shard now, and the shard
//! that takes it goes by who decided it then, as the directory wrote down.
//!
//! Anyone brings their [`Testimony`] first: with it, a proof of the space's
//! record in a state that they certified, of the moment or shortly before.
//! The shard keeps the root of that state, and takes the rest of the space
//! chunk by chunk in proofs of that same state, which so are all of one
//! moment, whoever brings them.
//!
//! The space is where it was meanwhile, and its writers write to it. Once all
//! that it held then is there, it moves as any does, but that the shard takes
//! nothing of its giver but its tenancy: who writes to it, and what was paid
//! for it, are as they are now.

use std::collections::BTreeSet;
use std::io::{self, Write};
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::merkle::Digest;
use oleaph_shard::ShardId;
use oleaph_storage::{Deadline, End, Order, Span, Window, WriteBatch};

use super::super::tenant::Tenant;
use super::super::usage::Stored;
use super::super::{Disallowed, Proofs};
use super::{CHUNK, Residence};
use crate::committee::Vouchers;
use crate::vertex::Applied;
use crate::wire::{put_count, read_count};

/// What a [`Testimony`] starts with. No command of the key-value model does.
const TESTIMONY: &[u8] = b"testimony";

/// How long before the moment the state may be that a shard takes for that of
/// the moment: long enough that a committee certified one, also where nobody
/// wrote.
const BEFORE: Duration = Duration::from_secs(60);

/// What a shard held of a space at a moment gone by, and who may say so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bygone {
    shard: ShardId,
    at: Deadline,
    vouchers: BTreeSet<Digest>,
}

impl Bygone {
    /// What `shard` held at the moment `at` of its clock, on the word of
    /// vouchers of one of these [names](Vouchers::name).
    #[must_use]
    pub const fn new(shard: ShardId, at: Deadline, vouchers: BTreeSet<Digest>) -> Self {
        Self {
            shard,
            at,
            vouchers,
        }
    }

    /// The shard.
    #[must_use]
    pub const fn shard(&self) -> ShardId {
        self.shard
    }

    /// The moment.
    #[must_use]
    pub const fn at(&self) -> Deadline {
        self.at
    }

    /// Whether the word of `vouchers` is good for it.
    #[must_use]
    pub fn believes(&self, vouchers: &Vouchers) -> bool {
        self.vouchers.contains(&vouchers.name())
    }

    /// Whether the state the shard had at `moment` of its clock passes for that
    /// of the moment.
    #[must_use]
    pub fn is_of(&self, moment: Deadline) -> bool {
        let before = self.at.nanos().checked_sub(moment.nanos());
        before.is_some_and(|before| Duration::from_nanos(before) < BEFORE)
    }

    /// Writes the shard's id and the moment, `u64` each, then the count of
    /// the names, `u32`, and each, in order.
    pub(in super::super) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.shard.get().to_le_bytes())?;
        out.write_all(&self.at.nanos().to_le_bytes())?;
        put_count(out, self.vouchers.len())?;
        self.vouchers
            .iter()
            .try_for_each(|name| out.write_all(name.as_bytes()))
    }

    /// Reads what [`Bygone::encode`] wrote off the front of `reader`.
    pub(in super::super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let shard = ShardId::new(reader.read()?);
        let at = Deadline::from_nanos(reader.read()?);
        let mut vouchers = BTreeSet::new();
        for _ in 0..read_count(reader)? {
            let name = Digest::new(reader.read()?);
            if vouchers.last().is_some_and(|last| *last >= name) {
                return Err(DecodeError::Invalid);
            }
            let _new = vouchers.insert(name);
        }
        Ok(Self::new(shard, at, vouchers))
    }
}

/// Who decided a shard at the moment as which a space is brought back: the
/// command that begins to bring it, with a proof of its record by their word.
/// Anyone's to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Testimony {
    tenant: Tenant,
    vouchers: Vouchers,
}

impl Testimony {
    /// That of `vouchers`, for `tenant`.
    #[must_use]
    pub const fn new(tenant: Tenant, vouchers: Vouchers) -> Self {
        Self { tenant, vouchers }
    }

    /// The space.
    pub(in super::super) const fn tenant(&self) -> Tenant {
        self.tenant
    }

    /// The command: `testimony`, then the space's number, `u64`, and the
    /// vouchers.
    ///
    /// # Errors
    ///
    /// As [`Vouchers::encode`].
    pub fn to_bytes(&self) -> io::Result<Vec<u8>> {
        let mut out = [TESTIMONY, &self.tenant.get().to_le_bytes()].concat();
        self.vouchers.encode(&mut out)?;
        Ok(out)
    }

    /// The one `command` is, if it is one.
    pub(in super::super) fn from_bytes(command: &[u8]) -> Option<Self> {
        let mut reader = Reader::new(command.strip_prefix(TESTIMONY)?);
        let tenant = Tenant::new(reader.read().ok()?);
        let vouchers = Vouchers::decode(&mut reader).ok()?;
        reader.finish().ok()?;
        Some(Self { tenant, vouchers })
    }
}

/// The state a space is brought back from, and how far it came.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Found {
    state: Applied,
    /// What the space held in it.
    stored: Stored,
    /// The last key that came.
    last: Vec<u8>,
}

/// A space on its way to a shard as it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Recalled {
    from: Bygone,
    /// None before the first of it.
    found: Option<Found>,
}

impl Recalled {
    /// One of which nothing came yet.
    pub(super) const fn new(from: Bygone) -> Self {
        Self { from, found: None }
    }

    /// Where it comes from.
    pub(super) const fn from(&self) -> &Bygone {
        &self.from
    }

    /// The state it comes from, once that is known.
    pub(super) fn state(&self) -> Option<Applied> {
        self.found.as_ref().map(|found| found.state)
    }

    /// Whether all the keys of `tenant` came.
    pub(super) fn is_copied(&self, tenant: Tenant) -> bool {
        let found = self.found.as_ref();
        found.is_some_and(|found| found.last == tenant.fence())
    }

    /// What comes next of `tenant`: its record alone, then a chunk of its keys
    /// at a time; `None` once all came.
    pub(super) fn chunk(&self, tenant: Tenant) -> Option<Window> {
        let Some(found) = &self.found else {
            return Some(Span::only(&tenant.record()).into());
        };
        let after = |key: &[u8]| [key, &[0]].concat();
        // Empty once the fence, the last, came.
        let span = Span::new(after(&found.last), End::Before(after(&tenant.fence())))?;
        Some(Window::new(span, Order::Ascending, CHUNK))
    }

    /// The same, of `tenant`, once `proofs` show its record by the word of
    /// `testimony`.
    pub(super) fn found(
        self,
        proofs: &Proofs<'_>,
        testimony: &Testimony,
    ) -> Result<Self, Disallowed> {
        let tenant = testimony.tenant;
        let unshown = || {
            let shard = self.from.shard;
            Disallowed::new(format_args!("no proof shows {tenant} as it was on {shard}"))
        };
        if self.found.is_some() {
            return Err(Disallowed::new(format_args!("{tenant} is found already")));
        }
        if !self.from.believes(&testimony.vouchers) {
            return Err(unshown());
        }
        let shown = proofs.bygone(&self.from, &testimony.vouchers, &tenant.record());
        let (state, record) = shown.ok_or_else(unshown)?;
        let stored = Residence::from_bytes(&record)
            .ok()
            .and_then(|residence| residence.held())
            .ok_or_else(unshown)?;
        let found = Some(Found {
            state,
            stored,
            last: tenant.record(),
        });
        Ok(Self { found, ..self })
    }

    /// The same, once the next chunk of `tenant` came, as `proofs` show it; and
    /// what holds that.
    pub(super) fn further(
        self,
        proofs: &Proofs<'_>,
        tenant: Tenant,
    ) -> Result<(Self, WriteBatch), Disallowed> {
        let unshown = || Disallowed::new(format_args!("no proof shows more of {tenant}"));
        let window = self.chunk(tenant).ok_or_else(unshown)?;
        let found = self.found.ok_or_else(unshown)?;
        let entries = proofs.within(found.state.root(), &window);
        let entries = entries.ok_or_else(unshown)?;
        let last = entries.last().ok_or_else(unshown)?.0.clone();
        let batch = entries
            .into_iter()
            .fold(WriteBatch::new(), |batch, (key, value, lifetime)| {
                batch.put_for(key, value, lifetime)
            });
        let further = Self {
            found: Some(Found { last, ..found }),
            ..self
        };
        Ok((further, batch))
    }

    /// What `tenant` held then, once all of it came.
    pub(super) fn stored(&self, tenant: Tenant) -> Option<Stored> {
        let found = self.found.as_ref()?;
        self.is_copied(tenant).then_some(found.stored)
    }

    /// Writes where it comes from, then 0, or 1, the state's height, `u64`, and
    /// root, what the space held, and the last key that came, with its length.
    pub(super) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.from.encode(out)?;
        let Some(found) = &self.found else {
            return out.write_all(&[0]);
        };
        out.write_all(&[1])?;
        let mut state = Vec::new();
        found.state.encode(&mut state);
        out.write_all(&state)?;
        found.stored.encode(out)?;
        put_bytes(out, &found.last)
    }

    /// Reads what [`Recalled::encode`] wrote off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let from = Bygone::decode(reader)?;
        let found = match reader.read::<u8>()? {
            0 => None,
            1 => Some(Found {
                state: Applied::decode(reader)?,
                stored: Stored::decode(reader)?,
                last: reader.bytes()?.to_vec(),
            }),
            tag => return Err(DecodeError::Tag(tag)),
        };
        Ok(Self { from, found })
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::collections::BTreeSet;

    use oleaph_codec::Reader;
    use oleaph_crypto::merkle::Digest;
    use oleaph_shard::ShardId;
    use oleaph_storage::Deadline;
    use proptest::prelude::*;

    use super::{BEFORE, Bygone, Found, Recalled, Stored, Tenant, Testimony};
    use crate::checkpoint::Height;
    use crate::fixture::vouchers;
    use crate::vertex::Applied;

    const SHOP: Tenant = Tenant::new(7);

    fn bygones() -> impl Strategy<Value = Bygone> {
        let names = prop::collection::btree_set(any::<[u8; 32]>(), 0..4);
        (any::<(u64, u64)>(), names).prop_map(|((shard, at), names)| {
            let names = names.into_iter().map(Digest::new).collect();
            Bygone::new(ShardId::new(shard), Deadline::from_nanos(at), names)
        })
    }

    pub(in super::super) fn recalled() -> impl Strategy<Value = Recalled> {
        let last = prop::collection::vec(any::<u8>(), 0..20);
        let found =
            (any::<u64>(), any::<[u8; 32]>(), last).prop_map(|(height, root, last)| Found {
                state: Applied::new(Height::new(height), Digest::new(root)),
                stored: Stored::default(),
                last,
            });
        (bygones(), prop::option::of(found)).prop_map(|(from, found)| Recalled { from, found })
    }

    #[test]
    fn a_name_is_named_once_and_in_order() {
        let names: BTreeSet<_> = [1, 2].map(|name| Digest::new([name; 32])).into();
        let mut bytes = Vec::new();
        let bygone = Bygone::new(ShardId::new(3), Deadline::ZERO, names);
        bygone.encode(&mut bytes).unwrap();
        let read = |bytes: &[u8]| Bygone::decode(&mut Reader::new(bytes));
        assert_eq!(read(&bytes), Ok(bygone));
        for second in [0, 1] {
            let (_, last) = bytes.split_last_chunk_mut::<32>().unwrap();
            last.fill(second);
            assert!(read(&bytes).is_err(), "{second} after 1");
        }
    }

    #[test]
    fn a_state_passes_for_that_of_the_moment_for_a_minute_and_not_before() {
        let at = Deadline::from_nanos(200_000_000_000);
        let bygone = Bygone::new(ShardId::new(3), at, BTreeSet::new());
        let before = u64::try_from(BEFORE.as_nanos()).unwrap();
        let passes = |nanos| bygone.is_of(Deadline::from_nanos(nanos));
        assert!(passes(at.nanos()));
        assert!(!passes(at.nanos() + 1), "what it held after");
        assert!(passes(at.nanos() - before + 1));
        assert!(!passes(at.nanos() - before), "long before");
    }

    #[test]
    fn a_testimony_round_trips() {
        let testimony = Testimony::new(SHOP, vouchers());
        let mut bytes = testimony.to_bytes().unwrap();
        assert_eq!(Testimony::from_bytes(&bytes), Some(testimony));
        assert_eq!(Testimony::from_bytes(&bytes[1..]), None);
        bytes.push(0);
        assert_eq!(Testimony::from_bytes(&bytes), None);
    }
}
