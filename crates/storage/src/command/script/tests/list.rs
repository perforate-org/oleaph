//! Lists pushed and popped by [`Op::Push`] and [`Op::Pop`], against a
//! deque.

use std::collections::VecDeque;

use proptest::prelude::*;

use super::{Living, run_at};
use crate::command::batch::{KvOp, WriteBatch};
use crate::command::script::list::{GAP, MIDDLE};
use crate::command::script::{Members, Op, Script, Side, When};
use crate::lifetime::Lifetime;
use crate::outcome::{Answer, Failure};

fn list() -> Members {
    Members::new("l")
}

fn push(side: Side, values: &[&str]) -> Op {
    Op::Push {
        members: list(),
        side,
        values: values
            .iter()
            .map(|value| value.as_bytes().to_vec())
            .collect(),
        when: When::Always,
    }
}

fn pop(side: Side, count: u64) -> Op {
    Op::Pop {
        members: list(),
        side,
        count,
    }
}

fn script(ops: impl IntoIterator<Item = Op>) -> Script {
    ops.into_iter().fold(Script::new(), Script::then)
}

/// `held` with `batch` written over it.
fn written(held: &Living, batch: WriteBatch) -> Living {
    let mut held = held.clone();
    for op in batch.into_ops() {
        match op {
            KvOp::Put {
                key,
                value,
                lifetime,
            } => {
                let _old = held.insert(key, (value, lifetime));
            }
            KvOp::Delete { key } => {
                let _old = held.remove(&key);
            }
        }
    }
    held
}

/// The values of the list, in order, and the count its head holds.
fn read(keys: &Living) -> (Vec<Vec<u8>>, Option<Vec<u8>>) {
    let values = keys
        .iter()
        .filter(|(key, _)| key.starts_with(list().prefix()))
        .map(|(_, (value, _))| value.clone())
        .collect();
    let count = keys.get(list().head()).map(|(count, _)| count.clone());
    (values, count)
}

fn texts(values: &[&str]) -> Vec<Vec<u8>> {
    values
        .iter()
        .map(|value| value.as_bytes().to_vec())
        .collect()
}

#[test]
fn pushes_keep_list_order() {
    let (batch, answers) = run_at(
        &script([
            push(Side::Back, &["b", "c"]),
            push(Side::Front, &["a", "z"]),
            push(Side::Back, &["d"]),
        ]),
        &Living::new(),
        0,
    )
    .unwrap();
    assert_eq!(
        answers,
        [Answer::Integer(2), Answer::Integer(4), Answer::Integer(5)]
    );
    let held = written(&Living::new(), batch);
    assert_eq!(
        read(&held),
        (texts(&["z", "a", "b", "c", "d"]), Some(b"5".to_vec()))
    );
}

#[test]
fn pops_take_from_their_end() {
    let (batch, _) = run_at(
        &script([push(Side::Back, &["a", "b", "c", "d"])]),
        &Living::new(),
        0,
    )
    .unwrap();
    let held = written(&Living::new(), batch);
    let (popped, answers) = run_at(
        &script([pop(Side::Front, 1), pop(Side::Back, 2), pop(Side::Back, 9)]),
        &held,
        0,
    )
    .unwrap();
    assert_eq!(
        answers,
        [
            Answer::Values(texts(&["a"])),
            Answer::Values(texts(&["d", "c"])),
            Answer::Values(texts(&["b"])),
        ]
    );
    assert_eq!(read(&written(&held, popped)), (Vec::new(), None), "gone");
}

#[test]
fn a_push_when_present_needs_the_list() {
    let only = Op::Push {
        members: list(),
        side: Side::Back,
        values: texts(&["a"]),
        when: When::Present,
    };
    let (batch, answers) = run_at(&script([only.clone()]), &Living::new(), 0).unwrap();
    assert_eq!(answers, [Answer::Integer(0)]);
    assert!(batch.into_ops().next().is_none());
    let (_, then) = run_at(&script([push(Side::Back, &["a"]), only]), &Living::new(), 0).unwrap();
    assert_eq!(then, [Answer::Integer(1), Answer::Integer(2)]);
}

#[test]
fn a_pop_of_nothing_takes_nothing() {
    let (batch, answers) = run_at(&script([pop(Side::Front, 3)]), &Living::new(), 0).unwrap();
    assert_eq!(answers, [Answer::Values(Vec::new())]);
    assert!(batch.into_ops().next().is_none());
}

#[test]
fn an_end_that_runs_out_spaces_the_list_again() {
    let at = |place: u64| list().member(&place.to_be_bytes()).key().to_vec();
    let held: Living = [
        (list().head().to_vec(), (b"2".to_vec(), Lifetime::Lasting)),
        (at(3), (b"a".to_vec(), Lifetime::Lasting)),
        (at(u64::MAX - 3), (b"b".to_vec(), Lifetime::Lasting)),
    ]
    .into();
    let (batch, answers) = run_at(
        &script([push(Side::Front, &["x"]), push(Side::Back, &["y"])]),
        &held,
        0,
    )
    .unwrap();
    assert_eq!(answers, [Answer::Integer(3), Answer::Integer(4)]);
    let after = written(&held, batch);
    assert_eq!(
        read(&after),
        (texts(&["x", "a", "b", "y"]), Some(b"4".to_vec()))
    );
    let places: Vec<u64> = after
        .keys()
        .filter_map(|key| key.strip_prefix(list().prefix()))
        .map(|name| u64::from_be_bytes(name.try_into().unwrap()))
        .collect();
    assert!(
        places.windows(2).all(|pair| pair[1] - pair[0] == GAP),
        "{places:?}"
    );
    assert!(places.contains(&MIDDLE), "{places:?}");
}

#[test]
fn a_list_head_that_is_not_a_count_fails() {
    let held: Living = [(b"l".to_vec(), (b"x".to_vec(), Lifetime::Lasting))].into();
    assert_eq!(
        run_at(&script([push(Side::Back, &["a"])]), &held, 0),
        Err(Failure::NotInteger(b"l".to_vec()))
    );
    assert_eq!(
        run_at(&script([pop(Side::Back, 1)]), &held, 0),
        Err(Failure::NotInteger(b"l".to_vec()))
    );
}

#[test]
fn a_list_left_behind_is_cleared_as_it_comes_back() {
    let at = |place: u64| list().member(&place.to_be_bytes()).key().to_vec();
    // Members of a list whose head expired.
    let held: Living = [
        (
            list().head().to_vec(),
            (
                b"1".to_vec(),
                Lifetime::Until(crate::across::Deadline::new(1)),
            ),
        ),
        (
            at(MIDDLE),
            (
                b"old".to_vec(),
                Lifetime::Until(crate::across::Deadline::new(1)),
            ),
        ),
    ]
    .into();
    let (batch, answers) = run_at(&script([push(Side::Back, &["new"])]), &held, 5).unwrap();
    assert_eq!(answers, [Answer::Integer(1)]);
    assert_eq!(
        read(&written(&held, batch)),
        (texts(&["new"]), Some(b"1".to_vec()))
    );
}

/// What a test does to a list, and to the deque that models it.
#[derive(Debug, Clone)]
enum Step {
    Push(Side, Vec<u8>),
    Pop(Side, u64),
}

fn step() -> impl Strategy<Value = Step> {
    let side = prop_oneof![Just(Side::Front), Just(Side::Back)];
    prop_oneof![
        (side.clone(), proptest::collection::vec(any::<u8>(), 0..3))
            .prop_map(|(side, value)| Step::Push(side, value)),
        (side, 0_u64..4).prop_map(|(side, count)| Step::Pop(side, count)),
    ]
}

impl Step {
    fn op(&self) -> Op {
        match self {
            Self::Push(side, value) => Op::Push {
                members: list(),
                side: *side,
                values: vec![value.clone()],
                when: When::Always,
            },
            Self::Pop(side, count) => pop(*side, *count),
        }
    }

    /// What the deque answers.
    fn model(&self, deque: &mut VecDeque<Vec<u8>>) -> Answer {
        match self {
            Self::Push(Side::Front, value) => deque.push_front(value.clone()),
            Self::Push(Side::Back, value) => deque.push_back(value.clone()),
            Self::Pop(side, count) => {
                let mut taken = Vec::new();
                for _ in 0..*count {
                    let value = match side {
                        Side::Front => deque.pop_front(),
                        Side::Back => deque.pop_back(),
                    };
                    taken.extend(value);
                }
                return Answer::Values(taken);
            }
        }
        Answer::Integer(i64::try_from(deque.len()).unwrap())
    }
}

proptest! {
    /// Steps run in scripts of a few each, on what the scripts before
    /// left, answer and leave what a deque does.
    #[test]
    fn a_list_acts_as_a_deque(
        scripts in proptest::collection::vec(proptest::collection::vec(step(), 1..5), 1..12)
    ) {
        let mut held = Living::new();
        let mut deque = VecDeque::new();
        for steps in scripts {
            let expected: Vec<Answer> = steps.iter().map(|step| step.model(&mut deque)).collect();
            let (batch, answers) = run_at(&script(steps.iter().map(Step::op)), &held, 0).unwrap();
            prop_assert_eq!(answers, expected);
            held = written(&held, batch);
            let (values, head) = read(&held);
            prop_assert_eq!(&values, &deque.iter().cloned().collect::<Vec<_>>());
            let count = (!deque.is_empty()).then(|| deque.len().to_string().into_bytes());
            prop_assert_eq!(head, count);
        }
    }
}

#[test]
fn a_push_and_a_pop_have_a_fixed_encoding() {
    let pushes = script([
        Op::Push {
            members: list(),
            side: Side::Front,
            values: texts(&["v"]),
            when: When::Present,
        },
        pop(Side::Back, 2),
    ]);
    let mut out = Vec::new();
    pushes.encode(&mut out).unwrap();
    assert_eq!(
        out,
        [
            &[
                2, 0, 0, 0, 15, 1, 0, 0, 0, b'l', 1, 3, 1, 0, 0, 0, 1, 0, 0, 0, b'v'
            ][..],
            &[16, 1, 0, 0, 0, b'l', 2],
            &2_u64.to_le_bytes(),
            &[0],
        ]
        .concat()
    );
    assert_eq!(
        Script::decode(&mut oleaph_codec::Reader::new(&out)),
        Ok(pushes)
    );
    let mut bad = out.clone();
    if let Some(byte) = bad.get_mut(10) {
        *byte = 3;
    }
    assert_eq!(
        Script::decode(&mut oleaph_codec::Reader::new(&bad)),
        Err(oleaph_codec::DecodeError::Tag(3))
    );
}
