//! What a space that shares a shard paid ahead, and what became of it.
//!
//! A shard may have [`Prices`]. What a space uses there and holds then
//! comes out of what was paid for it before, in [`Credits`]. The shard bills
//! a space when it writes: for the command, and for what it held since it
//! was last billed. So one that is idle costs the shard no work.
//!
//! A space keeps enough aside to hold what it holds for a while longer.
//! What would leave less than that is refused, unless it only removes: so
//! whoever stops paying can still read all of it, and take it elsewhere,
//! before the shard is no longer paid to hold it.
//!
//! One principal, the cashier, says how much was paid: not by how much more,
//! but how much in all ([`Deposit`]). Saying it twice so pays once, and it
//! may be said again by whoever did not hear whether it arrived.

use std::fmt;
use std::io::{self, Write};
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::Principal;

use super::{Stored, Tenant};

/// The bytes that [`Prices::new`] tells the price of.
const GIB: u128 = 1 << 30;

/// The seconds of a day.
const DAY: u64 = 24 * 60 * 60;

/// The seconds of so many days.
fn seconds(days: u16) -> u64 {
    u64::from(days).saturating_mul(DAY)
}

/// What a [`Deposit`] starts with. No command of the key-value model does.
const PAY: &[u8] = b"pay";

/// An amount of what a shard is paid in. What one is worth is for whoever
/// sells them to say: a trillionth of a dollar leaves room for the price of
/// a byte.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Credits(u128);

impl Credits {
    /// So many.
    #[must_use]
    pub const fn new(count: u128) -> Self {
        Self(count)
    }

    /// How many.
    #[must_use]
    pub const fn get(self) -> u128 {
        self.0
    }

    /// These and `more`.
    const fn plus(self, more: Self) -> Self {
        Self(self.0.saturating_add(more.0))
    }

    /// What is left of these after `fewer`.
    pub(super) const fn minus(self, fewer: Self) -> Self {
        Self(self.0.saturating_sub(fewer.0))
    }

    /// Writes how many, `u128`.
    fn encode(self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.0.to_le_bytes())
    }

    /// Reads what [`Credits::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        reader.read().map(Self)
    }
}

impl fmt::Display for Credits {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl FromStr for Credits {
    type Err = std::num::ParseIntError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.parse().map(Self)
    }
}

/// What a space pays for what it uses of a shard, and holds there.
///
/// The shards that one directory places spaces on are to have the same:
/// what a space held since it was last billed is billed by the shard it
/// next writes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Prices {
    unit: u64,
    held: u64,
    days: u16,
}

impl Prices {
    /// The bytes that a space itself counts as, next to those it holds:
    /// its record and its fence on its shard, and its entry, its name and its
    /// errand in the directory, with their share of the trees over them. So one
    /// that holds nothing pays too, and does not keep its name for nothing.
    pub const FRAME: u64 = 2 << 10;

    /// `unit` credits for each unit it uses, as a [`Quota`](super::Quota)
    /// counts them, and `held` for each GiB it holds for a second. It keeps
    /// aside what it pays to hold for `days` what it holds, itself included
    /// ([`Prices::FRAME`]).
    #[must_use]
    pub const fn new(unit: u64, held: u64, days: u16) -> Self {
        Self { unit, held, days }
    }

    /// The price of `count` units.
    pub(super) fn units(self, count: u64) -> Credits {
        Credits(u128::from(self.unit).saturating_mul(count.into()))
    }

    /// What a second costs one that holds `bytes`, itself included, in parts of
    /// a credit: as many as a GiB has bytes make one.
    fn each(self, bytes: u64) -> u128 {
        u128::from(bytes.saturating_add(Self::FRAME)).saturating_mul(self.held.into())
    }

    /// The price of holding `bytes` for so many `seconds`.
    fn holding(self, bytes: u64, seconds: u64) -> Credits {
        Credits(
            self.each(bytes)
                .saturating_mul(seconds.into())
                .div_ceil(GIB),
        )
    }

    /// What one that holds `bytes` keeps aside.
    #[must_use]
    pub fn reserve(self, bytes: u64) -> Credits {
        self.holding(bytes, seconds(self.days))
    }

    /// For how many seconds `spare` pays to hold `bytes`; `None` when that
    /// costs nothing.
    pub(super) fn lasts(self, spare: Credits, bytes: u64) -> Option<u64> {
        let each = self.each(bytes);
        let seconds = spare.0.saturating_mul(GIB).checked_div(each)?;
        Some(u64::try_from(seconds).unwrap_or(u64::MAX))
    }
}

/// How the spaces of a shard pay for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Till {
    cashier: Principal,
    prices: Prices,
    grace: Option<u16>,
}

impl Till {
    /// At `prices`, where `cashier` alone says how much was paid.
    #[must_use]
    pub const fn new(cashier: Principal, prices: Prices) -> Self {
        Self {
            cashier,
            prices,
            grace: None,
        }
    }

    /// The same, where one that holds what nobody pays for is erased, once it
    /// does for `days` after the shard wrote that down
    /// ([`Standing`](super::Standing)). Without, none ever is.
    #[must_use]
    pub const fn erasing_after(self, days: u16) -> Self {
        Self {
            grace: Some(days),
            ..self
        }
    }

    /// For how many seconds one may owe before it is erased; `None` when that
    /// is for ever.
    #[must_use]
    pub fn grace(self) -> Option<u64> {
        self.grace.map(seconds)
    }

    /// Who says how much was paid.
    #[must_use]
    pub const fn cashier(self) -> Principal {
        self.cashier
    }

    /// What it costs.
    #[must_use]
    pub const fn prices(self) -> Prices {
        self.prices
    }
}

/// What was ever paid for a space, and what it ever cost.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Account {
    paid: Credits,
    cost: Credits,
}

impl Account {
    /// What was paid in all.
    #[must_use]
    pub const fn paid(self) -> Credits {
        self.paid
    }

    /// What it was billed in all, when it last wrote.
    #[must_use]
    pub const fn cost(self) -> Credits {
        self.cost
    }

    /// What was left then.
    #[must_use]
    pub const fn left(self) -> Credits {
        self.paid.minus(self.cost)
    }

    /// The same, once `paid` was paid in all; `None` if that much was before.
    pub(super) fn having_paid(self, paid: Credits) -> Option<Self> {
        (paid > self.paid).then_some(Self { paid, ..self })
    }

    /// The same, billed as `other` is.
    pub(super) const fn billed_as(self, other: Self) -> Self {
        Self {
            cost: other.cost,
            ..self
        }
    }

    /// The same, billed `price` more.
    pub(super) const fn billed(self, price: Credits) -> Self {
        Self {
            cost: self.cost.plus(price),
            ..self
        }
    }

    /// The same, billed at `prices` for what it holds by `stored`, since that
    /// was last counted and until `second`.
    pub(super) fn held(self, prices: Prices, stored: Stored, second: u64) -> Self {
        self.billed(prices.holding(stored.bytes(), stored.since(second)))
    }

    /// The same, billed `price` for one more command, if that leaves what it
    /// is to `keep`.
    pub(super) fn charged(self, price: Credits, keep: Credits) -> Option<Self> {
        (self.left() >= price.plus(keep)).then_some(self.billed(price))
    }

    /// Writes what was paid, then what it cost.
    pub(super) fn encode(self, out: &mut dyn Write) -> io::Result<()> {
        self.paid.encode(out)?;
        self.cost.encode(out)
    }

    /// Reads what [`Account::encode`] wrote.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            paid: Credits::decode(reader)?,
            cost: Credits::decode(reader)?,
        })
    }
}

/// How much was paid for a space, in all, since it was opened: what the
/// cashier of its shard signs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Deposit {
    tenant: Tenant,
    paid: Credits,
}

impl Deposit {
    /// That `paid` was paid for `tenant` in all.
    #[must_use]
    pub const fn new(tenant: Tenant, paid: Credits) -> Self {
        Self { tenant, paid }
    }

    /// The space.
    pub(super) const fn tenant(self) -> Tenant {
        self.tenant
    }

    /// What was paid.
    pub(super) const fn paid(self) -> Credits {
        self.paid
    }

    /// The command that says so: `pay`, then the space's number, `u64`,
    /// and what was paid, `u128`.
    #[must_use]
    pub fn to_bytes(self) -> Vec<u8> {
        let (tenant, paid) = (self.tenant.get().to_le_bytes(), self.paid.0.to_le_bytes());
        [PAY, &tenant, &paid].concat()
    }

    /// The deposit `command` is, if it is one.
    pub(super) fn from_bytes(command: &[u8]) -> Option<Self> {
        let mut reader = Reader::new(command.strip_prefix(PAY)?);
        let tenant = Tenant::new(reader.read().ok()?);
        let paid = Credits::decode(&mut reader).ok()?;
        reader.finish().ok()?;
        Some(Self { tenant, paid })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_codec::Reader;
    use proptest::prelude::*;

    use super::super::usage::Growth;
    use super::super::{Tenancy, Usage};
    use super::{Account, Credits, DAY, Deposit, PAY, Prices, Tenant};

    /// 5 credits a unit, 3 for a GiB each second, and two days kept.
    const PRICES: Prices = Prices::new(5, 3, 2);
    /// What one holds that counts as a GiB, itself included.
    const GIB: u64 = (1 << 30) - Prices::FRAME;

    fn credits(count: u128) -> Credits {
        Credits::new(count)
    }

    /// What one holds that took `bytes` in at second 10.
    fn holding(bytes: u64) -> Usage {
        Usage::default().grown(Growth::new(bytes, 0), 10)
    }

    /// One for which `paid` was paid, and that holds `bytes` since second 10.
    fn tenancy(paid: u128, bytes: u64) -> Tenancy {
        let tenancy = Tenancy::default().having_used(holding(bytes), Account::default());
        tenancy.having_paid(credits(paid), (PRICES, 10)).unwrap()
    }

    #[test]
    fn a_part_of_a_credit_is_a_whole_one() {
        assert_eq!(PRICES.units(4), credits(20));
        for (bytes, price) in [(0, 1), (1, 1), (GIB, 3), (GIB + 1, 4)] {
            assert_eq!(PRICES.holding(bytes, 1), credits(price), "{bytes}");
        }
        assert_eq!(PRICES.holding(GIB, 0), credits(0), "for no time");
        assert_eq!(PRICES.holding(GIB, 5), credits(15));
    }

    #[test]
    fn what_is_kept_holds_the_bytes_for_the_days() {
        // 3 * 2 days of 2 KiB, of the 2^19 that make a GiB.
        assert_eq!(PRICES.reserve(0), credits(1));
        assert_eq!(PRICES.reserve(GIB), credits(3 * 2 * 86_400));
    }

    #[test]
    fn a_space_has_less_left_the_longer_it_holds() {
        let tenancy = tenancy(3 * 2 * 86_400 + 30, GIB);
        assert_eq!(tenancy.left(PRICES, 10), credits(3 * 2 * 86_400 + 30));
        assert_eq!(tenancy.left(PRICES, 14), credits(3 * 2 * 86_400 + 18));
        assert_eq!(tenancy.left(PRICES, u64::MAX), credits(0), "and no less");
        let lasts = |second| tenancy.lasts(PRICES, second);
        assert_eq!(lasts(10), Some(Duration::from_secs(10)));
        assert_eq!(lasts(14), Some(Duration::from_secs(6)));
        assert_eq!(lasts(30), Some(Duration::ZERO));
    }

    #[test]
    fn one_that_holds_nothing_pays_for_itself() {
        let empty = tenancy(3, 0);
        // It keeps one aside, and the others pay for 2 * 2^19 thirds of a second.
        let lasts = Duration::from_secs(349_525);
        assert_eq!(empty.lasts(PRICES, 10), Some(lasts));
        assert_eq!(empty.left(PRICES, 11), credits(2));
        let free = Prices::new(5, 0, 2);
        assert_eq!(tenancy(1, GIB).lasts(free, 99), None);
    }

    #[test]
    fn an_account_pays_for_no_more_than_leaves_what_it_keeps() {
        let account = Account::default().having_paid(credits(10)).unwrap();
        assert_eq!(account.charged(credits(4), credits(7)), None);
        let charged = account.charged(credits(4), credits(6)).unwrap();
        assert_eq!((charged.cost(), charged.left()), (credits(4), credits(6)));
        assert_eq!(charged.paid(), credits(10));
    }

    //= docs/shared-shards.md#charge-for-it
    //# telling it twice does not count twice
    #[test]
    fn paying_as_much_again_pays_nothing() {
        let account = Account::default().having_paid(credits(10)).unwrap();
        for paid in [0, 9, 10] {
            assert_eq!(account.having_paid(credits(paid)), None, "{paid}");
        }
        let more = account.having_paid(credits(11)).unwrap();
        assert_eq!(more.paid(), credits(11), "in all");
    }

    #[test]
    fn what_was_held_past_the_last_credit_is_paid_first() {
        let account = Account::default().having_paid(credits(2)).unwrap();
        let stored = holding(GIB).stored();
        let after = account.held(PRICES, stored, 13);
        assert_eq!((after.left(), after.cost()), (credits(0), credits(9)));
        let paid = after.having_paid(credits(10)).unwrap();
        assert_eq!(paid.left(), credits(1));
    }

    #[test]
    fn one_brought_back_was_billed_for_what_it_held_until_then() {
        let before = tenancy(3 * 2 * 86_400 + 30, GIB);
        let past = holding(1).stored();
        let after = before.clone().holding(past, Some(PRICES), 14);
        let stored = after.usage().stored();
        assert_eq!((stored.bytes(), stored.since(15)), (1, 1));
        assert_eq!(stored.held(14), u128::from(GIB) * 4);
        assert_eq!(after.left(PRICES, 14), before.left(PRICES, 14));
        assert_eq!(after.left(PRICES, 15), credits(3 * 2 * 86_400 + 17));
        let free = before.clone().holding(past, None, 14);
        assert_eq!(free.left(PRICES, 14), credits(3 * 2 * 86_400 + 30));
    }

    #[test]
    fn nothing_else_is_a_deposit() {
        let deposit = Deposit::new(Tenant::new(7), credits(9)).to_bytes();
        let long = [deposit.as_slice(), &[0]].concat();
        let short = &deposit[..deposit.len() - 1];
        for bytes in [b"".as_slice(), PAY, short, &long, &deposit[1..]] {
            assert_eq!(Deposit::from_bytes(bytes), None, "{bytes:?}");
        }
    }

    proptest! {
        #[test]
        fn deposits_and_accounts_read_back(number: u64, paid: u128, cost: u128) {
            let deposit = Deposit::new(Tenant::new(number), credits(paid));
            prop_assert_eq!(Deposit::from_bytes(&deposit.to_bytes()), Some(deposit));
            prop_assert_eq!(paid.to_string().parse(), Ok(credits(paid)));
            prop_assert_eq!(credits(paid).to_string(), paid.to_string());
            let account = Account { paid: credits(paid), cost: credits(cost) };
            let mut bytes = Vec::new();
            account.encode(&mut bytes).unwrap();
            let read = Account::decode(&mut Reader::new(&bytes));
            prop_assert!(matches!(read, Ok(read) if read == account));
        }

        /// What a space keeps is enough to hold its bytes for the days,
        /// however long they are not billed.
        #[test]
        fn what_is_kept_is_enough(bytes in 0..1_u64 << 50, held: u64, days: u16) {
            let prices = Prices::new(1, held, days);
            let kept = prices.reserve(bytes);
            if let Some(account) = Account::default().having_paid(kept) {
                let last = u64::from(days).saturating_mul(DAY).saturating_add(10);
                let then = account.held(prices, holding(bytes).stored(), last);
                prop_assert_eq!(then.cost(), kept);
            }
        }
    }
}
