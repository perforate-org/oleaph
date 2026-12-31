//! Lists edited by [`Op::List`], against a deque.

use std::collections::VecDeque;

use proptest::prelude::*;

use super::{Living, run_at};
use crate::command::script::members::list::{GAP, MIDDLE};
use crate::command::script::{Edit, Members, Op, Script, Side, When};
use crate::command::txn::{KvOp, WriteBatch};
use crate::lifetime::Lifetime;
use crate::outcome::{Answer, Failure};

fn list() -> Members {
    Members::new("l")
}

/// `edit` on the list `l`.
fn edit(edit: Edit) -> Op {
    Op::List {
        members: list(),
        edit,
    }
}

fn push(side: Side, values: &[&str]) -> Op {
    edit(Edit::Push {
        side,
        values: values
            .iter()
            .map(|value| value.as_bytes().to_vec())
            .collect(),
        when: When::Always,
    })
}

fn pop(side: Side, count: u64) -> Op {
    edit(Edit::Pop { side, count })
}

fn script(ops: impl IntoIterator<Item = Op>) -> Script {
    ops.into_iter().fold(Script::new(), Script::then)
}

/// `held` with `batch` written over it.
pub(super) fn written(held: &Living, batch: WriteBatch) -> Living {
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
    let only = edit(Edit::Push {
        side: Side::Back,
        values: texts(&["a"]),
        when: When::Present,
    });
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
                Lifetime::Until(crate::across::Deadline::from_millis(1)),
            ),
        ),
        (
            at(MIDDLE),
            (
                b"old".to_vec(),
                Lifetime::Until(crate::across::Deadline::from_millis(1)),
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
    Overwrite(i64, Vec<u8>),
    Insert(Side, Vec<u8>, Vec<u8>),
    Remove(i64, Vec<u8>),
    Trim(i64, i64),
    Move(Side, Side),
}

fn step() -> impl Strategy<Value = Step> {
    let side = || prop_oneof![Just(Side::Front), Just(Side::Back)];
    // Few values, so members often hold the same one.
    let value = || proptest::collection::vec(0_u8..3, 0..2);
    prop_oneof![
        3 => (side(), value()).prop_map(|(side, value)| Step::Push(side, value)),
        1 => (side(), 0_u64..4).prop_map(|(side, count)| Step::Pop(side, count)),
        1 => (-5_i64..5, value()).prop_map(|(index, value)| Step::Overwrite(index, value)),
        1 => (side(), value(), value()).prop_map(|(side, pivot, value)| Step::Insert(side, pivot, value)),
        1 => (-3_i64..3, value()).prop_map(|(count, value)| Step::Remove(count, value)),
        1 => (-6_i64..6, -6_i64..6).prop_map(|(start, stop)| Step::Trim(start, stop)),
        1 => (side(), side()).prop_map(|(from, to)| Step::Move(from, to)),
    ]
}

/// Where `index` falls in a deque of `length`, as Redis counts.
fn place(index: i64, length: usize) -> Option<usize> {
    let length = i64::try_from(length).unwrap();
    let at = if index < 0 {
        length.checked_add(index)?
    } else {
        index
    };
    (0..length)
        .contains(&at)
        .then(|| usize::try_from(at).unwrap())
}

impl Step {
    fn op(&self) -> Op {
        edit(match self {
            Self::Push(side, value) => Edit::Push {
                side: *side,
                values: vec![value.clone()],
                when: When::Always,
            },
            Self::Pop(side, count) => Edit::Pop {
                side: *side,
                count: *count,
            },
            Self::Overwrite(index, value) => Edit::Overwrite {
                index: *index,
                value: value.clone(),
            },
            Self::Insert(side, pivot, value) => Edit::Insert {
                side: *side,
                pivot: pivot.clone(),
                value: value.clone(),
            },
            Self::Remove(count, value) => Edit::Remove {
                count: *count,
                value: value.clone(),
            },
            Self::Trim(start, stop) => Edit::Trim {
                start: *start,
                stop: *stop,
            },
            Self::Move(from, to) => Edit::Move {
                from: *from,
                to: list(),
                side: *to,
            },
        })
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
            Self::Overwrite(index, value) => {
                if deque.is_empty() {
                    return Answer::Integer(-1);
                }
                let Some(at) = place(*index, deque.len()) else {
                    return Answer::Integer(0);
                };
                deque[at] = value.clone();
                return Answer::Integer(1);
            }
            Self::Insert(side, pivot, value) => {
                if deque.is_empty() {
                    return Answer::Integer(0);
                }
                let Some(at) = deque.iter().position(|held| held == pivot) else {
                    return Answer::Integer(-1);
                };
                let at = match side {
                    Side::Front => at,
                    Side::Back => at.checked_add(1).unwrap(),
                };
                deque.insert(at, value.clone());
            }
            Self::Remove(count, value) => {
                let mut matching: Vec<usize> =
                    (0..deque.len()).filter(|at| deque[*at] == *value).collect();
                if *count < 0 {
                    matching.reverse();
                }
                if *count != 0 {
                    matching.truncate(usize::try_from(count.unsigned_abs()).unwrap());
                }
                matching.sort_unstable();
                for at in matching.iter().rev() {
                    let _gone = deque.remove(*at);
                }
                return Answer::Integer(i64::try_from(matching.len()).unwrap());
            }
            Self::Trim(start, stop) => return trim(deque, *start, *stop),
            Self::Move(from, to) => {
                let value = match from {
                    Side::Front => deque.pop_front(),
                    Side::Back => deque.pop_back(),
                };
                if let Some(value) = &value {
                    match to {
                        Side::Front => deque.push_front(value.clone()),
                        Side::Back => deque.push_back(value.clone()),
                    }
                }
                return Answer::Value(value);
            }
        }
        Answer::Integer(i64::try_from(deque.len()).unwrap())
    }
}

/// What `LTRIM start stop` does to a deque, and the number it removes.
fn trim(deque: &mut VecDeque<Vec<u8>>, start: i64, stop: i64) -> Answer {
    let length = i64::try_from(deque.len()).unwrap();
    let from = |index: i64| {
        if index < 0 {
            length.checked_add(index).unwrap()
        } else {
            index
        }
    };
    let first = from(start).max(0);
    let last = from(stop).min(length.checked_sub(1).unwrap());
    let before = deque.len();
    if first > last || first >= length {
        deque.clear();
    } else {
        deque.truncate(usize::try_from(last.checked_add(1).unwrap()).unwrap());
        let _dropped = deque.drain(..usize::try_from(first).unwrap());
    }
    Answer::Integer(i64::try_from(before.checked_sub(deque.len()).unwrap()).unwrap())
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
        edit(Edit::Push {
            side: Side::Front,
            values: texts(&["v"]),
            when: When::Present,
        }),
        pop(Side::Back, 2),
    ]);
    let mut out = Vec::new();
    pushes.encode(&mut out).unwrap();
    assert_eq!(
        out,
        [
            &[
                2, 0, 0, 0, 15, 1, 0, 0, 0, b'l', 1, 1, 3, 1, 0, 0, 0, 1, 0, 0, 0, b'v'
            ][..],
            &[15, 1, 0, 0, 0, b'l', 2, 2],
            &2_u64.to_le_bytes(),
            &[0],
            &(1_u64 << 30).to_le_bytes(),
        ]
        .concat()
    );
    assert_eq!(
        Script::decode(&mut oleaph_codec::Reader::new(&out)),
        Ok(pushes)
    );
    let mut bad = out.clone();
    if let Some(byte) = bad.get_mut(10) {
        *byte = 8;
    }
    assert_eq!(
        Script::decode(&mut oleaph_codec::Reader::new(&bad)),
        Err(oleaph_codec::DecodeError::Tag(8))
    );
    let mut bad_side = out.clone();
    if let Some(byte) = bad_side.get_mut(11) {
        *byte = 3;
    }
    assert_eq!(
        Script::decode(&mut oleaph_codec::Reader::new(&bad_side)),
        Err(oleaph_codec::DecodeError::Tag(3))
    );
}

#[test]
fn a_move_joins_another_list() {
    let other = Members::new("m");
    let moving = edit(Edit::Move {
        from: Side::Back,
        to: other.clone(),
        side: Side::Front,
    });
    let (batch, answers) = run_at(
        &script([
            push(Side::Back, &["a", "b"]),
            moving.clone(),
            moving.clone(),
            moving,
        ]),
        &Living::new(),
        0,
    )
    .unwrap();
    assert_eq!(
        answers[1..],
        [
            Answer::Value(Some(b"b".to_vec())),
            Answer::Value(Some(b"a".to_vec())),
            Answer::Value(None),
        ]
    );
    let held = written(&Living::new(), batch);
    let moved: Vec<Vec<u8>> = held
        .iter()
        .filter(|(key, _)| key.starts_with(other.prefix()))
        .map(|(_, (value, _))| value.clone())
        .collect();
    assert_eq!(moved, texts(&["a", "b"]));
    assert_eq!(read(&held), (Vec::new(), None));
}

#[test]
fn an_insert_between_neighbours_with_no_room_spaces_the_list() {
    let at = |place: u64| list().member(&place.to_be_bytes()).key().to_vec();
    let held: Living = [
        (list().head().to_vec(), (b"2".to_vec(), Lifetime::Lasting)),
        (at(MIDDLE), (b"a".to_vec(), Lifetime::Lasting)),
        (at(MIDDLE + 1), (b"b".to_vec(), Lifetime::Lasting)),
    ]
    .into();
    let insert = edit(Edit::Insert {
        side: Side::Back,
        pivot: b"a".to_vec(),
        value: b"x".to_vec(),
    });
    let (batch, answers) = run_at(&script([insert]), &held, 0).unwrap();
    assert_eq!(answers, [Answer::Integer(3)]);
    assert_eq!(
        read(&written(&held, batch)),
        (texts(&["a", "x", "b"]), Some(b"3".to_vec()))
    );
}

#[test]
fn indexes_count_from_either_end() {
    use crate::command::script::members::list::within;
    assert_eq!(within(0, 5), Some(0));
    assert_eq!(within(4, 5), Some(4));
    assert_eq!(within(5, 5), None);
    assert_eq!(within(-1, 5), Some(4));
    assert_eq!(within(-5, 5), Some(0));
    assert_eq!(within(-6, 5), None);
    assert_eq!(within(0, 0), None);
}

#[test]
fn a_move_fits_only_a_span_holding_both_lists() {
    use crate::span::{End, Span, Spans};
    let moving = script([edit(Edit::Move {
        from: Side::Back,
        to: Members::new("m"),
        side: Side::Front,
    })]);
    let both = Span::new("l", End::Before(b"n".to_vec())).unwrap();
    assert!(moving.fits(&Spans::from(&both)));
    let one = Span::new("l", End::Before(b"m".to_vec())).unwrap();
    assert!(
        !moving.fits(&Spans::from(&one)),
        "the other list lies past the span"
    );
}

#[test]
fn trims_count_as_redis_counts() {
    use crate::command::script::members::list::trimmed;
    assert_eq!(trimmed(0, -1, 5), (0, 0));
    assert_eq!(trimmed(1, 2, 5), (1, 2));
    assert_eq!(trimmed(2, 2, 5), (2, 2));
    assert_eq!(trimmed(-2, -1, 5), (3, 0));
    assert_eq!(trimmed(0, 9, 5), (0, 0));
    assert_eq!(trimmed(3, 1, 5), (5, 0));
    assert_eq!(trimmed(5, 9, 5), (5, 0));
    assert_eq!(trimmed(-9, -7, 5), (5, 0));
    assert_eq!(trimmed(-9, 0, 5), (0, 4));
    assert_eq!(trimmed(0, 0, 0), (0, 0));
}

#[test]
fn list_edits_have_a_fixed_encoding() {
    let edits = script([
        edit(Edit::Overwrite {
            index: -1,
            value: b"v".to_vec(),
        }),
        edit(Edit::Insert {
            side: Side::Back,
            pivot: b"p".to_vec(),
            value: b"v".to_vec(),
        }),
        edit(Edit::Remove {
            count: 2,
            value: b"v".to_vec(),
        }),
        edit(Edit::Trim { start: 1, stop: -2 }),
        edit(Edit::Move {
            from: Side::Front,
            to: Members::new("m"),
            side: Side::Back,
        }),
    ]);
    let mut out = Vec::new();
    edits.encode(&mut out).unwrap();
    let head = |tag: u8| [15, 1, 0, 0, 0, b'l', tag];
    assert_eq!(
        out,
        [
            &[5, 0, 0, 0][..],
            &head(3),
            &(-1_i64).to_le_bytes(),
            &[1, 0, 0, 0, b'v'],
            &head(4),
            &[2, 1, 0, 0, 0, b'p', 1, 0, 0, 0, b'v'],
            &head(5),
            &2_i64.to_le_bytes(),
            &[1, 0, 0, 0, b'v'],
            &head(6),
            &1_i64.to_le_bytes(),
            &(-2_i64).to_le_bytes(),
            &head(7),
            &[1, 1, 0, 0, 0, b'm', 2],
            &[0],
            &(1_u64 << 30).to_le_bytes(),
        ]
        .concat()
    );
    assert_eq!(
        Script::decode(&mut oleaph_codec::Reader::new(&out)),
        Ok(edits)
    );
}
