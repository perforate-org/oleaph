//! Members drawn and taken by [`Op::Pick`].

use std::collections::BTreeSet;

use super::{Living, run_at};
use crate::command::script::{Act, Members, Op, Script, When};
use crate::lifetime::Lifetime;
use crate::outcome::{Answer, Failure};

fn fields() -> Members {
    Members::new("h")
}

fn add(name: &str) -> Op {
    Op::Member {
        member: fields().member(name.as_bytes()),
        act: Act::Put {
            value: Vec::new(),
            when: When::Always,
        },
    }
}

fn pick(seed: u64, count: u64) -> Op {
    Op::Pick {
        members: fields(),
        seed,
        count,
    }
}

fn script(ops: impl IntoIterator<Item = Op>) -> Script {
    ops.into_iter().fold(Script::new(), Script::then)
}

/// The members `names` written, as a script that added them leaves them.
fn holding(names: &[&str]) -> Living {
    let (batch, _) = run_at(
        &script(names.iter().map(|name| add(name))),
        &Living::new(),
        0,
    )
    .unwrap();
    batch
        .into_ops()
        .filter_map(|op| match op {
            crate::command::txn::KvOp::Put {
                key,
                value,
                lifetime,
            } => Some((key, (value, lifetime))),
            crate::command::txn::KvOp::Delete { .. } => None,
        })
        .collect()
}

fn names(answer: &Answer) -> Vec<Vec<u8>> {
    match answer {
        Answer::Values(names) => names.clone(),
        other @ (Answer::Value(_) | Answer::Integer(_) | Answer::Lifetime { .. }) => {
            panic!("{other:?}")
        }
    }
}

fn left(held: &Living, ran: &crate::command::txn::WriteBatch) -> Living {
    let mut held = held.clone();
    for op in ran.clone().into_ops() {
        match op {
            crate::command::txn::KvOp::Put {
                key,
                value,
                lifetime,
            } => {
                let _old = held.insert(key, (value, lifetime));
            }
            crate::command::txn::KvOp::Delete { key } => {
                let _old = held.remove(&key);
            }
        }
    }
    held
}

#[test]
fn a_pick_takes_members_the_seed_draws() {
    let held = holding(&["a", "b", "c", "d", "e"]);
    let (batch, answers) = run_at(&script([pick(9, 2)]), &held, 0).unwrap();
    let taken = names(&answers[0]);
    assert_eq!(taken.len(), 2);
    assert!(taken.windows(2).all(|pair| pair[0] < pair[1]), "key order");
    let after = left(&held, &batch);
    for name in &taken {
        assert!(!after.contains_key(fields().member(name).key()));
    }
    assert_eq!(
        after.get(b"h".as_slice()).map(|(count, _)| count.clone()),
        Some(b"3".to_vec())
    );
    let (_, again) = run_at(&script([pick(9, 2)]), &held, 0).unwrap();
    assert_eq!(again, answers, "the same seed takes the same members");
}

#[test]
fn a_pick_of_more_than_there_are_takes_them_all() {
    let held = holding(&["a", "b"]);
    let (batch, answers) = run_at(&script([pick(1, 5)]), &held, 0).unwrap();
    assert_eq!(names(&answers[0]), vec![b"a".to_vec(), b"b".to_vec()]);
    assert!(left(&held, &batch).is_empty(), "the head goes with them");
}

#[test]
fn a_pick_draws_no_more_places_than_there_are_members_whatever_the_head_counts() {
    let mut held = holding(&["a", "b"]);
    let huge = i64::MAX.to_string().into_bytes();
    let _counted = held.insert(fields().head().to_vec(), (huge, Lifetime::Lasting));
    for many in [2, u64::MAX] {
        let (_, answers) = run_at(&script([pick(1, many)]), &held, 0).unwrap();
        assert_eq!(names(&answers[0]), [b"a", b"b"], "{many}");
    }
}

#[test]
fn a_pick_of_nothing_takes_nothing() {
    let (batch, answers) = run_at(&script([pick(1, 3)]), &Living::new(), 0).unwrap();
    assert_eq!(answers, vec![Answer::Values(Vec::new())]);
    assert!(batch.into_ops().next().is_none());
    let held = holding(&["a"]);
    let (none_taken, said) = run_at(&script([pick(1, 0)]), &held, 0).unwrap();
    assert_eq!(said, vec![Answer::Values(Vec::new())]);
    assert!(none_taken.into_ops().next().is_none());
}

#[test]
fn a_pick_sees_the_writes_before_it() {
    let held = holding(&["a", "b"]);
    let (_, answers) = run_at(&script([add("c"), pick(3, 3)]), &held, 0).unwrap();
    assert_eq!(
        names(&answers[1]),
        vec![b"a".to_vec(), b"b".to_vec(), b"c".to_vec()]
    );
    let mut drawn = BTreeSet::new();
    for seed in 0..64 {
        let (_, said) = run_at(&script([add("c"), pick(seed, 1)]), &held, 0).unwrap();
        drawn.extend(names(&said[1]));
    }
    assert_eq!(
        drawn,
        [b"a".to_vec(), b"b".to_vec(), b"c".to_vec()].into(),
        "the member added first can be drawn"
    );
}

#[test]
fn picks_one_after_another_take_different_members() {
    let held = holding(&["a", "b", "c"]);
    let (_, answers) = run_at(&script([pick(5, 1), pick(5, 1), pick(5, 1)]), &held, 0).unwrap();
    let taken: BTreeSet<_> = answers.iter().flat_map(names).collect();
    assert_eq!(taken.len(), 3);
}

#[test]
fn a_pick_has_a_fixed_encoding() {
    let script = script([pick(3, 2)]);
    let mut out = Vec::new();
    script.encode(&mut out).unwrap();
    assert_eq!(
        out,
        [
            &[1, 0, 0, 0, 14, 1, 0, 0, 0, b'h'][..],
            &3_u64.to_le_bytes(),
            &2_u64.to_le_bytes(),
            &[0],
            &(1_u64 << 30).to_le_bytes(),
        ]
        .concat()
    );
    assert_eq!(
        Script::decode(&mut oleaph_codec::Reader::new(&out)),
        Ok(script)
    );
}

#[test]
fn a_pick_of_what_is_not_a_count_fails() {
    let held: Living = [(b"h".to_vec(), (b"x".to_vec(), Lifetime::Lasting))].into();
    assert_eq!(
        run_at(&script([pick(1, 1)]), &held, 0),
        Err(Failure::NotInteger(b"h".to_vec()))
    );
}
