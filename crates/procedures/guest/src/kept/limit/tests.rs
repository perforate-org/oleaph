use std::time::Duration;

use proptest::collection::vec;
use proptest::prelude::*;

use super::{Limit, PARTS, TAKE, Taken};
use crate::Error;
use crate::testing::TestDb;

const fn ms(millis: u64) -> Duration {
    Duration::from_millis(millis)
}

const fn no(millis: u64) -> Taken {
    Taken::No {
        retry_after: ms(millis),
    }
}

/// `count` taken of `limit`, as a call of its own.
fn take(db: &mut TestDb, limit: &Limit, count: u32) -> Taken {
    db.update(|update| limit.take_many(update, count)).unwrap()
}

fn left(db: &TestDb, limit: &Limit) -> u32 {
    db.query(|query| limit.left(query)).unwrap()
}

/// What `limit` keeps.
fn kept(db: &TestDb, limit: &Limit) -> Option<Vec<u8>> {
    db.query(|query| query.get(&limit.held, &())).unwrap()
}

//= docs/app-data.md#limit
//# A take that is refused writes nothing and counts for nothing.
#[test]
fn a_take_is_let_through_again_once_it_is_old_enough() {
    let mut db = TestDb::new();
    let limit = Limit::named("l", 3, ms(100));
    assert_eq!(left(&db, &limit), 3);
    assert_eq!(take(&mut db, &limit, 1), Taken::Yes { left: 2 });
    db.advance(ms(30));
    assert_eq!(take(&mut db, &limit, 2), Taken::Yes { left: 0 });
    let before = kept(&db, &limit);
    assert_eq!(take(&mut db, &limit, 1), no(70));
    assert_eq!(take(&mut db, &limit, 2), no(100));
    assert_eq!(kept(&db, &limit), before, "it wrote nothing");
    db.advance(ms(69));
    assert_eq!(take(&mut db, &limit, 1), no(1));
    assert_eq!(left(&db, &limit), 0);
    db.advance(ms(1));
    assert_eq!(left(&db, &limit), 1);
    assert_eq!(take(&mut db, &limit, 1), Taken::Yes { left: 0 });
    db.advance(ms(100));
    assert_eq!(kept(&db, &limit), None, "nothing is left to keep");
}

#[test]
fn each_key_has_a_limit_of_its_own() {
    let mut db = TestDb::new();
    let limit = Limit::named("l", 1, ms(100));
    let of_ann = limit.of("ann");
    assert_eq!(take(&mut db, &of_ann, 1), Taken::Yes { left: 0 });
    assert_eq!(take(&mut db, &of_ann, 1), no(100));
    for other in [limit.clone(), limit.of("bob"), of_ann.in_plot(&1_u8)] {
        assert!(!other.prefix().starts_with(of_ann.prefix()));
        assert_eq!(take(&mut db, &other, 1), Taken::Yes { left: 0 });
        assert_eq!(take(&mut db, &other, 1), no(100));
    }
}

#[test]
fn a_call_that_fails_has_taken_nothing() {
    let mut db = TestDb::new();
    let limit = Limit::named("l", 1, ms(100));
    let failed: Result<(), Error> = db.update(|update| {
        assert_eq!(limit.take(update)?, Taken::Yes { left: 0 });
        Err(Error::OutOfBounds)
    });
    assert_eq!(failed, Err(Error::OutOfBounds));
    assert_eq!(left(&db, &limit), 1);
}

#[test]
fn what_was_taken_is_forgotten() {
    let mut db = TestDb::new();
    let limit = Limit::named("l", 2, ms(100));
    assert_eq!(take(&mut db, &limit, 2), Taken::Yes { left: 0 });
    db.update(|update| limit.clear(update)).unwrap();
    assert_eq!(left(&db, &limit), 2);
}

#[test]
fn more_than_ever_go_through_is_an_error() {
    let mut db = TestDb::new();
    let mut taken = |times, count| {
        let limit = Limit::named("l", times, ms(100));
        db.update(|update| limit.take_many(update, count))
    };
    assert_eq!(taken(2, 3), Err(Error::BeyondLimit));
    assert_eq!(taken(0, 1), Err(Error::BeyondLimit));
    assert_eq!(taken(2, 0), Ok(Taken::Yes { left: 2 }));
    assert_eq!(kept(&db, &Limit::named("l", 2, ms(100))), None);
}

#[test]
fn a_new_rate_counts_what_was_taken_before() {
    let mut db = TestDb::new();
    assert_eq!(
        take(&mut db, &Limit::named("l", 5, ms(100)), 4),
        Taken::Yes { left: 1 }
    );
    db.advance(ms(10));
    let fewer = Limit::named("l", 2, ms(100));
    assert_eq!(left(&db, &fewer), 0);
    assert_eq!(take(&mut db, &fewer, 1), no(90));
    let more = Limit::named("l", 6, ms(100));
    assert_eq!(take(&mut db, &more, 1), Taken::Yes { left: 1 });
    let shorter = Limit::named("l", 1, ms(10));
    assert_eq!(take(&mut db, &shorter, 1), no(10));
}

//= docs/app-data.md#what-an-app-keeps
//# both lay it out in the same bytes
/// The layout that `limit.test.ts` of the JS SDK expects of the same.
#[test]
fn takes_lie_as_the_js_sdk_lays_them_out() {
    let mut db = TestDb::new();
    let limit = Limit::named("l", 1_000, ms(6_401));
    for (after, count, left) in [(101, 1, 999), (100, 299, 700), (1, 2, 698)] {
        db.advance(ms(after));
        assert_eq!(take(&mut db, &limit, count), Taken::Yes { left });
    }
    assert_eq!(
        kept(&db, &limit).unwrap(),
        b"\xC9\0\0\0\0\0\0\0\x2C\x01\0\0\xCA\0\0\0\0\0\0\0\x02\0\0\0",
        "parts of 101 ms, the first of which ends at 201"
    );
}

proptest! {
    //= docs/app-data.md#limit
    //# It never lets more than `times` through in any stretch of `per`
    /// Whatever comes when, no stretch of time has more than it lets through,
    /// it turns away nothing for longer than it has to, and it stays small.
    #[test]
    fn no_stretch_of_time_has_more(
        times in prop_oneof![1_u32..6, 60_u32..200],
        per in 1_u64..2_000,
        asked in vec((0_u64..60, 1_u32..5), 1..300),
    ) {
        let limit = Limit::named("l", times, ms(per));
        let late = if u64::from(times) <= PARTS { 0 } else { per.div_ceil(PARTS).saturating_sub(1) };
        let mut db = TestDb::new();
        let mut now = 0;
        let mut taken: Vec<(u64, u32)> = Vec::new();
        let within = |takes: &[(u64, u32)], from: u64| -> u32 {
            takes.iter().filter(|(at, _)| *at >= from).map(|(_, count)| count).sum()
        };
        for (after, count) in asked {
            let count = count.min(times);
            db.advance(ms(after));
            now = after.saturating_add(now);
            // All that lie within `per` up to now.
            let from = now.saturating_add(1).saturating_sub(per);
            match take(&mut db, &limit, count) {
                Taken::Yes { left } => {
                    taken.push((now, count));
                    prop_assert!(within(&taken, from).saturating_add(left) <= times);
                }
                Taken::No { retry_after } => {
                    let had = within(&taken, from.saturating_sub(late));
                    prop_assert!(had.saturating_add(count) > times, "it had room");
                    let mut later = db.clone();
                    later.advance(retry_after.saturating_sub(ms(1)));
                    prop_assert!(matches!(take(&mut later, &limit, count), Taken::No { .. }), "too soon");
                    later.advance(ms(1));
                    prop_assert!(matches!(take(&mut later, &limit, count), Taken::Yes { .. }), "in time");
                }
            }
            let kept = kept(&db, &limit).map_or(0, |bytes| bytes.len().div_euclid(TAKE));
            prop_assert!(kept <= 65, "{kept} are kept");
        }
    }
}
