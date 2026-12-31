//! What is written to a space that leaves its shard comes with it.

use std::collections::BTreeMap;

use oleaph_bft::Leaving;
use proptest::prelude::*;

use super::*;

/// The directory, and `SHOP` on its way from the second to the third.
fn leaving() -> (Side, Side, Side) {
    let (mut directory, mut east, mut west) = three();
    done(&shift(&mut directory, WEST));
    run(&directory, &mut west, 0);
    run(&directory, &mut east, 1);
    (directory, east, west)
}

fn put(key: u16, value: &str) -> WriteBatch {
    WriteBatch::new().put(SHOP.key(&key.to_be_bytes()), value)
}

/// So many keys, from the first on.
fn many(count: u16) -> WriteBatch {
    (0..count).fold(WriteBatch::new(), |batch, number| {
        batch.put(SHOP.key(&number.to_be_bytes()), "v")
    })
}

/// How far `side` is with letting `SHOP` go.
fn departure(side: &Side) -> Option<Leaving> {
    match Residence::of(side.ledger.kv(), SHOP).unwrap() {
        Some(Residence::Leaving(leaving, _)) => Some(leaving),
        _ => None,
    }
}

/// What `side` knows of `SHOP` besides what it holds.
fn known(side: &Side) -> oleaph_bft::Tenancy {
    let kept = match Residence::of(side.ledger.kv(), SHOP).unwrap() {
        Some(
            Residence::Here { tenancy, .. }
            | Residence::Leaving(_, tenancy)
            | Residence::Given(_, tenancy),
        ) => Some(tenancy),
        _ => None,
    };
    kept.unwrap()
}

/// What `side` counts `SHOP` to hold and to have cost.
fn counted(side: &Side) -> (oleaph_bft::Usage, oleaph_bft::Account) {
    let known = known(side);
    (known.usage(), known.account())
}

#[test]
fn what_is_written_while_a_space_is_copied_comes_after_it() {
    let (_, mut east, mut west) = leaving();
    done(&write(&mut east, many(1500)));
    done(&land(&east, &mut west));
    assert!(!awaited(&west).unwrap().is_copied(SHOP));
    // Before and after where the copy is, and what was not there.
    let until = Lifetime::Until(Deadline::from_millis(1 << 50));
    let gone = Lifetime::Until(Deadline::from_millis(1));
    for change in [
        put(3, "new"),
        put(1400, "new"),
        put(2000, "new"),
        put(3, "newer"),
        WriteBatch::new().delete(SHOP.key(&4_u16.to_be_bytes())),
        WriteBatch::new().put_for(SHOP.key(b"long"), "w", until),
        WriteBatch::new().put_for(SHOP.key(b"short"), "w", gone),
    ] {
        done(&write(&mut east, change));
    }
    let early = let_go(&mut east, &west);
    assert!(refusal(&early).contains("no proof shows that s4 has nearly all of t1"));
    while !awaited(&west).unwrap().is_copied(SHOP) {
        done(&land(&east, &mut west));
    }
    done(&write(&mut east, put(5, "last")));
    done(&land(&east, &mut west));
    let nothing_new = land(&east, &mut west);
    assert!(refusal(&nothing_new).contains("no proof shows what s3 gave of t1"));

    done(&write(&mut east, put(6, "in the trail")));
    done(&let_go(&mut east, &west));
    assert_eq!(departure(&east), None);
    let twice = refusal(&let_go(&mut east, &west));
    assert!(twice.contains("t1 is not on its way"), "{twice}");
    done(&land(&east, &mut west));
    assert_eq!(held(&west), held(&east));
    assert_eq!(counted(&west), counted(&east));
    let trace = |side| known(side).trace().lately(0).collect::<Vec<_>>();
    assert_eq!(trace(&west), [EAST], "where it was before");
    assert!(trace(&east).is_empty(), "nowhere");
}

#[test]
fn a_shard_lets_no_space_go_on_the_word_of_another_move() {
    let (mut directory, mut east, mut west) = leaving();
    done(&land(&east, &mut west));
    let before = west.clone();
    bring(&mut east, &mut west);
    done(&learn(&mut directory, &west));
    run(&directory, &mut east, 2);
    done(&learn(&mut directory, &east));
    // Back, and off again: by the third move.
    done(&shift(&mut directory, EAST));
    run(&directory, &mut west, 1);
    run(&directory, &mut east, 3);
    bring(&mut west, &mut east);
    done(&learn(&mut directory, &east));
    run(&directory, &mut west, 2);
    done(&learn(&mut directory, &west));
    done(&shift(&mut directory, WEST));
    run(&directory, &mut east, 4);
    let refused = refusal(&let_go(&mut east, &before));
    assert!(refused.contains("has nearly all of t1"), "{refused}");
    let unread = let_go(&mut east, &west);
    assert!(refusal(&unread).contains("has nearly all of t1"), "nothing");
}

#[test]
fn a_shard_keeps_a_space_more_than_a_chunk_behind() {
    let (_, mut east, mut west) = leaving();
    done(&land(&east, &mut west));
    assert!(awaited(&west).unwrap().is_copied(SHOP), "it was empty");
    done(&write(&mut east, many(1025)));
    let refused = refusal(&let_go(&mut east, &west));
    assert!(refused.contains("has nearly all of t1"), "{refused}");
    done(&land(&east, &mut west));
    done(&let_go(&mut east, &west));
}

#[test]
fn a_shard_lets_a_space_go_a_chunk_behind() {
    let (_, mut east, mut west) = leaving();
    done(&land(&east, &mut west));
    done(&write(&mut east, many(1024)));
    done(&let_go(&mut east, &west));
    done(&land(&east, &mut west));
    done(&land(&east, &mut west));
    assert_eq!(held(&west), held(&east));
}

#[test]
fn a_space_whose_trail_grows_too_long_is_let_go() {
    let (directory, _, mut west) = leaving();
    let mut east = Side::new(
        EAST,
        &[DIRECTORY, WEST],
        Arc::new(Shared::new(DIRECTORY).on(Quota::DEFAULT.holding(3000))),
    );
    run(&directory, &mut east, 0);
    run(&directory, &mut east, 1);
    let long = "v".repeat(500);
    let writes = iter::from_fn(|| {
        let _leaving = departure(&east)?;
        done(&write(&mut east, put(1, &long)));
        Some(())
    });
    let writes = writes.take(20).count();
    assert_eq!(writes, 6, "as much as it may hold, over and over");
    let refused = refusal(&write(&mut east, put(1, "x")));
    assert!(refused.contains("is not on the shard"), "{refused}");
    done(&land(&east, &mut west));
    assert_eq!(held(&west), held(&east));
    assert_eq!(counted(&west), counted(&east));
}

/// A step of a move: a write, or a chunk that comes.
#[derive(Debug, Clone)]
enum Step {
    /// The keys that a height writes, with their values, or removes.
    Write(BTreeMap<u16, Option<String>>),
    /// The next chunk, as the giver held it so many steps ago.
    Land(usize),
}

fn steps() -> impl Strategy<Value = Vec<Step>> {
    let value = proptest::option::of("[a-z]{0,3}");
    let write = prop::collection::btree_map(0..6_u16, value, 1..4).prop_map(Step::Write);
    let step = prop_oneof![2 => write, 1 => (0..4_usize).prop_map(Step::Land)];
    prop::collection::vec(step, 0..24)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// Whatever is written while a space moves, and from however old a
    /// state its chunks are proved, all that its shard took comes with it.
    #[test]
    fn a_space_arrives_as_it_was_let_go(steps in steps()) {
        let (_, mut east, mut west) = leaving();
        let mut past = vec![east.clone()];
        for step in steps {
            match step {
                Step::Write(keys) => {
                    let batch = keys.into_iter().fold(WriteBatch::new(), |batch, (key, value)| {
                        let key = SHOP.key(&key.to_be_bytes());
                        match value {
                            Some(value) => batch.put(key, value),
                            None => batch.delete(key),
                        }
                    });
                    done(&write(&mut east, batch));
                }
                Step::Land(ago) => {
                    let from = past.iter().rev().nth(ago).unwrap_or(&past[0]);
                    // One that shows nothing new is refused.
                    let _settled = land(from, &mut west);
                }
            }
            past.push(east.clone());
        }
        bring(&mut east, &mut west);
        prop_assert_eq!(held(&west), held(&east));
        prop_assert_eq!(counted(&west), counted(&east));
        prop_assert_eq!(burden(&west).held(), burden(&east).held());
    }
}
