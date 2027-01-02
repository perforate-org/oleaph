//! What becomes of a space that holds what nobody pays for.
//!
//! Its shard does nothing by itself: whoever likes has it see to one, by a
//! command that says no more than which ([`Overdue`]), and the shard goes by its
//! own records and its own clock. The first time, it writes down that the
//! space owes, which its owner can read. Once it does for as long after
//! that as the [`Till`] says, it has [ended](Standing::Ended). What is paid
//! before then, if it is enough, has it start from the beginning.
//!
//! One that ended takes no more pay and no writes, and that never changes. So
//! the directory may have it erased on a proof of it, however old: nothing
//! that was paid for is.

use std::ops::Bound;

use oleaph_codec::Reader;
use oleaph_storage::{
    Command, Deadline, End, FieldedState, Limit, Order, Span, Window, WriteBatch,
};

use super::tenant::{SPARE_USED, Tenant};
use super::{Disallowed, Residence, Roll, Standing, Till, second_of};
use crate::rejection::{Faulty as _, Undone};

/// What a [`Overdue`] starts with. No command of the key-value model does.
const DUE: &[u8] = b"due";

/// Has a shard see to it that a space there holds what nobody pays for:
/// anyone's to send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Overdue(Tenant);

impl Overdue {
    /// That `tenant` does.
    #[must_use]
    pub const fn new(tenant: Tenant) -> Self {
        Self(tenant)
    }

    /// The command that says so: `due`, then the space's number, `u64`.
    #[must_use]
    pub fn to_bytes(self) -> Vec<u8> {
        [DUE, &self.0.get().to_le_bytes()].concat()
    }

    /// The one `command` is, if it is one.
    pub(super) fn from_bytes(command: &[u8]) -> Option<Self> {
        let mut reader = Reader::new(command.strip_prefix(DUE)?);
        let tenant = Tenant::new(reader.read().ok()?);
        reader.finish().ok()?;
        Some(Self(tenant))
    }

    /// What it does to `kv` at `now`, where spaces pay at `till`.
    pub(super) fn read(
        self,
        kv: &FieldedState,
        till: Till,
        now: Deadline,
    ) -> Result<Command, Undone<Disallowed>> {
        let tenant = self.0;
        let nothing = || Disallowed::new(format_args!("{tenant} is not due"));
        let residence = Residence::of(kv, tenant)?.ok_or_else(nothing)?;
        let tenancy = residence.there().ok_or_else(nothing)?.clone();
        let standing = tenancy.falls(till, second_of(now)).ok_or_else(nothing)?;
        let tenancy = tenancy.standing_as(standing);
        let batch = residence.keeping(tenancy).put(tenant, WriteBatch::new())?;
        Ok(Command::Kv(if standing == Standing::Ended {
            Roll::ENDED.with(kv, tenant, batch)?
        } else {
            batch
        }))
    }
}

/// Which spaces of the shard whose state is `kv` a [`Overdue`] changes at
/// `now`, where they pay at `till`: of `most` of them at most, others each
/// `turn`, so that one turn costs no more on a shard that has many.
///
/// # Errors
///
/// When `kv` cannot be read, or a record does not read.
pub(super) fn overdue(
    kv: &FieldedState,
    (till, now): (Till, Deadline),
    (turn, most): (u64, u32),
) -> Result<Vec<Tenant>, Undone<Disallowed>> {
    let mut found = Vec::new();
    let (Some(first), Some(last)) = (next(kv, 0)?, last(kv)?) else {
        return Ok(found);
    };
    // Each turn looks at the numbers after those of the turn before, and
    // begins anew past the last.
    let numbers = last.get().saturating_sub(first.get()).saturating_add(1);
    let begins = turn.wrapping_mul(most.into()).checked_rem(numbers);
    let mut from = first.get().saturating_add(begins.unwrap_or(0));
    for _ in 0..most {
        let Some(tenant) = next(kv, from)? else {
            break;
        };
        let tenancy = Residence::tenancy(kv, tenant)?;
        if tenancy.is_some_and(|tenancy| tenancy.falls(till, second_of(now)).is_some()) {
            found.push(tenant);
        }
        from = tenant.get().saturating_add(1);
    }
    Ok(found)
}

/// The first space `kv` holds anything of, from `number` on.
fn next(kv: &FieldedState, number: u64) -> Result<Option<Tenant>, Undone<Disallowed>> {
    let first = Tenant::new(number).record();
    let mut held = kv.range(Bound::Included(&first), Bound::Excluded(SPARE_USED));
    let entry = held.next().transpose().faulty()?;
    Ok(entry.and_then(|(key, _)| Tenant::whose(&key)))
}

/// The last space `kv` holds anything of.
fn last(kv: &FieldedState) -> Result<Option<Tenant>, Undone<Disallowed>> {
    // No shard gets as far as the numbers that lie past its own keys.
    let all = Span::new(Tenant::new(0).record(), End::Before(SPARE_USED.to_vec()));
    let Some(all) = all else {
        return Ok(None);
    };
    let window = Window::new(all, Order::Descending, Limit::entries(1));
    let entry = kv.latest().window(&window).next().transpose().faulty()?;
    Ok(entry.and_then(|(key, _)| Tenant::whose(&key)))
}

#[cfg(test)]
mod tests {
    use crate::replica::Payload;
    use oleaph_crypto::Principal;
    use oleaph_levels::Level;
    use oleaph_shard::ShardId;
    use oleaph_storage::{Barred, Command, Deadline, FieldedState, Outcome, Version, WriteBatch};
    use proptest::prelude::*;

    use super::super::usage::Growth;
    use super::super::{Account, Credits, Deposit, Errand, Move, Prices, Shared, Tenancy, Usage};
    use super::{Overdue, Residence, Roll, Standing, Tenant, Till};
    use crate::rejection::Undone;
    use crate::replica::{Rules as _, Sight};

    const SHOP: Tenant = Tenant::new(7);
    /// What one holds that counts as a GiB, itself included.
    const GIB: u64 = (1 << 30) - Prices::FRAME;
    const DAY: u64 = 24 * 60 * 60;

    fn principal(name: &str) -> Principal {
        Principal::from_bytes(name.as_bytes()).unwrap()
    }

    /// Where a GiB costs a credit a second, which cat says is paid.
    fn till() -> Till {
        Till::new(principal("cat"), Prices::new(1, 1, 1))
    }

    /// The rules of a shard where one ends two days after it is said to owe.
    fn rules() -> Shared {
        Shared::new(ShardId::new(2)).paid_at(till().erasing_after(2))
    }

    /// A moment in `second`.
    fn at(second: u64) -> Deadline {
        Deadline::from_millis(second.strict_mul(1000).strict_add(999))
    }

    /// Of one that ann writes to, which holds a GiB since second 10, and for
    /// which `paid` was paid.
    fn holding(paid: u128) -> Tenancy {
        let usage = Usage::default().grown(Growth::new(GIB, 0), 10);
        let tenancy = Tenancy::new([principal("ann")]).having_used(usage, Account::default());
        let prices = (till().prices(), 10);
        let paid = tenancy.clone().having_paid(Credits::new(paid), prices);
        paid.unwrap_or(tenancy)
    }

    fn apply(kv: &mut FieldedState, command: Command) {
        let version = Version::new(kv.version().get().strict_add(1));
        let _outcome = kv.apply(version, command).unwrap();
    }

    /// A shard that `tenants` share.
    fn shard(tenants: impl IntoIterator<Item = (Tenant, Tenancy)>) -> FieldedState {
        let mut kv = FieldedState::default();
        for (tenant, tenancy) in tenants {
            let batch = Residence::opened(tenancy).put(tenant, WriteBatch::new());
            apply(&mut kv, Command::Kv(batch.unwrap().put(tenant.fence(), "")));
        }
        kv
    }

    /// Has `kv` take `command`, which `sender` signed, in `second`, or says
    /// why it does not.
    fn take(
        kv: &mut FieldedState,
        (rules, sender, second): (Shared, &str, u64),
        command: &[u8],
    ) -> Option<(String, Outcome)> {
        match rules.read(
            kv,
            (principal(sender), at(second)),
            Payload::new(Level::FIRST, command),
        ) {
            Ok(command) => {
                apply(kv, command);
                None
            }
            Err(Undone::Refused(why)) => Some((why.to_string(), why.outcome())),
            Err(Undone::Fault(fault)) => panic!("{fault}"),
        }
    }

    /// Whether `kv` sees to it in `second` that `SHOP` owes, and how that
    /// stands after.
    fn due(kv: &mut FieldedState, second: u64) -> (bool, Standing) {
        let command = Overdue::new(SHOP).to_bytes();
        let found = rules().overdue(kv, at(second), (0, 9)).unwrap();
        let taken = take(kv, (rules(), "eve", second), &command).is_none();
        assert_eq!(found, if taken { vec![SHOP] } else { vec![] }, "is found");
        let tenancy = Residence::tenancy(kv, SHOP).unwrap().unwrap();
        (taken, tenancy.standing())
    }

    fn pay(kv: &mut FieldedState, second: u64, paid: u128) -> Option<(String, Outcome)> {
        let deposit = Deposit::new(SHOP, Credits::new(paid)).to_bytes();
        take(kv, (rules(), "cat", second), &deposit)
    }

    //= docs/shared-shards.md#charge-for-it
    //# that many days after the balance reached zero, the nodes delete it
    #[test]
    fn one_that_nobody_pays_for_owes_and_ends_when_it_did_for_long_enough() {
        let mut kv = shard([(SHOP, holding(5))]);
        assert_eq!(due(&mut kv, 14), (false, Standing::Good), "a credit left");
        // However late anyone looks, it is told first.
        let late = 9 * DAY;
        let owing = Standing::Owing(late);
        assert_eq!(due(&mut kv, late), (true, owing));
        assert_eq!(due(&mut kv, late), (false, owing), "told once");
        assert_eq!(due(&mut kv, late + 2 * DAY - 1), (false, owing));
        assert_eq!(Roll::ENDED.of(&kv).unwrap(), [].into(), "not yet");
        let over = late + 2 * DAY;
        assert_eq!(due(&mut kv, over), (true, Standing::Ended));
        assert_eq!(Roll::ENDED.of(&kv).unwrap(), [SHOP].into());
        assert_eq!(due(&mut kv, over + DAY), (false, Standing::Ended));
    }

    #[test]
    fn one_owes_from_the_second_its_last_credit_is_used() {
        let mut kv = shard([(SHOP, holding(5))]);
        assert_eq!(due(&mut kv, 15), (true, Standing::Owing(15)));
    }

    //= docs/shared-shards.md#charge-for-it
    //# Paying for what is stored stops the deletion, until it has begun.
    #[test]
    fn what_is_paid_in_time_is_a_new_start() {
        let mut kv = shard([(SHOP, holding(5))]);
        let _owes = due(&mut kv, 20);
        // Ten seconds were not paid for by then.
        assert_eq!(pay(&mut kv, 25, 15), None);
        assert_eq!(due(&mut kv, 25), (false, Standing::Owing(20)), "too little");
        assert_eq!(pay(&mut kv, 25, 17), None);
        assert_eq!(due(&mut kv, 25), (false, Standing::Good));
        let later = 20 + 2 * DAY;
        assert_eq!(due(&mut kv, later), (true, Standing::Owing(later)), "anew");
    }

    //= docs/shared-shards.md#charge-for-it
    //# Paying for what is stored stops the deletion, until it has begun.
    #[test]
    fn one_that_ended_takes_neither_pay_nor_writes() {
        let ended = holding(5).standing_as(Standing::Ended);
        let mut kv = shard([(SHOP, ended)]);
        let write = Command::Kv(WriteBatch::new().put(SHOP.key(b"a"), "v"));
        let write = write.encode().unwrap().payload().to_vec();
        let written = take(&mut kv, (rules(), "ann", 11), &write);
        for refused in [pay(&mut kv, 11, 1 << 60), written] {
            let (why, outcome) = refused.unwrap();
            assert!(why.contains("t7 was not paid for"), "{why}");
            assert_eq!(outcome, Outcome::Aborted(Barred::Unpaid.into()));
        }
        assert!(kv.get(&SHOP.key(b"a")).unwrap().is_none());
    }

    //= docs/shared-shards.md#charge-for-it
    //# Each space counts as 2 KiB even when empty.
    #[test]
    fn one_that_holds_nothing_owes_for_itself() {
        let opened = Tenancy::default().opened(10);
        let mut kv = shard([(SHOP, opened.clone())]);
        assert_eq!(due(&mut kv, 10), (true, Standing::Owing(10)), "unpaid");
        let over = 10 + 2 * DAY;
        assert_eq!(due(&mut kv, over), (true, Standing::Ended));

        // A part of a credit used is a whole one.
        let mut paid = shard([(SHOP, opened)]);
        assert_eq!(pay(&mut paid, 10, 1), None);
        assert_eq!(due(&mut paid, 10), (false, Standing::Good));
        assert_eq!(due(&mut paid, 11), (true, Standing::Owing(11)), "none left");
    }

    //= docs/shared-shards.md#charge-for-it
    //# A space that stopped paying stays, unless the line ends with one more
    //# number
    #[test]
    fn one_that_pays_nothing_for_what_it_holds_owes_nothing() {
        let free = Till::new(principal("cat"), Prices::new(1, 0, 1)).erasing_after(0);
        let command = Overdue::new(SHOP).to_bytes();
        let nobody = Shared::new(ShardId::new(2));
        // Where none is ever erased, none is said to owe either.
        for rules in [nobody.paid_at(free), nobody.paid_at(till()), nobody] {
            let mut kv = shard([(SHOP, holding(0))]);
            let found = rules.overdue(&kv, at(9 * DAY), (0, 9)).unwrap();
            assert_eq!(found, [], "{rules:?}");
            assert!(take(&mut kv, (rules, "eve", 9 * DAY), &command).is_some());
        }
    }

    #[test]
    fn one_that_is_given_or_not_there_is_not_due() {
        let to = Move::new(1, ShardId::new(3));
        let given = Residence::Given(to, holding(0)).put(SHOP, WriteBatch::new());
        let mut kv = FieldedState::default();
        let command = Overdue::new(SHOP).to_bytes();
        for batch in [WriteBatch::new(), given.unwrap()] {
            apply(&mut kv, Command::Kv(batch));
            let (why, _) = take(&mut kv, (rules(), "eve", DAY), &command).unwrap();
            assert_eq!(why, "t7 is not due");
            assert_eq!(rules().overdue(&kv, at(DAY), (0, 9)).unwrap(), []);
        }
    }

    #[test]
    fn one_that_is_erased_is_listed_no_more() {
        let mut kv = shard([(SHOP, holding(0))]);
        let _owes = due(&mut kv, 20);
        assert_eq!(due(&mut kv, 20 + 2 * DAY), (true, Standing::Ended));
        let erased = Errand::Erase(SHOP).step(&kv).unwrap();
        apply(&mut kv, erased);
        assert_eq!(Errand::ran(&kv).unwrap(), 1, "in one step");
        assert_eq!(kv.get(Roll::ENDED.key()).unwrap(), None);
    }

    #[test]
    fn each_turn_looks_at_others_until_all_were() {
        let numbers = [3, 4, 9, 10, 11, 20];
        let mut kv = shard(numbers.map(|number| (Tenant::new(number), holding(0))));
        // The shard's own lists are no space.
        apply(
            &mut kv,
            Command::Kv(WriteBatch::new().put(Roll::ENDED.key(), "")),
        );
        let found = |turn, most| {
            let found = rules().overdue(&kv, at(20), (turn, most)).unwrap();
            found.into_iter().map(Tenant::get).collect::<Vec<_>>()
        };
        assert_eq!(found(0, 9), numbers, "all at once");
        // Of the eighteen numbers from 3 on, those from 3, 11 and 19 on.
        assert_eq!(found(0, 4), [3, 4, 9, 10]);
        assert_eq!(found(2, 4), [11, 20]);
        assert_eq!(found(4, 4), [20]);
        assert_eq!(found(5, 4), [9, 10, 11, 20], "and from 5, past the last");
        assert_eq!(found(u64::MAX, 1).len(), 1);
        assert_eq!(found(0, 0), [0; 0]);
    }

    #[test]
    fn a_shard_reads_who_owes_by_all_it_holds() {
        let due = Overdue::new(SHOP).to_bytes();
        assert_eq!(rules().sight(&due), Sight::Whole);
        assert_eq!(rules().sight(&due[1..]), Sight::Apart);
    }

    proptest! {
        #[test]
        fn an_ask_reads_back_and_nothing_else_does(number: u64, cut in 0_usize..11) {
            let overdue = Overdue::new(Tenant::new(number));
            let mut bytes = overdue.to_bytes();
            prop_assert_eq!(Overdue::from_bytes(&bytes), Some(overdue));
            prop_assert_eq!(Overdue::from_bytes(&bytes[..cut]), None);
            bytes.push(0);
            prop_assert_eq!(Overdue::from_bytes(&bytes), None);
        }
    }
}
