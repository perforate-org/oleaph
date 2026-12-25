//! What the namespaces that share a shard use of it, and how much each may.
//!
//! What a command uses is counted in units before it runs: one, and one
//! more for each whole [`UNIT_BYTES`] it is long. Each namespace has a share
//! of so many units in a second of the shard's clock. What it uses past its
//! share comes out of an allowance for all: a busy one so uses what is idle,
//! and leaves the others their shares.
//!
//! What a namespace holds is counted too: the bytes of each of its keys with
//! its newest value, and for how long it held them, which it is billed by as
//! well. One that holds as much as it may still reads and removes, so that
//! it can make room, and writes nothing else until it did.
//!
//! The counts are part of the shard's state, so that every replica refuses
//! the same commands. A [`Meter`] judges the commands of one height in their
//! order, and what they used is written once, at the height's end.

use std::collections::BTreeMap;
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_storage::{Command, FieldedState, Noted, Notes, WriteBatch};

use super::tenant::{SPARE_USED, Tenant};
use super::{Disallowed, Tenancy};
use crate::rejection::{Faulty as _, Undone};

/// The bytes of a command that count as one more unit.
const UNIT_BYTES: usize = 1024;

/// The units a command of `bytes` uses.
fn units(bytes: usize) -> u64 {
    let whole = bytes.checked_div(UNIT_BYTES).unwrap_or_default();
    u64::try_from(whole).map_or(u64::MAX, |whole| whole.saturating_add(1))
}

/// How many units the namespaces of a shard may use in a second, and how
/// much each may hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quota {
    each: u64,
    past: u64,
    most: u64,
}

impl Quota {
    /// A hundred units each, and a thousand past those for all of them
    /// together: about what a committee of four decides in a second of
    /// commands that as many clients sign, each its own. And 32 MiB each: a
    /// quarter of what a shard holds that splits, which this one does not.
    pub const DEFAULT: Self = Self::new(100, 1000);

    /// `each` units for each namespace, its share, and `past` those for all
    /// of them together; each may hold what it may by [`Quota::DEFAULT`].
    #[must_use]
    pub const fn new(each: u64, past: u64) -> Self {
        Self {
            each,
            past,
            most: 32 << 20,
        }
    }

    /// The same, where each namespace may hold `most` bytes, as
    /// [`Stored::bytes`] counts them. What a height writes counts at its
    /// end: the last one to write may go past that by what it used.
    #[must_use]
    pub const fn holding(self, most: u64) -> Self {
        Self { most, ..self }
    }
}

/// Units used in a second, the last in which any were.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Spent {
    second: u64,
    units: u64,
}

impl Spent {
    /// As of `second`: nothing yet, if that is a later one.
    const fn at(self, second: u64) -> Self {
        if self.second < second {
            Self { second, units: 0 }
        } else {
            self
        }
    }

    /// The same, with `units` more.
    const fn plus(self, units: u64) -> Self {
        Self {
            units: self.units.saturating_add(units),
            ..self
        }
    }

    /// What is left of `most`.
    const fn left(self, most: u64) -> u64 {
        most.saturating_sub(self.units)
    }

    /// Writes the second, then the units, `u64` each.
    fn encode(self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.second.to_le_bytes())?;
        out.write_all(&self.units.to_le_bytes())
    }

    /// Reads what [`Spent::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            second: reader.read()?,
            units: reader.read()?,
        })
    }
}

/// What a namespace used of the shard it shares.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    /// Of its share.
    spent: Spent,
    total: u64,
    stored: Stored,
}

impl Usage {
    /// The units it ever used, which it is billed by.
    #[must_use]
    pub const fn total(self) -> u64 {
        self.total
    }

    /// What it holds, and held.
    #[must_use]
    pub const fn stored(self) -> Stored {
        self.stored
    }

    /// Writes what it spent of its share, then the total, `u64`, then what
    /// it holds.
    pub(super) fn encode(self, out: &mut dyn Write) -> io::Result<()> {
        self.spent.encode(out)?;
        out.write_all(&self.total.to_le_bytes())?;
        self.stored.encode(out)
    }

    /// Reads what [`Usage::encode`] wrote.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            spent: Spent::decode(reader)?,
            total: reader.read()?,
            stored: Stored::decode(reader)?,
        })
    }
}

/// The bytes a namespace holds, and held: of each of its keys, as the shard
/// keeps it, and its newest value.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stored {
    bytes: u64,
    /// The second in which that was last counted.
    second: u64,
    /// The bytes held in each second until then, added up.
    held: u128,
}

impl Stored {
    /// The bytes it holds.
    #[must_use]
    pub const fn bytes(self) -> u64 {
        self.bytes
    }

    /// The bytes it held in each second before `second` of the shard's clock,
    /// added up: one that held 5 bytes for 3 seconds held 15.
    #[must_use]
    pub fn held(self, second: u64) -> u128 {
        let seconds = u128::from(second.saturating_sub(self.second));
        let since = u128::from(self.bytes).saturating_mul(seconds);
        self.held.saturating_add(since)
    }

    /// The same, once it grew by `growth` in `second`.
    fn grown(self, growth: Growth, second: u64) -> Self {
        let grown = self.bytes.saturating_add(growth.put);
        Self {
            bytes: grown.saturating_sub(growth.gone),
            second: self.second.max(second),
            held: self.held(second),
        }
    }

    /// Writes the bytes and the second, `u64` each, then the sum, `u128`.
    fn encode(self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.bytes.to_le_bytes())?;
        out.write_all(&self.second.to_le_bytes())?;
        out.write_all(&self.held.to_le_bytes())
    }

    /// Reads what [`Stored::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            bytes: reader.read()?,
            second: reader.read()?,
            held: reader.read()?,
        })
    }
}

/// The bytes put in the keys of a namespace, and those that went from them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Growth {
    put: u64,
    gone: u64,
}

/// By how much what each namespace holds grew in a height.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Grown(BTreeMap<Tenant, Growth>);

impl Grown {
    fn add(&mut self, tenant: Tenant, more: Growth) {
        let growth = self.0.entry(tenant).or_default();
        growth.put = growth.put.saturating_add(more.put);
        growth.gone = growth.gone.saturating_add(more.gone);
    }

    fn of(&self, tenant: Tenant) -> Growth {
        self.0.get(&tenant).copied().unwrap_or_default()
    }
}

impl Notes for Grown {
    fn note(&mut self, noted: Noted<'_>) {
        if let Noted::Took(key, gone, put) = noted
            && let Some((tenant, _own)) = Tenant::split(key)
        {
            self.add(tenant, Growth { put, gone });
        }
    }

    fn join(&mut self, later: Self) {
        for (tenant, growth) in later.0 {
            self.add(tenant, growth);
        }
    }
}

/// Judges what the commands of one height use, in their order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Meter {
    quota: Quota,
    second: u64,
    spare: Spent,
    used: BTreeMap<Tenant, Usage>,
}

impl Meter {
    /// The meter of a height in `second` of the clock of the shard whose
    /// state is `kv`, on `quota`.
    ///
    /// # Errors
    ///
    /// When `kv` cannot be read, or holds something else in the place of
    /// what was used.
    pub fn new(kv: &FieldedState, second: u64, quota: Quota) -> Result<Self, Undone<Disallowed>> {
        let held = kv.get(SPARE_USED).faulty()?.map(|bytes| {
            let mut reader = Reader::new(&bytes);
            Spent::decode(&mut reader).and_then(|spent| reader.finish().map(|()| spent))
        });
        let spare = held
            .transpose()
            .map_err(|_| Disallowed::new("what was used of the spare is garbled"))?
            .unwrap_or_default();
        Ok(Self {
            quota,
            second,
            spare: spare.at(second),
            used: BTreeMap::new(),
        })
    }

    /// Counts `command`, of `bytes`, for the namespace whose keys it is of,
    /// if it is of one: of what that one used before the height, `kv` tells.
    ///
    /// # Errors
    ///
    /// When it writes and its namespace held as much as it may before the
    /// height, or neither its share nor the allowance for all pays for it:
    /// then it counts for nothing. Also when `kv` cannot be read, or the
    /// namespace's record does not read.
    pub fn charge(
        &mut self,
        kv: &FieldedState,
        command: &Command,
        bytes: usize,
    ) -> Result<(), Undone<Disallowed>> {
        let Some(tenant) = Tenant::of(command) else {
            return Ok(());
        };
        let usage = match self.used.get(&tenant) {
            Some(usage) => *usage,
            None => Tenancy::of(kv, tenant)?.unwrap_or_default().usage(),
        };
        if usage.stored.bytes >= self.quota.most && !command.only_removes() {
            let why = format_args!("{tenant} holds as much as the shard lets it");
            return Err(Disallowed::full(why).into());
        }
        let units = units(bytes);
        let spent = usage.spent.at(self.second);
        let own = units.min(spent.left(self.quota.each));
        let past = units.saturating_sub(own);
        if past > self.spare.left(self.quota.past) {
            let why = format_args!("{tenant} used its share of the shard for now");
            return Err(Disallowed::spent(why).into());
        }
        self.spare = self.spare.plus(past);
        let after = Usage {
            spent: spent.plus(own),
            total: usage.total.saturating_add(units),
            ..usage
        };
        let _before = self.used.insert(tenant, after);
        Ok(())
    }

    /// What records in `kv`, as the height's commands left it, what they
    /// used and by how much what the namespaces hold has `grown`: nothing of
    /// a namespace erased since.
    ///
    /// # Errors
    ///
    /// When `kv` cannot be read, or a record does not read or encode.
    pub(crate) fn close(
        self,
        kv: &FieldedState,
        grown: &Grown,
    ) -> Result<WriteBatch, Undone<Disallowed>> {
        let unwritten = |error: io::Error| Disallowed::new(error);
        let mut batch = WriteBatch::new();
        if !self.used.is_empty() {
            let mut spare = Vec::new();
            self.spare.encode(&mut spare).map_err(unwritten)?;
            batch = batch.put(SPARE_USED, spare);
        }
        self.used
            .into_iter()
            .try_fold(batch, |batch, (tenant, used)| {
                let Some(tenancy) = Tenancy::of(kv, tenant)? else {
                    return Ok(batch);
                };
                let usage = Usage {
                    stored: used.stored.grown(grown.of(tenant), self.second),
                    ..used
                };
                let mut record = Vec::new();
                tenancy
                    .having_used(usage)
                    .encode(&mut record)
                    .map_err(unwritten)?;
                Ok(batch.put(tenant.record(), record))
            })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_storage::{
        Barred, Command, FieldedState, Noted, Notes as _, Outcome, Version, WriteBatch,
    };
    use proptest::prelude::*;

    use super::{Grown, Meter, Quota, SPARE_USED, Stored, Tenancy, Tenant, UNIT_BYTES, units};
    use crate::rejection::Undone;

    const SHOP: Tenant = Tenant::new(7);
    const GAME: Tenant = Tenant::new(8);
    const QUOTA: Quota = Quota::new(2, 3);

    fn put(kv: &mut FieldedState, batch: WriteBatch) {
        let version = Version::new(kv.version().get().strict_add(1));
        let _outcome = kv.apply(version, Command::Kv(batch)).unwrap();
    }

    /// A shard that `SHOP` and `GAME` share.
    fn shard() -> FieldedState {
        let mut record = Vec::new();
        Tenancy::default().encode(&mut record).unwrap();
        let mut kv = FieldedState::default();
        let records = WriteBatch::new()
            .put(SHOP.record(), record.clone())
            .put(GAME.record(), record);
        put(&mut kv, records);
        kv
    }

    fn total(kv: &FieldedState, tenant: Tenant) -> u64 {
        Tenancy::of(kv, tenant).unwrap().unwrap().usage().total()
    }

    /// A write of a key of `tenant`.
    fn write(tenant: Tenant) -> Command {
        Command::Kv(WriteBatch::new().put(tenant.key(b"k"), "v"))
    }

    /// Which of `commands`, each a namespace and its bytes, a height in
    /// `second` takes.
    fn height(kv: &mut FieldedState, second: u64, commands: &[(Tenant, usize)]) -> Vec<bool> {
        let mut meter = Meter::new(kv, second, QUOTA).unwrap();
        let taken = commands
            .iter()
            .map(|(tenant, bytes)| meter.charge(kv, &write(*tenant), *bytes).is_ok());
        let taken = taken.collect();
        let batch = meter.close(kv, &Grown::default()).unwrap();
        put(kv, batch);
        taken
    }

    #[test]
    fn a_unit_is_a_command_and_each_whole_kib_of_it() {
        let cases = [(0, 1), (UNIT_BYTES - 1, 1), (UNIT_BYTES, 2)];
        for (bytes, wanted) in cases {
            assert_eq!(units(bytes), wanted, "{bytes}");
        }
    }

    #[test]
    fn a_busy_namespace_leaves_another_its_share() {
        let mut kv = shard();
        // Two of its share, three of the allowance, and no more.
        let busy = height(&mut kv, 1, &[(SHOP, 0); 6]);
        assert_eq!(busy, [true, true, true, true, true, false]);
        let other = height(&mut kv, 1, &[(GAME, 0), (GAME, 0), (GAME, 0), (SHOP, 0)]);
        assert_eq!(other, [true, true, false, false], "in the same second");
        assert_eq!((total(&kv, SHOP), total(&kv, GAME)), (5, 2), "used");
        assert_eq!(height(&mut kv, 2, &[(SHOP, 0); 6]), busy, "the next second");
        assert_eq!(total(&kv, SHOP), 10, "in all");
    }

    #[test]
    fn a_command_too_large_for_what_is_left_counts_for_nothing() {
        let mut kv = shard();
        let large = [(SHOP, 5 * UNIT_BYTES), (SHOP, 4 * UNIT_BYTES)];
        assert_eq!(height(&mut kv, 1, &large), [false, true]);
        assert_eq!(total(&kv, SHOP), 5);
    }

    #[test]
    fn a_clock_that_stands_gives_no_share_anew() {
        let mut kv = shard();
        assert_eq!(height(&mut kv, 2, &[(SHOP, 4 * UNIT_BYTES)]), [true]);
        assert_eq!(height(&mut kv, 1, &[(SHOP, 0)]), [false]);
    }

    #[test]
    fn a_namespace_erased_in_the_height_gets_no_record_back() {
        let mut kv = shard();
        let mut meter = Meter::new(&kv, 1, QUOTA).unwrap();
        meter.charge(&kv, &write(SHOP), 0).unwrap();
        put(&mut kv, WriteBatch::new().delete(SHOP.record()));
        let batch = meter.close(&kv, &Grown::default()).unwrap();
        let keys: Vec<_> = batch.ops().iter().map(|op| op.key().to_vec()).collect();
        assert_eq!(keys, [SPARE_USED.to_vec()]);
    }

    /// What `tenant` holds.
    fn stored(kv: &FieldedState, tenant: Tenant) -> Stored {
        Tenancy::of(kv, tenant).unwrap().unwrap().usage().stored()
    }

    /// Records in `kv` that what the namespaces hold has `grown` by the
    /// commands of a height in `second`, one of each.
    fn grow(kv: &mut FieldedState, second: u64, grown: &Grown) {
        let mut meter = Meter::new(kv, second, QUOTA).unwrap();
        for tenant in [SHOP, GAME] {
            meter.charge(kv, &write(tenant), 0).unwrap();
        }
        let batch = meter.close(kv, grown).unwrap();
        put(kv, batch);
    }

    /// Has a height in `second` record that each of the keys, of so many
    /// bytes before and after, was written.
    fn hold(kv: &mut FieldedState, second: u64, keys: &[(Vec<u8>, (u64, u64))]) {
        let mut grown = Grown::default();
        for (key, (before, now)) in keys {
            grown.note(Noted::Took(key, *before, *now));
        }
        grow(kv, second, &grown);
    }

    #[test]
    fn a_namespace_is_counted_the_bytes_it_holds_and_for_how_long() {
        let mut kv = shard();
        let (one, two) = (SHOP.key(b"1"), SHOP.key(b"2"));
        let both = [
            (one.clone(), (0, 30)),
            (two, (0, 12)),
            (GAME.key(b"1"), (0, 5)),
        ];
        hold(&mut kv, 10, &both);
        assert_eq!(stored(&kv, SHOP).bytes(), 42);
        assert_eq!(stored(&kv, SHOP).held(10), 0, "for no time yet");
        assert_eq!(stored(&kv, SHOP).held(13), 126);
        // In one height it is written twice, and shrinks.
        hold(
            &mut kv,
            20,
            &[(one.clone(), (30, 40)), (one.clone(), (40, 0))],
        );
        assert_eq!(stored(&kv, SHOP).bytes(), 12);
        assert_eq!(stored(&kv, SHOP).held(21), 432);
        // A clock that stands counts no second twice.
        hold(&mut kv, 15, &[(one, (0, 1))]);
        assert_eq!(stored(&kv, SHOP).held(20), 420);
        assert_eq!(stored(&kv, SHOP).held(21), 433);
        assert_eq!(stored(&kv, GAME).held(20), 50);
    }

    #[test]
    fn a_full_namespace_only_removes_until_it_made_room() {
        let quota = QUOTA.holding(9);
        let remove = Command::Kv(WriteBatch::new().delete(SHOP.key(b"1")));
        let judged = |held: &FieldedState, command: &Command| {
            let mut meter = Meter::new(held, 1, quota).unwrap();
            match meter.charge(held, command, 0) {
                Ok(()) => None,
                Err(Undone::Refused(why)) => Some(why.outcome()),
                Err(Undone::Fault(fault)) => panic!("{fault}"),
            }
        };
        let full = Some(Outcome::Aborted(Barred::Full.into()));
        for (held, wanted) in [(8, None), (9, full.clone()), (10, full)] {
            let mut kv = shard();
            hold(&mut kv, 1, &[(SHOP.key(b"1"), (0, held))]);
            assert_eq!(judged(&kv, &write(SHOP)), wanted, "{held}");
            assert_eq!(judged(&kv, &remove), None, "{held}");
            assert_eq!(judged(&kv, &write(GAME)), None, "another, {held}");
            hold(&mut kv, 1, &[(SHOP.key(b"1"), (held, 0))]);
            assert_eq!(judged(&kv, &write(SHOP)), None, "made room");
        }
    }

    #[test]
    fn what_is_the_shards_own_is_held_by_no_namespace() {
        let mut kv = shard();
        let keys = [SHOP.record(), SHOP.fence(), b"plain".to_vec()].map(|key| (key, (0, 9)));
        hold(&mut kv, 1, &keys);
        assert_eq!(stored(&kv, SHOP).bytes(), 0);
    }

    #[test]
    fn what_a_namespace_uses_leaves_what_it_holds_as_it_is() {
        let mut kv = shard();
        hold(&mut kv, 1, &[(SHOP.key(b"1"), (0, 7))]);
        assert_eq!(height(&mut kv, 3, &[(SHOP, 0)]), [true]);
        assert_eq!((stored(&kv, SHOP).bytes(), total(&kv, SHOP)), (7, 2));
        assert_eq!(stored(&kv, SHOP).held(4), 21);
        hold(&mut kv, 4, &[(SHOP.key(b"1"), (7, 0))]);
        assert_eq!((stored(&kv, SHOP).bytes(), total(&kv, SHOP)), (0, 3));
        assert_eq!(stored(&kv, SHOP).held(9), 21);
    }

    #[test]
    fn what_several_threads_noted_adds_up() {
        let mut kv = shard();
        let (mut one, mut two) = (Grown::default(), Grown::default());
        one.note(Noted::Took(&SHOP.key(b"1"), 0, 7));
        two.note(Noted::Took(&SHOP.key(b"2"), 0, 4));
        two.note(Noted::Took(&GAME.key(b"1"), 0, 3));
        one.join(two);
        grow(&mut kv, 1, &one);
        assert_eq!(stored(&kv, SHOP).bytes(), 11);
        assert_eq!(stored(&kv, GAME).bytes(), 3);
    }

    #[test]
    fn a_height_that_used_nothing_writes_nothing() {
        let kv = shard();
        let meter = Meter::new(&kv, 1, QUOTA).unwrap();
        assert!(meter.close(&kv, &Grown::default()).unwrap().is_empty());
    }

    #[test]
    fn a_command_of_no_namespace_counts_for_nothing() {
        let kv = shard();
        let mut meter = Meter::new(&kv, 1, Quota::new(0, 0)).unwrap();
        meter.charge(&kv, &Command::Tick, 0).unwrap();
        assert!(meter.charge(&kv, &write(SHOP), 0).is_err());
        assert!(meter.close(&kv, &Grown::default()).unwrap().is_empty());
    }

    #[test]
    fn a_garbled_count_of_the_spare_is_told() {
        let mut kv = shard();
        put(&mut kv, WriteBatch::new().put(SPARE_USED, "?"));
        assert!(Meter::new(&kv, 1, QUOTA).is_err());
    }

    proptest! {
        /// However the commands of a second fall into heights, the same are
        /// taken, and each namespace gets its share.
        #[test]
        fn heights_do_not_change_what_a_second_takes(
            commands in prop::collection::vec((prop::bool::ANY, prop::sample::select(vec![0, UNIT_BYTES, 2 * UNIT_BYTES])), 0..12),
            cut in 0..12_usize,
        ) {
            let commands: Vec<_> = commands
                .into_iter()
                .map(|(shop, bytes)| (if shop { SHOP } else { GAME }, bytes))
                .collect();
            let (mut one, mut two) = (shard(), shard());
            let whole = height(&mut one, 1, &commands);
            let (first, rest) = commands.split_at(cut.min(commands.len()));
            let mut parts = height(&mut two, 1, first);
            parts.extend(height(&mut two, 1, rest));
            prop_assert_eq!(&whole, &parts);
            for tenant in [SHOP, GAME] {
                prop_assert_eq!(total(&one, tenant), total(&two, tenant));
                let own = commands.iter().zip(&whole).filter(|((by, _), _)| *by == tenant);
                let asked: u64 = own.clone().map(|((_, bytes), _)| units(*bytes)).sum();
                prop_assert!(asked > 2 || own.clone().all(|(_, taken)| *taken));
            }
        }
    }
}
