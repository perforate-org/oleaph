//! What the spaces that share a shard use of it, and how much each may.
//!
//! What a command uses is counted in units before it runs: one, and one
//! more for each whole [`UNIT_BYTES`] it is long. What a call of an app burns
//! shows only once it ran: each [`UNIT_FUEL`] is one more then. If that is
//! more than is left, the space makes up for it out of its next shares, and
//! uses nothing before it did but what is idle. Each space has a share
//! of so many units in a second of the shard's clock. What it uses past its
//! share comes out of an allowance for all: a busy one so uses what is idle,
//! and leaves the others their shares.
//!
//! What a space holds is counted too: the bytes of each of its keys with
//! its newest value, and for how long it held them, which it is billed by as
//! well. One that holds as much as it may still reads and removes, so that
//! it can make room, and writes nothing else until it did. Once a shard is
//! about to be full, each may hold less, the less room is left there: those
//! that hold much stop first, and those that hold little write on while its
//! directory moves some away. One that has no more left of what was paid for
//! it than it is to keep aside only reads and removes, too, where the shard
//! has [`Prices`].
//!
//! The counts are part of the shard's state, so that every replica refuses
//! the same commands. A [`Meter`] judges the commands of one height in their
//! order, and what they used is written once, at the height's end.

use std::collections::{BTreeMap, BTreeSet};
use std::io;

use oleaph_storage::{
    Command, FieldedState, Inquiry, Install, Installed, Noted, Notes, Timer, WriteBatch,
};

use super::strain::Tally;
use super::tenant::{SPARE_USED, Tenant};
use super::timetable::Rolls;
use super::usage::{Growth, Usage};
use super::{Account, Disallowed, Prices, Residence, Tenancy, timetable};
use crate::rejection::{Fault, Faulty as _, Undone};

/// The bytes of a command that count as one more unit.
const UNIT_BYTES: usize = 1024;

/// The fuel that counts as one more unit.
const UNIT_FUEL: u64 = 100_000;

/// The units a command of `bytes` uses.
fn units(bytes: usize) -> u64 {
    let whole = bytes.checked_div(UNIT_BYTES).unwrap_or_default();
    u64::try_from(whole).map_or(u64::MAX, |whole| whole.saturating_add(1))
}

/// Whether a space holds no more after `command` than before.
fn makes_room(command: &Command) -> bool {
    match command {
        Command::Install(Install::Within { install, .. }) => {
            matches!(**install, Install::Removal(_) | Install::Erasure(_))
        }
        other @ (Command::Kv(_) | _) => other.only_removes(),
    }
}

/// How many units the spaces of a shard may use in a second, how much
/// each may hold, and what they pay for both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quota {
    each: u64,
    past: u64,
    most: u64,
    all: u64,
    prices: Option<Prices>,
}

impl Quota {
    /// A hundred units each, and a thousand past those for all of them
    /// together: about what a committee of four decides in a second of
    /// commands that as many clients sign, each its own. And 256 MiB each, of
    /// 1 GiB for all, the size at which other shards split: this one does not.
    pub const DEFAULT: Self = Self::new(100, 1000);

    /// `each` units for each space, its share, and `past` those for all
    /// of them together; each may hold what it may by [`Quota::DEFAULT`].
    #[must_use]
    pub const fn new(each: u64, past: u64) -> Self {
        Self {
            each,
            past,
            most: 256 << 20,
            all: 1 << 30,
            prices: None,
        }
    }

    /// The same, where each space may hold `most` bytes, as
    /// [`Stored::bytes`](super::Stored::bytes) counts them. What a height writes counts at its
    /// end: the last one to write may go past that by what it used.
    #[must_use]
    pub const fn holding(self, most: u64) -> Self {
        Self { most, ..self }
    }

    /// The same, on a shard that is full once its spaces hold `all` bytes
    /// together: its directory opens none there from some way before, and from
    /// [`Burden::LADEN`](super::Burden::LADEN) percent on each may hold less.
    #[must_use]
    pub const fn holding_in_all(self, all: u64) -> Self {
        Self { all, ..self }
    }

    /// The same, at `prices`.
    pub(super) const fn priced(self, prices: Prices) -> Self {
        Self {
            prices: Some(prices),
            ..self
        }
    }
}

/// By how much what each space holds grew in a height.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Grown {
    each: BTreeMap<Tenant, Written>,
    /// Those of which the height wrote what the shard [lists](timetable) them
    /// by: the timers or the record, for one.
    stirred: BTreeSet<Tenant>,
}

/// What a height wrote of a space: by how much what it holds grew, and
/// the keys, as often as it wrote them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Written {
    growth: Growth,
    keys: Vec<Vec<u8>>,
}

impl Grown {
    fn add(&mut self, tenant: Tenant, more: Growth, keys: impl IntoIterator<Item = Vec<u8>>) {
        let written = self.each.entry(tenant).or_default();
        written.growth = written.growth.and(more);
        written.keys.extend(keys);
    }

    /// Counts what the bodies of the apps of a space take now.
    pub(crate) fn remade(&mut self, Remade { tenant, growth }: Remade) {
        self.add(tenant, growth, []);
    }

    /// `batch`, which also has the shard go `by` its state, as the height left
    /// it, for the timers those have now whose timers or record it wrote.
    ///
    /// # Errors
    ///
    /// When the state cannot be read.
    pub(crate) fn listing(
        &self,
        by: (&FieldedState, Rolls),
        batch: WriteBatch,
    ) -> Result<WriteBatch, Fault> {
        timetable::list(by, &self.stirred, batch)
    }

    /// Those that something of was written.
    pub(crate) fn written(&self) -> impl Iterator<Item = Tenant> {
        let none = Written::default();
        let written = self.each.iter().filter(move |(_, one)| **one != none);
        written.map(|(tenant, _)| *tenant)
    }

    /// By how much what all of them hold did.
    fn total(&self) -> Growth {
        let none = Growth::default();
        self.each
            .values()
            .fold(none, |all, one| all.and(one.growth))
    }

    fn of(&self, tenant: Tenant) -> Growth {
        self.each
            .get(&tenant)
            .map(|written| written.growth)
            .unwrap_or_default()
    }

    /// The keys of `tenant` it wrote, each once.
    fn keys(&self, tenant: Tenant) -> BTreeSet<Vec<u8>> {
        let written = self.each.get(&tenant);
        written
            .map(|written| written.keys.iter().cloned().collect())
            .unwrap_or_default()
    }
}

/// By how much what the bodies of the apps of a space take grew.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Remade {
    tenant: Tenant,
    growth: Growth,
}

impl Remade {
    /// Of `tenant`, whose took so many bytes `before`, and take so many
    /// `after`.
    pub(crate) const fn new(tenant: Tenant, (before, after): (u64, u64)) -> Self {
        Self {
            tenant,
            growth: Growth::new(after, before),
        }
    }
}

impl Notes for Grown {
    fn note(&mut self, noted: Noted<'_>) {
        let Noted::Took(key, gone, put) = noted else {
            return;
        };
        if let Some((tenant, own)) = Tenant::split(key) {
            self.add(tenant, Growth::new(put, gone), [key.to_vec()]);
            let is_listed =
                Timer::is_under(own) || Inquiry::is_under(own) || Installed::is_for_members(own);
            self.stirred.extend(is_listed.then_some(tenant));
        } else {
            self.stirred.extend(Tenant::recorded(key));
        }
    }

    fn join(&mut self, later: Self) {
        for (tenant, Written { growth, keys }) in later.each {
            self.add(tenant, growth, keys);
        }
        self.stirred.extend(later.stirred);
    }
}

/// What a space used, as of the last of its commands in a height.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Tab {
    usage: Usage,
    account: Account,
    /// How long those commands are that may have it hold more: what they put
    /// is counted at the height's end.
    coming: u64,
}

impl Tab {
    /// What to write down at the end of a height in `second` that had what it
    /// holds grow by `growth`.
    fn closed(self, growth: Growth, second: u64) -> (Usage, Account) {
        (self.usage.grown(growth, second), self.account)
    }

    /// Of one that `tenancy` is of, billed by `quota` for what it held until
    /// `second`.
    fn open(tenancy: &Tenancy, quota: Quota, second: u64) -> Self {
        let (usage, account) = (tenancy.usage(), tenancy.account());
        let billed = |prices| account.held(prices, usage.stored(), second);
        Self {
            usage,
            account: quota.prices.map_or(account, billed),
            coming: 0,
        }
    }

    /// The same, billed at `prices` for a command that uses `units` and has it
    /// hold about so many bytes `more`, or none, when it only removes; `None`
    /// when it has too little left.
    fn billed(self, prices: Prices, units: u64, more: Option<u64>) -> Option<Self> {
        let coming = self.coming.saturating_add(more.unwrap_or(0));
        let holds = self.usage.stored().bytes().saturating_add(coming);
        let keep = more.map(|_| prices.reserve(holds)).unwrap_or_default();
        let account = self.account.charged(prices.units(units), keep)?;
        Some(Self {
            account,
            coming,
            ..self
        })
    }

    /// The same, billed at `prices` for `units` it used already, whether it has
    /// as much left or not.
    fn owing(self, prices: Prices, units: u64) -> Self {
        let account = self.account.billed(prices.units(units));
        Self { account, ..self }
    }

    /// What is left in `second` of its share, `each`.
    const fn left(self, second: u64, each: u64) -> u64 {
        self.usage.spent(second, each).left(each)
    }
}

/// Judges what the commands of one height use, in their order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Meter {
    quota: Quota,
    second: u64,
    spare: Tally,
    used: BTreeMap<Tenant, Tab>,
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
        let held = kv.get(SPARE_USED).faulty()?;
        let spare = held
            .map_or_else(|| Ok(Tally::default()), |bytes| Tally::from_bytes(&bytes))
            .map_err(|_| Disallowed::new("what was used of the spare is garbled"))?;
        Ok(Self {
            quota,
            second,
            spare: spare.at(second, quota.past).within(quota.all),
            used: BTreeMap::new(),
        })
    }

    /// What `tenant` used as of its last command: before the height, `kv`
    /// tells.
    fn tab(&self, kv: &FieldedState, tenant: Tenant) -> Result<Tab, Undone<Disallowed>> {
        if let Some(tab) = self.used.get(&tenant) {
            return Ok(*tab);
        }
        let tenancy = Residence::tenancy(kv, tenant)?.unwrap_or_default();
        Ok(Tab::open(&tenancy, self.quota, self.second))
    }

    /// Counts `command`, of `bytes`, for the space whose keys it is of,
    /// if it is of one, and nothing for one that only removes what expired: of what that one used before the height, `kv` tells.
    ///
    /// # Errors
    ///
    /// When it writes and its space held as much as it may before the
    /// height, as full as the shard was, or has too little left of what was paid for it, or neither its
    /// share nor the allowance for all covers it: then it counts for nothing.
    /// Also when `kv` cannot be read, or the space's record does not read.
    pub fn charge(
        &mut self,
        kv: &FieldedState,
        command: &Command,
        bytes: usize,
    ) -> Result<(), Undone<Disallowed>> {
        if let Some(tenants) = Tenant::reaped(command) {
            // What that leaves them is written down with their tabs.
            for tenant in tenants {
                let tab = self.tab(kv, tenant)?;
                let _before = self.used.insert(tenant, tab);
            }
            return Ok(());
        }
        let Some(tenant) = Tenant::of(command) else {
            return Ok(());
        };
        let tab = self.tab(kv, tenant)?;
        let usage = tab.usage;
        let length = u64::try_from(bytes).unwrap_or(u64::MAX);
        let more = (!makes_room(command)).then_some(length);
        if usage.stored().bytes() >= self.spare.part(self.quota.most) && more.is_some() {
            let why = format_args!("{tenant} holds as much as the shard lets it");
            return Err(Disallowed::full(why).into());
        }
        let units = units(bytes);
        let billed = self
            .quota
            .prices
            .map_or(Some(tab), |prices| tab.billed(prices, units, more));
        let billed = billed.ok_or_else(|| {
            Disallowed::unpaid(format_args!(
                "too little is left of what was paid for {tenant}"
            ))
        })?;
        let own = units.min(tab.left(self.second, self.quota.each));
        let past = units.saturating_sub(own);
        if past > self.spare.second().left(self.quota.past) {
            let why = format_args!("{tenant} used its share of the shard for now");
            return Err(Disallowed::spent(why).into());
        }
        self.spend((tenant, billed), (own, past));
        Ok(())
    }

    /// Counts the `fuel` that a call of an app of `tenant` burned, which ran: of
    /// what that one used before the height, `kv` tells. What neither its share
    /// nor the allowance for all covers, it owes its next shares.
    ///
    /// # Errors
    ///
    /// When `kv` cannot be read, or the space's record does not read.
    pub(crate) fn burn(
        &mut self,
        kv: &FieldedState,
        tenant: Tenant,
        fuel: u64,
    ) -> Result<(), Undone<Disallowed>> {
        let tab = self.tab(kv, tenant)?;
        let units = fuel.checked_div(UNIT_FUEL).unwrap_or_default();
        let owing = |prices| tab.owing(prices, units);
        let billed = self.quota.prices.map_or(tab, owing);
        let past = units
            .saturating_sub(tab.left(self.second, self.quota.each))
            .min(self.spare.second().left(self.quota.past));
        self.spend((tenant, billed), (units.saturating_sub(past), past));
        Ok(())
    }

    /// Counts `own` units of the share of `tenant`, whose tab is `tab` but for
    /// those, and `past` of the allowance for all.
    fn spend(&mut self, (tenant, tab): (Tenant, Tab), (own, past): (u64, u64)) {
        let spent = tab.usage.spent(self.second, self.quota.each);
        let minute = self.spare.minute();
        let usage = tab.usage.spending((spent, own), (minute, past));
        self.spare = self.spare.plus(past, (tenant, usage.past(minute).units()));
        let _before = self.used.insert(tenant, Tab { usage, ..tab });
    }

    /// What records that what the spaces hold has `grown` by an errand, or
    /// as one of them came: nobody used anything by that. Nothing, if it is
    /// as it was.
    ///
    /// # Errors
    ///
    /// When it does not encode.
    pub(crate) fn moved(self, grown: &Grown) -> Result<WriteBatch, Undone<Disallowed>> {
        let batch = WriteBatch::new();
        let growth = grown.total();
        if growth == Growth::default() {
            return Ok(batch);
        }
        let mut spare = Vec::new();
        let tally = self.spare.grown(growth);
        tally.encode(&mut spare).map_err(Disallowed::new)?;
        Ok(batch.put(SPARE_USED, spare))
    }

    /// What records in `kv`, as the height's commands left it, what they
    /// used and by how much what the spaces hold has `grown`, and of one
    /// that leaves the shard what they wrote: nothing of a space erased
    /// since. One that used nothing may have grown too, as what the shard does
    /// by itself for its apps does.
    ///
    /// # Errors
    ///
    /// When `kv` cannot be read, or a record does not read or encode.
    pub(crate) fn close(
        mut self,
        kv: &FieldedState,
        grown: &Grown,
    ) -> Result<WriteBatch, Undone<Disallowed>> {
        let unwritten = |error: io::Error| Disallowed::new(error);
        let mut batch = WriteBatch::new();
        for tenant in grown.written() {
            if self.used.contains_key(&tenant) {
                continue;
            }
            if let Some(tenancy) = Residence::tenancy(kv, tenant)? {
                let tab = Tab::open(&tenancy, self.quota, self.second);
                let _none = self.used.insert(tenant, tab);
            }
        }
        if !self.used.is_empty() {
            let mut spare = Vec::new();
            let tally = self.spare.grown(grown.total());
            tally.encode(&mut spare).map_err(unwritten)?;
            batch = batch.put(SPARE_USED, spare);
        }
        self.used
            .into_iter()
            .try_fold(batch, |batch, (tenant, tab)| {
                let Some(residence) = Residence::of(kv, tenant)? else {
                    return Ok(batch);
                };
                let wrote = (grown.keys(tenant), self.quota.most);
                let (usage, account) = tab.closed(grown.of(tenant), self.second);
                let used = residence.having_used(usage, account);
                used.close((kv, tenant), wrote, batch)
            })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_storage::{
        Barred, Command, FieldedState, Noted, Notes as _, Outcome, Version, WriteBatch,
    };
    use proptest::prelude::*;

    use super::super::strain::Burden;
    use super::super::{Credits, Stored, Tenancy};
    use super::{Grown, Meter, Prices, Quota, Residence, SPARE_USED, Tenant, UNIT_BYTES, units};
    use crate::rejection::Undone;
    use crate::view::Time;

    const SHOP: Tenant = Tenant::new(7);
    const GAME: Tenant = Tenant::new(8);
    const QUOTA: Quota = Quota::new(2, 3);

    fn put(kv: &mut FieldedState, batch: WriteBatch) {
        let version = Version::new(kv.version().get().strict_add(1));
        let _outcome = kv.apply(version, Command::Kv(batch)).unwrap();
    }

    /// A shard that `SHOP` and `GAME` share.
    fn shard() -> FieldedState {
        let opened = Residence::opened(Tenancy::default());
        let mut kv = FieldedState::default();
        let records = opened.put(SHOP, WriteBatch::new()).unwrap();
        let records = opened.put(GAME, records).unwrap();
        put(&mut kv, records);
        kv
    }

    fn total(kv: &FieldedState, tenant: Tenant) -> u64 {
        Residence::tenancy(kv, tenant)
            .unwrap()
            .unwrap()
            .usage()
            .total()
    }

    /// A write of a key of `tenant`.
    fn write(tenant: Tenant) -> Command {
        Command::Kv(WriteBatch::new().put(tenant.key(b"k"), "v"))
    }

    /// Which of `commands`, each a space and its bytes, a height in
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

    //= docs/shared-shards.md#limits
    //# A write costs one unit, and one more for each KiB.
    #[test]
    fn a_unit_is_a_command_and_each_whole_kib_of_it() {
        let cases = [(0, 1), (1023, 1), (1024, 2)];
        for (bytes, wanted) in cases {
            assert_eq!(units(bytes), wanted, "{bytes}");
        }
    }

    //= docs/shared-shards.md#limits
    //# one busy space does not hold up the others
    #[test]
    fn a_busy_space_leaves_another_its_share() {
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

    //= docs/shared-shards.md#limits
    //# Every space may use 100 units a second, and beyond that what is left of
    //# 1,000 units a second that all share.
    #[test]
    fn a_space_uses_what_the_page_says_unless_told_otherwise() {
        let kv = shard();
        let mut meter = Meter::new(&kv, 1, Quota::DEFAULT).unwrap();
        let mut takes = |tenant, most: usize| {
            let writes = (0..most).take_while(|_| meter.charge(&kv, &write(tenant), 0).is_ok());
            writes.count()
        };
        assert_eq!(takes(SHOP, 2000), 1100, "its own and all the others may");
        assert_eq!(takes(GAME, 2000), 100, "its own");
    }

    #[test]
    fn the_shard_tells_what_was_used_past_the_shares_in_the_last_minute() {
        let mut kv = shard();
        let last = |held: &FieldedState, second: u64| {
            let held = held.get(Burden::KEY).unwrap();
            let read = Burden::read(held.as_deref(), Time::new(second * 1_000_000_000));
            read.map(|said| {
                let strain = said.strain();
                (said.minute(), strain.units(), strain.most())
            })
        };
        assert_eq!(last(&kv, 59), None, "no whole minute yet");
        assert_eq!(last(&kv, 60), Some((0, 0, None)), "nothing used");
        // Two of each second are of its share.
        let writes = [(60, SHOP, 5), (61, SHOP, 5), (119, GAME, 3)];
        for (second, tenant, count) in writes {
            let taken = height(&mut kv, second, &vec![(tenant, 0); count]);
            assert_eq!(taken, vec![true; count]);
        }
        assert_eq!(last(&kv, 119), Some((0, 0, None)));
        let busy = Some((1, 7, Some((SHOP, 6))));
        assert_eq!([120, 179].map(|at| last(&kv, at)), [busy, busy]);
        assert_eq!(last(&kv, 180), Some((2, 0, None)));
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
    fn a_space_erased_in_the_height_gets_no_record_back() {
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
        Residence::tenancy(kv, tenant)
            .unwrap()
            .unwrap()
            .usage()
            .stored()
    }

    /// Records in `kv` that what the spaces hold has `grown` by the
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
    fn a_space_is_counted_the_bytes_it_holds_and_for_how_long() {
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

    //= docs/shared-shards.md#limits
    //# A full space can still read and delete.
    #[test]
    fn a_full_space_only_removes_until_it_made_room() {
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

    //= docs/shared-shards.md#where-spaces-go
    //# by half at 95%, and to nothing at 100%
    //= docs/shared-shards.md#where-spaces-go
    //# Writes stop for the largest spaces first.
    #[test]
    fn who_holds_the_most_stops_first_where_little_room_is_left() {
        // Each may hold 80 of 100 bytes, and half of that once 95 are held.
        let quota = QUOTA.holding(80).holding_in_all(100);
        for (held, wanted) in [
            ((79, 11), [true, true]),
            ((79, 16), [false, true]),
            ((40, 55), [false, false]),
            ((39, 56), [true, false]),
            ((99, 1), [false, false]),
        ] {
            let mut kv = shard();
            let keys = [(SHOP, held.0), (GAME, held.1)];
            hold(
                &mut kv,
                1,
                &keys.map(|(one, bytes)| (one.key(b"1"), (0, bytes))),
            );
            let taken = [SHOP, GAME].map(|one| {
                let mut meter = Meter::new(&kv, 2, quota).unwrap();
                let remove = Command::Kv(WriteBatch::new().delete(one.key(b"1")));
                meter.charge(&kv, &remove, 0).unwrap();
                meter.charge(&kv, &write(one), 0).is_ok()
            });
            assert_eq!(taken, wanted, "{held:?}");
        }
    }

    /// 7 credits a unit, one for each GiB held for a second, and a day of that
    /// kept: 86400 of 2^30 bytes, a credit for each 12428 or a part of them. A
    /// space itself counts as 2048.
    const PRICES: Prices = Prices::new(7, 1, 1);

    /// Says in `kv` that `paid` was paid for `SHOP` in all.
    fn pay(kv: &mut FieldedState, paid: u128) {
        let Some(Residence::Here { since, tenancy }) = Residence::of(kv, SHOP).unwrap() else {
            panic!("it is there");
        };
        let tenancy = tenancy
            .having_paid(Credits::new(paid), (PRICES, 0))
            .unwrap();
        let batch = Residence::Here { since, tenancy }.put(SHOP, WriteBatch::new());
        put(kv, batch.unwrap());
    }

    /// What `SHOP` was billed in all.
    fn cost(kv: &FieldedState) -> u128 {
        let tenancy = Residence::tenancy(kv, SHOP).unwrap().unwrap();
        tenancy.account().cost().get()
    }

    /// Has a height in `second` judge `commands`, each with its length, at
    /// `PRICES`, and what `SHOP` holds grow by `grown`: which it takes.
    fn priced(
        kv: &mut FieldedState,
        (second, commands): (u64, &[(Command, usize)]),
        grown: u64,
    ) -> Vec<Option<Outcome>> {
        let mut meter = Meter::new(
            kv,
            second,
            Quota::new(9, 9)
                .holding(2 << 30)
                .holding_in_all(4 << 30)
                .priced(PRICES),
        )
        .unwrap();
        let mut judged = Vec::new();
        for (command, bytes) in commands {
            judged.push(match meter.charge(kv, command, *bytes) {
                Ok(()) => None,
                Err(Undone::Refused(why)) => Some(why.outcome()),
                Err(Undone::Fault(fault)) => panic!("{fault}"),
            });
        }
        let mut notes = Grown::default();
        if judged.contains(&None) {
            notes.note(Noted::Took(&SHOP.key(b"1"), 0, grown));
        }
        let batch = meter.close(kv, &notes).unwrap();
        put(kv, batch);
        judged
    }

    //= docs/shared-shards.md#charge-for-it
    //# When what is left covers only `<days>` more of storing what is there,
    //# writes are refused.
    #[test]
    fn a_space_writes_for_what_was_paid_and_keeps_some() {
        let unpaid = || Some(Outcome::Aborted(Barred::Unpaid.into()));
        let remove = Command::Kv(WriteBatch::new().delete(SHOP.key(b"1")));
        let mut kv = shard();
        let one = |command: &Command, bytes| [(command.clone(), bytes)];
        let write = write(SHOP);
        assert_eq!(priced(&mut kv, (0, &one(&write, 1)), 0), [unpaid()]);
        // A unit, and a credit for the day that one byte would be held.
        pay(&mut kv, 7);
        assert_eq!(priced(&mut kv, (0, &one(&write, 1)), 0), [unpaid()]);
        pay(&mut kv, 8);
        assert_eq!(priced(&mut kv, (0, &one(&write, 1)), 10_379), [None]);
        assert_eq!(cost(&kv), 7);
        // With itself it holds 12427 bytes: one more is a second credit to keep.
        pay(&mut kv, 7 + 8);
        assert_eq!(priced(&mut kv, (0, &one(&write, 1)), 0), [unpaid()]);
        pay(&mut kv, 7 + 9);
        assert_eq!(priced(&mut kv, (0, &one(&write, 1)), 0), [None]);
        // What it keeps pays for making room, but for no more than there is.
        pay(&mut kv, 2 * 7 + 7);
        let both = [(write, 1), (remove.clone(), 1), (remove, 1)];
        let judged = priced(&mut kv, (0, &both), 0);
        assert_eq!(judged, [unpaid(), None, unpaid()]);
        assert_eq!(cost(&kv), 3 * 7);
    }

    #[test]
    fn the_commands_of_a_height_count_what_the_others_bring() {
        let mut kv = shard();
        // A third would do with this if it kept as little as the first.
        pay(&mut kv, 3 * 7 + 4);
        // Each keeps a credit more, as all of their bytes may come.
        let commands = [(write(SHOP), 1023), (write(SHOP), 1023)];
        let mut meter = Meter::new(&kv, 1, Quota::new(9, 9).priced(Prices::new(7, 11, 1))).unwrap();
        let taken = commands.map(|(command, bytes)| meter.charge(&kv, &command, bytes).is_ok());
        assert_eq!(taken, [true, true]);
        assert!(meter.charge(&kv, &write(SHOP), 1023).is_err());
    }

    #[test]
    fn a_space_is_billed_for_what_it_held_when_it_writes() {
        let mut kv = shard();
        pay(&mut kv, 1 << 40);
        let write = [(write(SHOP), 0), (write(SHOP), 0)];
        assert_eq!(
            priced(&mut kv, (10, &write), (1 << 30) - 2048),
            [None, None]
        );
        assert_eq!(cost(&kv), 2 * 7 + 1, "only itself before");
        assert_eq!(priced(&mut kv, (15, &write), 0), [None, None]);
        assert_eq!(cost(&kv), 4 * 7 + 1 + 5, "five seconds, once");
        assert_eq!(priced(&mut kv, (15, &write[..1]), 0), [None]);
        assert_eq!(cost(&kv), 5 * 7 + 1 + 5, "for no second twice");
    }

    #[test]
    fn what_is_refused_costs_nothing() {
        let mut kv = shard();
        pay(&mut kv, 1000);
        let spent = Some(Outcome::Aborted(Barred::Spent.into()));
        let long = [(write(SHOP), 18 * UNIT_BYTES)];
        assert_eq!(priced(&mut kv, (1, &long), 0), [spent]);
        assert_eq!(cost(&kv), 0);
    }

    #[test]
    fn what_was_paid_while_a_height_ran_stays_paid() {
        let mut kv = shard();
        pay(&mut kv, 100);
        let mut meter = Meter::new(&kv, 0, QUOTA.priced(PRICES)).unwrap();
        meter.charge(&kv, &write(SHOP), 0).unwrap();
        pay(&mut kv, 200);
        let batch = meter.close(&kv, &Grown::default()).unwrap();
        put(&mut kv, batch);
        let tenancy = Residence::tenancy(&kv, SHOP).unwrap().unwrap();
        assert_eq!(tenancy.account().left(), Credits::new(193));
    }

    #[test]
    fn what_is_the_shards_own_is_held_by_no_space() {
        let mut kv = shard();
        let keys = [SHOP.record(), SHOP.fence(), b"plain".to_vec()].map(|key| (key, (0, 9)));
        hold(&mut kv, 1, &keys);
        assert_eq!(stored(&kv, SHOP).bytes(), 0);
    }

    #[test]
    fn what_a_space_uses_leaves_what_it_holds_as_it_is() {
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
    fn a_command_of_no_space_counts_for_nothing() {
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
        /// taken, and each space gets its share.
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
