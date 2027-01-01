//! A space on its way to a shard as it was at a moment gone by.
//!
//! Its owner has the directory bring it back, which asks a shard other than
//! the one that has it to take what a shard held of it then. That one may
//! hold none of it any more, or other keys by now: what it held comes from
//! the record of its heights that a member keeps, played again. So no proof of
//! it is as new as the committee that decides the shard now, and the shard
//! that takes it goes by who decided it then, as the directory wrote down.
//!
//! Anyone brings their [`Testimony`] first: with it, a proof of a state that
//! they certified shortly after, what leads from there back to the last state
//! before the second of the moment began, and a proof of the space's record in
//! that. The shard keeps the root of that state, and takes the rest of the space
//! chunk by chunk in proofs of that same state, which so are all of one
//! moment, whoever brings them.
//!
//! The space is where it was meanwhile, and its writers write to it. Once all
//! that it held then is there, it moves as any does, but that the shard takes
//! nothing of its giver but its tenancy: who writes to it, and what was paid
//! for it, are as they are now.

use std::collections::BTreeSet;
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::merkle::Digest;
use oleaph_shard::ShardId;
use oleaph_storage::{Deadline, End, Order, Span, Window, WriteBatch};

use super::super::tenant::Tenant;
use super::super::usage::Stored;
use super::super::{Disallowed, Proofs};
use super::CHUNK;
use crate::committee::Vouchers;
use crate::replica::certified::{Lookback, Summary};
use crate::view::Time;
use crate::wire::{put_count, read_count};

/// What a [`Testimony`] starts with. No command of the key-value model does.
const TESTIMONY: &[u8] = b"testimony";

/// What a shard held of a space as the second of a moment gone by began, and who
/// may say so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bygone {
    shard: ShardId,
    at: Deadline,
    vouchers: BTreeSet<Digest>,
}

impl Bygone {
    /// When the second of `at` began: a space that comes back as it was at `at` is
    /// as it was right before, as a shard proves of old only what it held as a
    /// second of its clock began.
    #[must_use]
    pub const fn begun(at: Deadline) -> Deadline {
        Deadline::from_nanos(Time::at(at).second().saturating_mul(1_000_000_000))
    }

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

/// Who decided a shard at the moment as which a space is brought back.
///
/// It is the command that begins to bring the space, with a proof of a state by
/// their word, and of the space's record in the state the shard was in then.
/// Anyone's to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Testimony {
    tenant: Tenant,
    vouchers: Vouchers,
    lookback: Lookback,
}

impl Testimony {
    /// That of `vouchers`, for `tenant`, where `lookback` leads back from the
    /// state they certified.
    pub(crate) const fn new(tenant: Tenant, vouchers: Vouchers, lookback: Lookback) -> Self {
        Self {
            tenant,
            vouchers,
            lookback,
        }
    }

    /// The attested root of the state the shard was in as `bygone` asks, if the
    /// state of `summary` leads back there.
    pub(crate) fn leads(&self, summary: &Summary, bygone: &Bygone) -> Option<Digest> {
        self.lookback.shown(summary, (bygone.shard, bygone.at))
    }

    /// The attested root of the state the shard was in as `bygone` asks, if
    /// `proofs` show one that leads back there, by a word that is good for it.
    fn shown(&self, proofs: &Proofs<'_>, bygone: &Bygone) -> Option<Digest> {
        let is_good = bygone.believes(&self.vouchers);
        let shown = |state: &Summary| self.leads(state, bygone);
        is_good.then(|| proofs.vouched(&self.vouchers, shown))?
    }

    /// The space.
    pub(in super::super) const fn tenant(&self) -> Tenant {
        self.tenant
    }

    /// The command: `testimony`, then the space's number, `u64`, the
    /// vouchers, and what leads back to the state.
    ///
    /// # Errors
    ///
    /// As [`Vouchers::encode`].
    pub fn to_bytes(&self) -> io::Result<Vec<u8>> {
        let mut out = [TESTIMONY, &self.tenant.get().to_le_bytes()].concat();
        self.vouchers.encode(&mut out)?;
        self.lookback.encode(&mut out)?;
        Ok(out)
    }

    /// The one `command` is, if it is one.
    pub(in super::super) fn from_bytes(command: &[u8]) -> Option<Self> {
        let mut reader = Reader::new(command.strip_prefix(TESTIMONY)?);
        let tenant = Tenant::new(reader.read().ok()?);
        let vouchers = Vouchers::decode(&mut reader).ok()?;
        let lookback = Lookback::decode(&mut reader).ok()?;
        reader.finish().ok()?;
        Some(Self::new(tenant, vouchers, lookback))
    }
}

/// The state a space is brought back from, and how far it came.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Found {
    /// Its attested root.
    state: Digest,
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

    /// Whether it comes from where `bygone` tells.
    pub(super) fn is_from(&self, bygone: &Bygone) -> bool {
        self.from == *bygone
    }

    /// Where what comes next of `tenant` does come from, unless all came; the
    /// attested root of the state to read it in, once that is known; and what it
    /// holds.
    pub(super) fn next(&self, tenant: Tenant) -> Option<(&Bygone, Option<Digest>, Window)> {
        let window = self.chunk(tenant)?;
        let state = self.found.as_ref().map(|found| found.state);
        Some((&self.from, state, window))
    }

    /// Whether all the keys of `tenant` came.
    pub(super) fn is_copied(&self, tenant: Tenant) -> bool {
        let found = self.found.as_ref();
        found.is_some_and(|found| found.last == tenant.fence())
    }

    /// What comes next of `tenant`: its record alone, then a chunk of its keys
    /// at a time; `None` once all came.
    fn chunk(&self, tenant: Tenant) -> Option<Window> {
        let Some(found) = &self.found else {
            return Some(Span::only(&tenant.record()).into());
        };
        let after = |key: &[u8]| [key, &[0]].concat();
        // Empty once the fence, the last, came.
        let span = Span::new(after(&found.last), End::Before(after(&tenant.fence())))?;
        Some(Window::new(span, Order::Ascending, CHUNK))
    }

    /// The same, once `proofs` show the record of its space by the word of
    /// `testimony`, which `held` reads what it held from.
    pub(super) fn found(
        self,
        proofs: &Proofs<'_>,
        testimony: &Testimony,
        held: impl Fn(&[u8]) -> Option<Stored>,
    ) -> Result<Self, Disallowed> {
        let tenant = testimony.tenant;
        let unshown = || {
            let shard = self.from.shard;
            Disallowed::new(format_args!("no proof shows {tenant} as it was on {shard}"))
        };
        if self.found.is_some() {
            return Err(Disallowed::new(format_args!("{tenant} is found already")));
        }
        let state = testimony.shown(proofs, &self.from).ok_or_else(unshown)?;
        let record = only(proofs, state, &tenant.record()).ok_or_else(unshown)?;
        let stored = held(&record).ok_or_else(unshown)?;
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
        let entries = proofs.within(found.state, &window);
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

    /// What the shard held then under `key`, as `proofs` show it, once it is known
    /// in which state.
    pub(super) fn value(&self, proofs: &Proofs<'_>, key: &[u8]) -> Option<Vec<u8>> {
        only(proofs, self.found.as_ref()?.state, key)
    }

    /// What `tenant` held then, once all of it came.
    pub(super) fn stored(&self, tenant: Tenant) -> Option<Stored> {
        let found = self.found.as_ref()?;
        self.is_copied(tenant).then_some(found.stored)
    }

    /// Writes where it comes from, then 0, or 1, the state's attested
    /// root, what the space held, and the last key that came, with its length.
    pub(super) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.from.encode(out)?;
        let Some(found) = &self.found else {
            return out.write_all(&[0]);
        };
        out.write_all(&[1])?;
        out.write_all(found.state.as_bytes())?;
        found.stored.encode(out)?;
        put_bytes(out, &found.last)
    }

    /// Reads what [`Recalled::encode`] wrote off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let from = Bygone::decode(reader)?;
        let found = match reader.read::<u8>()? {
            0 => None,
            1 => Some(Found {
                state: Digest::new(reader.read()?),
                stored: Stored::decode(reader)?,
                last: reader.bytes()?.to_vec(),
            }),
            tag => return Err(DecodeError::Tag(tag)),
        };
        Ok(Self { from, found })
    }
}

/// What `proofs` show to be under `key` alone in the state of the root `state`.
fn only(proofs: &Proofs<'_>, state: Digest, key: &[u8]) -> Option<Vec<u8>> {
    let held = proofs.within(state, &Span::only(key).into());
    held?.pop().map(|(_, value, _)| value)
}

#[cfg(test)]
pub(super) mod tests {
    use std::collections::BTreeSet;

    use oleaph_codec::Reader;
    use oleaph_crypto::merkle::Digest;
    use oleaph_shard::ShardId;
    use oleaph_storage::Deadline;
    use proptest::prelude::*;

    use super::{Bygone, Found, Recalled, Stored, Tenant, Testimony};
    use crate::fixture::vouchers;
    use crate::replica::certified::{Before, Eve, Lookback};
    use crate::view::Time;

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
        let found = (any::<[u8; 32]>(), last).prop_map(|(root, last)| Found {
            state: Digest::new(root),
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
        let read = |from: &[u8]| Bygone::decode(&mut Reader::new(from));
        assert_eq!(read(&bytes), Ok(bygone));
        for second in [0, 1] {
            let (_, last) = bytes.split_last_chunk_mut::<32>().unwrap();
            last.fill(second);
            assert!(read(&bytes).is_err(), "{second} after 1");
        }
    }

    #[test]
    fn a_moment_is_as_its_second_began() {
        for (at, begun) in [
            (0, 0),
            (999_999_999, 0),
            (1_000_000_000, 1_000_000_000),
            (2_999_999_999, 2_000_000_000),
        ] {
            let of = Bygone::begun(Deadline::from_nanos(at));
            assert_eq!(of, Deadline::from_nanos(begun), "{at}");
        }
    }

    #[test]
    fn a_testimony_round_trips() {
        let eve = |nanos| Eve::new(Time::new(nanos), Digest::new([3; 32]));
        let lookback = Lookback::new(Before::NONE, eve(5), vec![eve(6), eve(7)]);
        let testimony = Testimony::new(SHOP, vouchers(), lookback);
        let mut bytes = testimony.to_bytes().unwrap();
        assert_eq!(Testimony::from_bytes(&bytes), Some(testimony));
        assert_eq!(Testimony::from_bytes(&bytes[1..]), None);
        bytes.push(0);
        assert_eq!(Testimony::from_bytes(&bytes), None);
    }
}
