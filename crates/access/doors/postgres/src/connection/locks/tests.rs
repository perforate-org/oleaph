//! Holders of locks on a simulated cluster, where one may fall silent.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use leaph_sql::{Hold, Term, Turn};
use oleaph_client::Direct;
use oleaph_query::Value;
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_shard::SpaceId;
use oleaph_sim::{Cluster, Faults};
use oleaph_storage::Deadline;
use openraft_rt_sim::SimRuntime;

use super::kept::{Holder, Kept, Name, TERM, Tried, Wish, after};
use super::stay::{EARLY, Lost, Needs, Stay};
use super::{Locks, Taking};
use crate::cancel::Running;
use crate::frame::Key;

fn over<F: Future<Output = ()>>(seed: u64, test: impl FnOnce(&'static Cluster) -> F) {
    SimRuntime::with_seed(seed).block_on(async {
        let mut cluster = Cluster::start(seed, 3, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        test(Box::leak(Box::new(cluster))).await;
    });
}

const fn who(cluster: &Cluster, me: u8) -> Kept<'_, Cluster> {
    Kept::new(cluster, SpaceId::DEFAULT, Holder::new([me; 16]))
}

fn wish(number: i64, hold: Hold) -> Wish {
    Wish::new(Name::of(&[Value::Int64(number)]).unwrap(), hold)
}

#[test]
fn one_who_is_there_bars_others() {
    over(1, async |cluster| {
        let (one, other) = (who(cluster, 1), who(cluster, 2));
        let lock = wish(7, Hold::Exclusive);
        one.enter().await.unwrap();
        other.enter().await.unwrap();
        assert_eq!(one.take(lock).await, Ok(Tried::Taken));
        let by = BTreeSet::from([Holder::new([1; 16])]);
        assert_eq!(other.take(lock).await, Ok(Tried::Barred(by)));
    });
}

//= docs/postgresql.md#locks
//# A connection whose node dies or is cut off loses its locks 20 seconds later
//# at most.
#[test]
fn one_who_falls_silent_loses_its_locks_for_good() {
    over(2, async |cluster| {
        let (one, other) = (who(cluster, 1), who(cluster, 2));
        assert_eq!(TERM, Duration::from_secs(20));
        let lock = wish(7, Hold::Exclusive);
        one.enter().await.unwrap();
        assert_eq!(one.take(lock).await, Ok(Tried::Taken));
        SimRuntime::sleep(TERM / 2).await;
        assert_eq!(one.stay().await, Ok(true));
        SimRuntime::sleep(TERM * 2 / 3).await;
        other.enter().await.unwrap();
        let by = BTreeSet::from([Holder::new([1; 16])]);
        assert_eq!(other.take(lock).await, Ok(Tried::Barred(by)), "renewed");
        SimRuntime::sleep(TERM / 2).await;
        assert_eq!(other.take(lock).await, Ok(Tried::Taken));
        assert_eq!(one.stay().await, Ok(false));
        // Nor is what it says that it waits for kept.
        one.wait_for(Some(lock)).await.unwrap();
        assert_eq!(one.stay().await, Ok(false));
        let own = [one.own(lock)];
        let kept = Direct::new(cluster).get_all(SpaceId::DEFAULT, &own);
        assert_eq!(kept.await, Ok(vec![None]));
    });
}

#[test]
fn nobody_waits_for_one_who_holds_what_goes_with_the_wish() {
    over(8, async |cluster| {
        let (one, other) = (who(cluster, 1), who(cluster, 2));
        let shared = wish(7, Hold::Shared);
        for holder in [one, other] {
            holder.enter().await.unwrap();
        }
        assert_eq!(one.take(shared).await, Ok(Tried::Taken));
        other.wait_for(Some(shared)).await.unwrap();
        let barring = BTreeSet::from([Holder::new([2; 16])]);
        assert_eq!(one.is_to_yield(barring).await, Ok(false));
    });
}

#[test]
fn each_try_comes_later_than_the_one_before() {
    let waits = [0, 1, 5, 6, 40].map(|tried| after(tried).as_millis());
    assert_eq!(waits, [5, 10, 160, 250, 250]);
}

#[test]
fn the_least_of_a_circle_gives_up() {
    over(3, async |cluster| {
        let all = [1, 2, 3].map(|me| who(cluster, me));
        let locks = [1, 2, 3].map(|number| wish(number, Hold::Shared));
        for (one, lock) in all.iter().zip(locks) {
            one.enter().await.unwrap();
            assert_eq!(one.take(lock).await, Ok(Tried::Taken));
        }
        // Each waits for what the one before it holds.
        let mut yields = Vec::new();
        for (one, number) in all.iter().zip([3, 1, 2]) {
            let next = wish(number, Hold::Exclusive);
            let Ok(Tried::Barred(barring)) = one.take(next).await else {
                panic!("it is held");
            };
            one.wait_for(Some(next)).await.unwrap();
            yields.push((one, barring));
        }
        let mut told = Vec::new();
        for (one, barring) in yields {
            told.push(one.is_to_yield(barring).await.unwrap());
        }
        assert_eq!(told, [true, false, false]);
        // One who waits outside of it stays.
        let other = who(cluster, 0);
        other.enter().await.unwrap();
        let barring = BTreeSet::from([Holder::new([1; 16])]);
        assert_eq!(other.is_to_yield(barring).await, Ok(false));
    });
}

#[test]
fn a_connection_says_that_it_is_there_while_it_holds_something() {
    over(4, async |cluster| {
        let holder = Holder::new([1; 16]);
        let one = who(cluster, 1);
        let stay = Stay::default();
        let now = || oleaph_client::Shards::now(cluster);
        assert_eq!(stay.known(now()), Ok(None));
        let begun = now();
        one.enter().await.unwrap();
        stay.enter(holder, begun);
        assert_eq!(stay.known(now()), Ok(Some(holder)));
        stay.need(Needs::Staying);
        let long = SimRuntime::sleep(TERM * 5);
        tokio::select! {
            never = stay.keep(cluster, SpaceId::DEFAULT) => match never {},
            () = long => {}
        }
        assert_eq!(stay.check(now()), Ok(()));
        assert_eq!(one.stay().await, Ok(true));

        // What nobody says is over, first for the connection.
        SimRuntime::sleep(TERM).await;
        assert_eq!(stay.check(now()), Err(Lost));
        assert_eq!(stay.known(now()), Err(Lost));
        // It is told so, if it says so too late.
        let late = SimRuntime::sleep(Duration::from_secs(1));
        tokio::select! {
            never = stay.keep(cluster, SpaceId::DEFAULT) => match never {},
            () = late => {}
        }
        assert_eq!(stay.holder(), None);
        assert_eq!(stay.check(begun), Err(Lost));
    });
}

#[test]
fn a_connection_that_holds_nothing_says_nothing() {
    over(5, async |cluster| {
        let holder = Holder::new([1; 16]);
        let one = who(cluster, 1);
        let stay = Stay::default();
        let begun = oleaph_client::Shards::now(cluster);
        one.enter().await.unwrap();
        stay.enter(holder, begun);
        let long = SimRuntime::sleep(TERM * 2);
        tokio::select! {
            never = stay.keep(cluster, SpaceId::DEFAULT) => match never {},
            () = long => {}
        }
        assert_eq!(one.stay().await, Ok(false));
        let now = oleaph_client::Shards::now(cluster);
        assert_eq!(stay.check(now), Ok(()), "it lost nothing");
        assert_eq!(stay.known(now), Ok(None), "and is known anew");
    });
}

#[test]
fn a_holder_is_known_until_its_term_ends() {
    let holder = Holder::new([1; 16]);
    let begun = Deadline::from_millis(5);
    let (early, end) = (begun.after(TERM).ago(EARLY), begun.after(TERM));
    let stay = Stay::default();
    stay.enter(holder, begun);
    // One that holds nothing is not begun to be used so late.
    assert_eq!(stay.known(early.before()), Ok(Some(holder)));
    assert_eq!(stay.known(early), Ok(None));
    assert_eq!(stay.check(end), Ok(()));

    stay.need(Needs::Staying);
    assert_eq!(stay.known(early), Ok(Some(holder)));
    assert_eq!(stay.known(end.before()), Ok(Some(holder)));
    assert_eq!(stay.known(end), Err(Lost));
    assert_eq!(stay.check(end.before()), Ok(()));
    assert_eq!(stay.check(end), Err(Lost));
}

#[test]
fn a_connection_that_gave_all_back_need_not_stay() {
    over(6, async |cluster| {
        let entry = Arc::<Running>::default().enter(Key {
            process: 1,
            secret: 1,
        });
        let mut locks = Locks::new(cluster, SpaceId::DEFAULT);
        let taking = Taking::new((Term::Connection, Turn::Tries), (&entry, None));
        let lock = wish(7, Hold::Exclusive);
        assert_eq!(locks.take(lock, taking).await.ok(), Some(true));
        assert_eq!(locks.give_back(lock).await.ok(), Some(true));
        SimRuntime::sleep(TERM * 2).await;
        assert!(locks.check().is_ok(), "it lost nothing");
        // Nor need one that did not get what it wished.
        let other = who(cluster, 9);
        other.enter().await.unwrap();
        assert_eq!(other.take(lock).await, Ok(Tried::Taken));
        assert_eq!(locks.take(lock, taking).await.ok(), Some(false));
        SimRuntime::sleep(TERM * 2).await;
        assert!(locks.check().is_ok(), "it lost nothing");

        assert_eq!(locks.take(lock, taking).await.ok(), Some(true));
        SimRuntime::sleep(TERM * 2).await;
        assert!(locks.check().is_err(), "nobody said that it is there");
    });
}
