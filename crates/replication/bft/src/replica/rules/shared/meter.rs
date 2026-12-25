//! What the namespaces that share a shard use of it, and how much each may.
//!
//! What a command uses is counted in units before it runs: one, and one
//! more for each whole [`UNIT_BYTES`] it is long. Each namespace has a share
//! of so many units in a second of the shard's clock. What it uses past its
//! share comes out of an allowance for all: a busy one so uses what is idle,
//! and leaves the others their shares.
//!
//! The counts are part of the shard's state, so that every replica refuses
//! the same commands. A [`Meter`] judges the commands of one height in their
//! order, and what they used is written once, at the height's end.

use std::collections::BTreeMap;
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_storage::{Command, FieldedState, WriteBatch};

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

/// How many units the namespaces of a shard may use in a second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quota {
    each: u64,
    past: u64,
}

impl Quota {
    /// A hundred units each, and a thousand past those for all of them
    /// together: about what a committee of four decides in a second of
    /// commands that as many clients sign, each its own.
    pub const DEFAULT: Self = Self::new(100, 1000);

    /// `each` units for each namespace, its share, and `past` those for all
    /// of them together.
    #[must_use]
    pub const fn new(each: u64, past: u64) -> Self {
        Self { each, past }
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
}

impl Usage {
    /// The units it ever used, which it is billed by.
    #[must_use]
    pub const fn total(self) -> u64 {
        self.total
    }

    /// Writes what it spent of its share, then the total, `u64`.
    pub(super) fn encode(self, out: &mut dyn Write) -> io::Result<()> {
        self.spent.encode(out)?;
        out.write_all(&self.total.to_le_bytes())
    }

    /// Reads what [`Usage::encode`] wrote.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            spent: Spent::decode(reader)?,
            total: reader.read()?,
        })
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
    /// When neither its share nor the allowance for all pays for it: then
    /// it counts for nothing. Also when `kv` cannot be read, or the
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
        let units = units(bytes);
        let usage = match self.used.get(&tenant) {
            Some(usage) => *usage,
            None => Tenancy::of(kv, tenant)?.unwrap_or_default().usage(),
        };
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
        };
        let _before = self.used.insert(tenant, after);
        Ok(())
    }

    /// What records in `kv`, as the height's commands left it, what they
    /// used: nothing of a namespace erased since.
    ///
    /// # Errors
    ///
    /// When `kv` cannot be read, or a record does not read or encode.
    pub fn close(self, kv: &FieldedState) -> Result<WriteBatch, Undone<Disallowed>> {
        if self.used.is_empty() {
            return Ok(WriteBatch::new());
        }
        let unwritten = |error: io::Error| Disallowed::new(error);
        let mut spare = Vec::new();
        self.spare.encode(&mut spare).map_err(unwritten)?;
        let batch = WriteBatch::new().put(SPARE_USED, spare);
        self.used
            .into_iter()
            .try_fold(batch, |batch, (tenant, usage)| {
                let Some(tenancy) = Tenancy::of(kv, tenant)? else {
                    return Ok(batch);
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
    use oleaph_storage::{Command, FieldedState, Version, WriteBatch};
    use proptest::prelude::*;

    use super::{Meter, Quota, SPARE_USED, Tenancy, Tenant, UNIT_BYTES, units};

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
        let batch = meter.close(kv).unwrap();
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
        let batch = meter.close(&kv).unwrap();
        let keys: Vec<_> = batch.ops().iter().map(|op| op.key().to_vec()).collect();
        assert_eq!(keys, [SPARE_USED.to_vec()]);
    }

    #[test]
    fn a_height_that_used_nothing_writes_nothing() {
        let kv = shard();
        let meter = Meter::new(&kv, 1, QUOTA).unwrap();
        assert!(meter.close(&kv).unwrap().is_empty());
    }

    #[test]
    fn a_command_of_no_namespace_counts_for_nothing() {
        let kv = shard();
        let mut meter = Meter::new(&kv, 1, Quota::new(0, 0)).unwrap();
        meter.charge(&kv, &Command::Tick, 0).unwrap();
        assert!(meter.charge(&kv, &write(SHOP), 0).is_err());
        assert!(meter.close(&kv).unwrap().is_empty());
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
