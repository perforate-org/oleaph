//! Tests of the timers that the apps of the spaces that share a shard set.

use std::sync::Arc;

use oleaph_shard::Applied;
use oleaph_storage::{
    Abort, Barred, Command, Deadline, Install, Installed, Outcome, Span, Window, WriteBatch,
};

use super::{
    Credits, GAME, Grounds, Ledger, Prices, Quota, Residence, SHOP, Settled, ShardId, Shared,
    Tenancy, Tenant, Till, UNIT, both, bytes, called, done, giver, holding, install, kept_by,
    landed, me, proof, ran, settled, shown, told, within,
};
use crate::fixture::{Tick, committee, vouchers};
use crate::order::Order;
use crate::replica::rules::fixture::{DRAWS, seated, shop, with_value as valued};
use crate::replica::rules::shared::{Deposit, Errand, Overdue};
use crate::view::Time;

/// Has the shop of `tenant` set a timer that is due at `millis`.
fn later(tenant: Tenant, millis: u64) -> Command {
    called(tenant, "later", &millis.to_string())
}

/// How often the timers of the shop of `tenant` fired.
fn fired(ledger: &Ledger, tenant: Tenant) -> usize {
    kept_by(ledger, tenant, b"count").map_or(0, |count| count.len())
}

/// When the next of `ledger` is due, in milliseconds.
fn next(ledger: &Ledger) -> Option<u64> {
    ledger.errand(&committee()).map(Deadline::millis)
}

/// How many timers `ledger` keeps for `tenant`.
fn set(ledger: &Ledger, tenant: Tenant) -> usize {
    let timers = ledger.kv().timers(&tenant.prefix(), usize::MAX);
    timers.unwrap().len()
}

/// A height in `second` that holds no command.
fn empty(ledger: &mut Ledger, second: u64) {
    assert!(ran(ledger, second, Vec::new()).is_empty());
}

/// A shard both spaces share, each with the shop.
fn shops() -> Ledger {
    let mut ledger = both();
    done(
        &mut ledger,
        vec![install(SHOP, b"one"), install(GAME, b"one")],
    );
    ledger
}

//= docs/shared-shards.md#run-apps
//# A timer counts as stored until it fires, and firing it costs what a call does.
#[test]
fn a_timer_of_a_space_fires_once_at_the_first_height_after_its_moment() {
    let mut ledger = shops();
    assert_eq!(next(&ledger), None);
    let stored = bytes(&ledger, SHOP);
    done(&mut ledger, vec![later(SHOP, 2000)]);
    assert!(bytes(&ledger, SHOP) > stored);
    let before = tenancy_units(&ledger);
    assert_eq!((next(&ledger), set(&ledger, SHOP)), (Some(2000), 1));
    empty(&mut ledger, 1);
    assert_eq!(fired(&ledger, SHOP), 0, "early");
    empty(&mut ledger, 2);
    assert_eq!(fired(&ledger, SHOP), 1);
    let said = kept_by(&ledger, SHOP, b"said").unwrap();
    assert!(said.starts_with(b"ctx"), "{said:?}");
    assert_eq!(fired(&ledger, GAME), 0, "another's");
    assert_eq!((next(&ledger), set(&ledger, SHOP)), (None, 0));
    assert_eq!(tenancy_units(&ledger), before + 1, "it counts as a call");
    empty(&mut ledger, 3);
    assert_eq!(fired(&ledger, SHOP), 1, "once");
}

/// How many units `SHOP` used.
fn tenancy_units(ledger: &Ledger) -> u64 {
    super::tenancy(ledger, SHOP).usage().total()
}

#[test]
fn the_shard_wakes_for_the_first_timer_of_any_space() {
    let mut ledger = shops();
    done(&mut ledger, vec![later(SHOP, 5000), later(GAME, 3000)]);
    assert_eq!(next(&ledger), Some(3000));
    done(&mut ledger, vec![later(SHOP, 2000), later(SHOP, 9000)]);
    assert_eq!(next(&ledger), Some(2000), "an earlier one");
    empty(&mut ledger, 4);
    assert_eq!((fired(&ledger, SHOP), fired(&ledger, GAME)), (1, 1));
    assert_eq!(next(&ledger), Some(5000));
    empty(&mut ledger, 9);
    assert_eq!((fired(&ledger, SHOP), next(&ledger)), (3, None));
}

/// Has the shop of `SHOP` send `hear` of `app` a message, and says what its
/// handler wrote down of what came of it once a height passed.
fn noted(ledger: &mut Ledger, app: &str) -> Vec<u8> {
    done(ledger, vec![called(SHOP, "tell", app)]);
    empty(ledger, 1);
    assert_eq!((set(ledger, SHOP), next(ledger)), (0, None), "delivered");
    kept_by(ledger, SHOP, b"said").unwrap()
}

//= docs/shared-shards.md#run-apps
//# An app may send messages to the other apps of its space, and is told what they replied.
#[test]
fn an_app_hears_what_another_of_its_space_replied() {
    let mut ledger = shops();
    let said = noted(&mut ledger, "shop");
    assert!(
        said.starts_with(b"ctx") && said.ends_with(b"heard"),
        "{said:?}"
    );
    assert_eq!((fired(&ledger, SHOP), fired(&ledger, GAME)), (1, 0), "once");
    empty(&mut ledger, 2);
    assert_eq!(fired(&ledger, SHOP), 1);
}

#[test]
fn an_app_is_told_that_its_space_has_no_such_app() {
    let mut ledger = both();
    let elsewhere = Install::App {
        app: "bank".parse().unwrap(),
        body: b"one".to_vec(),
    };
    let elsewhere = within(GAME, elsewhere);
    done(&mut ledger, vec![install(SHOP, b"one"), elsewhere]);
    let said = noted(&mut ledger, "bank");
    assert!(
        said.starts_with(b"ctx") && !said.ends_with(b"heard"),
        "{said:?}"
    );
}

//= docs/shared-shards.md#run-apps
//# A message waits like a timer, for an hour at most, and costs what the two calls do that it makes.
#[test]
fn a_message_costs_what_the_two_calls_it_makes_do() {
    let burns = |told: &str| {
        let mut ledger = shops();
        let before = tenancy_units(&ledger);
        let _said = noted(&mut ledger, told);
        tenancy_units(&ledger) - before
    };
    let less = burns("shop");
    let more = burns(&format!("shop {}", 3 * UNIT));
    assert_eq!(more, less + 3);
}

/// The same ledger tells whose app published what, and one more message of a
/// call costs its space alone.
//= docs/shared-shards.md#run-apps
//# A message costs 3 units, and 10 more for each KiB of it.
#[test]
fn what_an_app_of_a_space_publishes_is_told_as_the_space_s_and_costs_it() {
    let burns = |messages: &str| {
        let mut ledger = shops();
        let before = tenancy_units(&ledger);
        done(&mut ledger, vec![called(SHOP, "post", messages)]);
        let posted = ledger.take_posted();
        assert!(posted.iter().all(|one| one.area() == Some(&SHOP.prefix())));
        (posted.len(), tenancy_units(&ledger) - before)
    };
    let ((none, idle), (two, busy)) = (burns("0"), burns("2"));
    assert_eq!((none, two, busy), (0, 2, idle + 6));
}

#[test]
fn timers_due_at_one_moment_all_fire() {
    let mut ledger = shops();
    done(&mut ledger, vec![later(SHOP, 1000); 3]);
    assert_eq!(set(&ledger, SHOP), 3);
    empty(&mut ledger, 1);
    assert_eq!((fired(&ledger, SHOP), next(&ledger)), (3, None));
}

/// Runs a height in `second` that has a random value, all of whose bytes are
/// `picks`.
fn with_value(ledger: &mut Ledger, second: u64, picks: u8) {
    let time = Time::new(Deadline::from_millis(second.saturating_mul(1000)).nanos());
    let tick = Tick::at(time, vec![Order::Ask.encode()]);
    assert_eq!(valued(ledger, &tick, picks), [Settled::Ticked]);
}

#[test]
fn a_timer_whose_handler_draws_waits_for_a_height_that_has_a_value() {
    let mut ledger = both().dealt(&vouchers());
    done(&mut ledger, vec![install(SHOP, DRAWS)]);
    done(&mut ledger, vec![later(SHOP, 2000), later(SHOP, 2000)]);
    let drawn = |on: &Ledger| kept_by(on, SHOP, b"drawn");
    for second in [2, 3] {
        empty(&mut ledger, second);
        assert_eq!((drawn(&ledger), set(&ledger, SHOP)), (None, 2));
        assert_eq!(next(&ledger), Some(2000), "at the next height");
        assert_eq!(ledger.take_undrawn().len(), 1);
    }
    with_value(&mut ledger, 4, 9);
    assert_eq!((drawn(&ledger), set(&ledger, SHOP)), (Some(vec![9; 32]), 0));
    assert!(ledger.take_undrawn().is_empty());
    assert_eq!(next(&ledger), None);
}

#[test]
fn a_timer_whose_app_is_gone_goes_too() {
    let mut ledger = shops();
    let removal = within(SHOP, Install::Removal(shop()));
    done(&mut ledger, vec![later(SHOP, 1000), removal]);
    empty(&mut ledger, 1);
    assert_eq!((set(&ledger, SHOP), next(&ledger)), (0, None));
    assert_eq!(fired(&ledger, SHOP), 0);
}

#[test]
fn a_writer_sets_no_timer_itself() {
    let mut ledger = shops();
    let key = SHOP.key(b"app.timers/x");
    let put = Command::Kv(WriteBatch::new().put(key, "v"));
    let refused = super::refusal(&mut ledger, put);
    super::says(&refused, "only the calls of an app");
}

//= docs/shared-shards.md#run-apps
//# One that comes due while the space has no units left, holds as much as it may, or has not been
//# paid for waits until it may run.
#[test]
fn a_timer_waits_for_the_share_of_its_space() {
    let mut ledger = super::sharing(Quota::new(4, 0));
    done(&mut ledger, vec![install(SHOP, b"one"), later(SHOP, 1000)]);
    // More than what is left of this second and of the next.
    done(
        &mut ledger,
        vec![called(SHOP, "tells", &(6 * UNIT).to_string())],
    );
    empty(&mut ledger, 1);
    assert_eq!((fired(&ledger, SHOP), set(&ledger, SHOP)), (0, 1));
    assert!(next(&ledger) >= Some(2000), "{:?}", next(&ledger));
    empty(&mut ledger, 3);
    assert_eq!((fired(&ledger, SHOP), next(&ledger)), (1, None));
}

#[test]
fn a_timer_waits_for_its_space_to_have_room() {
    let mut ledger = shops();
    let room = |most| Shared::new(ShardId::new(2)).on(Quota::new(1_000_000, 0).holding(most));
    done(&mut ledger, vec![later(SHOP, 1000)]);
    let mut ledger = ledger.ruled(Arc::new(room(10)));
    empty(&mut ledger, 1);
    assert_eq!((fired(&ledger, SHOP), next(&ledger)), (0, Some(61_000)));
    let mut ledger = ledger.ruled(Arc::new(room(1 << 20)));
    empty(&mut ledger, 60);
    assert_eq!(fired(&ledger, SHOP), 0, "not yet");
    empty(&mut ledger, 62);
    assert_eq!((fired(&ledger, SHOP), next(&ledger)), (1, None));
}

#[test]
fn a_timer_waits_until_its_space_is_paid_for() {
    let till = Till::new(me(), Prices::new(1, 0, 1)).erasing_after(2);
    let rules = Shared::new(ShardId::new(2)).on(Quota::new(1_000_000, 0));
    let opened = Residence::opened(Tenancy::new([me()]));
    let batch = opened.put(SHOP, WriteBatch::new()).unwrap();
    let mut ledger = holding(1, rules.paid_at(till), batch);
    let pay = |shard: &mut Ledger, paid, second| {
        let deposit = Deposit::new(SHOP, Credits::new(paid)).to_bytes();
        told(&settled(shard, second, vec![(deposit, Grounds::default())]))
    };
    assert_eq!(pay(&mut ledger, 2, 0), [None]);
    done(&mut ledger, vec![install(SHOP, b"one"), later(SHOP, 1000)]);
    empty(&mut ledger, 1);
    assert_eq!((fired(&ledger, SHOP), set(&ledger, SHOP)), (0, 1));
    assert_eq!(next(&ledger), None, "it does not wake for it");
    empty(&mut ledger, 2);
    assert_eq!(fired(&ledger, SHOP), 0);
    let unpaid = told(&ran(&mut ledger, 2, vec![later(SHOP, 1)]));
    assert_eq!(unpaid, [Some(Abort::from(Barred::Unpaid))]);
    assert_eq!(pay(&mut ledger, 9, 3), [None]);
    assert_eq!(next(&ledger), Some(1000));
    empty(&mut ledger, 3);
    assert_eq!((fired(&ledger, SHOP), next(&ledger)), (1, None));
}

#[test]
fn the_timers_of_a_space_that_ended_fire_no_more() {
    let day = 24 * 60 * 60;
    let till = Till::new(me(), Prices::new(0, 1, 1)).erasing_after(1);
    let rules = Shared::new(ShardId::new(2)).on(Quota::new(1_000_000, 0));
    let opened = Residence::opened(Tenancy::new([me()]));
    let batch = opened.put(SHOP, WriteBatch::new()).unwrap();
    let mut ledger = holding(1, rules.paid_at(till), batch);
    let due = |shard: &mut Ledger, second| {
        let command = Overdue::new(SHOP).to_bytes();
        told(&settled(shard, second, vec![(command, Grounds::default())]))
    };
    let deposit = Deposit::new(SHOP, Credits::new(10)).to_bytes();
    let _paid = settled(&mut ledger, 0, vec![(deposit, Grounds::default())]);
    let far = 900 * day;
    done(
        &mut ledger,
        vec![install(SHOP, b"one"), later(SHOP, far * 1000)],
    );
    assert_eq!(next(&ledger), Some(far * 1000));
    assert_eq!(due(&mut ledger, 100 * day), [None]);
    assert_eq!(next(&ledger), Some(far * 1000), "it may still be paid for");
    assert_eq!(due(&mut ledger, 101 * day), [None]);
    assert_eq!((set(&ledger, SHOP), next(&ledger)), (1, None));
}

#[test]
fn the_timers_of_one_space_leave_the_others_most_of_a_height() {
    let mut ledger = shops();
    let most = Installed::FUEL.get();
    done(&mut ledger, vec![later(SHOP, 1000), later(GAME, 1000)]);
    let burns = called(SHOP, "tells", &most.to_string());
    assert_eq!(told(&ran(&mut ledger, 0, vec![burns])).len(), 1);
    empty(&mut ledger, 1);
    assert_eq!((fired(&ledger, SHOP), fired(&ledger, GAME)), (1, 1));
}

#[test]
fn timers_leave_the_calls_of_clients_half_of_a_height() {
    let mut ledger = shops();
    let tires = |tenant| called(tenant, "tire", "190000000");
    let sets = [tires(SHOP), tires(SHOP), tires(GAME), later(GAME, 1000)];
    done(&mut ledger, sets.into());
    empty(&mut ledger, 1);
    assert_eq!((set(&ledger, SHOP), set(&ledger, GAME)), (0, 1));
    assert_eq!(
        fired(&ledger, GAME),
        0,
        "though it burned less than one may"
    );
    empty(&mut ledger, 1);
    assert_eq!((fired(&ledger, GAME), next(&ledger)), (1, None));
}

/// `ledger`, whose `SHOP` has as many timers like its first as `count`.
fn copied(ledger: &Ledger, count: u32) -> Ledger {
    let kv = ledger.kv();
    let batch = kv.iter().fold(WriteBatch::new(), |batch, entry| {
        let (key, value) = entry.unwrap();
        batch.put(key.into_owned(), value.into_owned())
    });
    let timer = kv.timers(&SHOP.prefix(), 1).unwrap().remove(0);
    let value = kv.get(timer.key()).unwrap().unwrap().into_owned();
    let (start, _index) = timer.key().split_last_chunk::<4>().unwrap();
    let batch = (0..count).fold(batch, |batch, index| {
        batch.put([start, &index.to_be_bytes()].concat(), value.clone())
    });
    let rules = Shared::new(ShardId::new(2)).on(Quota::new(1_000_000, 0));
    holding(1, rules, batch)
}

#[test]
fn a_height_fires_so_many_timers_and_leaves_the_rest_for_the_next() {
    let mut ledger = shops();
    done(&mut ledger, vec![later(SHOP, 1000)]);
    let mut many = copied(&ledger, 300);
    empty(&mut many, 1);
    assert_eq!((fired(&many, SHOP), next(&many)), (256, Some(1000)));
    empty(&mut many, 1);
    assert_eq!((fired(&many, SHOP), next(&many)), (300, None));
}

#[test]
fn every_member_keeps_the_same_timers() {
    let mut one = shops();
    let mut other = one.clone();
    for ledger in [&mut one, &mut other] {
        done(ledger, vec![later(SHOP, 1000), later(GAME, 2000)]);
        empty(ledger, 1);
    }
    assert_eq!(one, other);
}

//= docs/shared-shards.md#run-apps
//# When a space moves to another shard, its apps move with it, and so do their timers.
#[test]
fn a_space_takes_its_timers_along() {
    let mut giver = giver();
    let rules = Shared::new(ShardId::new(2)).on(Quota::new(1_000_000, 0));
    let mut taker = holding(1, rules, WriteBatch::new());
    done(&mut giver, vec![install(SHOP, b"one"), later(SHOP, 1000)]);
    let errand = |place| Window::from(Span::only(&Errand::key(ShardId::new(1), place)));
    let begin = (Vec::new(), proof(&giver, 2, &errand(0)));
    assert_eq!(shown(&mut taker, begin), "");
    assert_eq!(super::bring(&mut taker, &giver, b"one"), "");
    assert_eq!(landed(&mut taker, &giver), "");
    assert_eq!(set(&taker, SHOP), 1);
    assert_eq!(next(&taker), None, "it is not there yet");
    done(&mut giver, vec![later(SHOP, 2000)]);
    assert_eq!(next(&giver), Some(1000), "it leaves, and is still there");

    let record = Span::only(&SHOP.record()).into();
    let near = (SHOP.landing(), proof(&taker, 1, &record));
    assert_eq!(landed(&mut taker, &giver), "");
    assert_eq!(shown(&mut giver, near), "", "it lets go");
    assert_eq!((set(&giver, SHOP), next(&giver)), (2, None));
    assert_eq!(landed(&mut taker, &giver), "");
    assert_eq!((set(&taker, SHOP), next(&taker)), (2, Some(1000)));
    empty(&mut taker, 2);
    assert_eq!((fired(&taker, SHOP), next(&taker)), (2, None));
    empty(&mut giver, 2);
    assert_eq!(fired(&giver, SHOP), 0, "there alone");

    let more = told(&ran(&mut taker, 2, vec![later(SHOP, 9000)]));
    assert_eq!((more, next(&taker)), (vec![None], Some(9000)));
    let erase = (Vec::new(), proof(&giver, 2, &errand(1)));
    assert_eq!(told(&settled(&mut taker, 2, vec![erase])), [None]);
    assert_eq!((set(&taker, SHOP), next(&taker)), (0, None), "erased");
}

/// How many requests the shard of `ledger` awaits the answers to.
fn awaited(ledger: &Ledger) -> usize {
    seated(1, |sitting| ledger.requests(sitting)).len()
}

#[test]
fn a_timer_is_heard_of_while_those_before_it_await_answers() {
    let mut ledger = shops();
    done(&mut ledger, vec![called(SHOP, "sets", "timer|look"); 5]);
    for second in 1..=5 {
        empty(&mut ledger, second);
    }
    assert_eq!((awaited(&ledger), set(&ledger, SHOP)), (5, 5));
}

#[test]
fn a_space_has_only_so_many_calls_that_await_answers() {
    let mut ledger = shops();
    let looks = |tenant, count| vec![called(tenant, "steps", "look"); count];
    let awaiting = |settled: &[Settled]| {
        let those = settled.iter().filter(|one| **one == Settled::Awaiting);
        those.count()
    };
    let crowded = Settled::Applied(Applied::Data(Outcome::Aborted(Abort::Crowded)));
    // The nonces of one height are few.
    for _height in 0..8 {
        assert_eq!(awaiting(&ran(&mut ledger, 1, looks(SHOP, 16))), 16);
    }
    assert_eq!(ran(&mut ledger, 1, looks(SHOP, 1)), [crowded]);
    assert_eq!(awaiting(&ran(&mut ledger, 1, looks(GAME, 2))), 2);
}

#[test]
fn a_timer_that_finds_no_room_is_heard_of_later() {
    let mut ledger = shops();
    for _height in 0..8 {
        let _looks = ran(&mut ledger, 1, vec![called(SHOP, "steps", "look"); 16]);
    }
    done(
        &mut ledger,
        vec![called(SHOP, "sets", "timer|look, write seat")],
    );
    empty(&mut ledger, 2);
    assert_eq!((awaited(&ledger), set(&ledger, SHOP)), (128, 1));
    // The others took too long by then.
    empty(&mut ledger, 32);
    empty(&mut ledger, 33);
    assert_eq!((awaited(&ledger), set(&ledger, SHOP)), (1, 1));
}

#[test]
fn a_timer_that_waited_for_another_and_drew_nothing_fires_later() {
    let mut ledger = shops().dealt(&vouchers());
    let _pays = ran(
        &mut ledger,
        1,
        vec![called(SHOP, "steps", "write seat, pay")],
    );
    let steps = "timer|read seat, write other, bet a";
    done(&mut ledger, vec![called(SHOP, "sets", steps)]);
    with_value(&mut ledger, 2, 9);
    assert_eq!((awaited(&ledger), set(&ledger, SHOP)), (1, 1), "it waits");
    empty(&mut ledger, 3);
    assert_eq!(next(&ledger), Some(31_000), "once the other took too long");
    empty(&mut ledger, 32);
    assert_eq!((awaited(&ledger), set(&ledger, SHOP)), (0, 1));
    assert_eq!(ledger.take_undrawn().len(), 1);
    assert_eq!(next(&ledger), Some(32_000), "at the next height");
    with_value(&mut ledger, 33, 9);
    assert_eq!((awaited(&ledger), set(&ledger, SHOP)), (1, 1));
}
