//! Members of a sorted set, as scripts score them.

use super::{Living, ops, run_at, until};
use crate::across::Deadline;
use crate::command::script::Score;
use crate::command::script::{Beat, Mark, Op, Scores, Script, When};
use crate::command::txn::KvOp;
use crate::lifetime::Lifetime;
use crate::outcome::{Answer, Failure};

fn board() -> Scores {
    Scores::new("z")
}

fn score(value: f64) -> Score {
    Score::new(value).unwrap()
}

fn mark(name: &str, mark: Mark) -> Op {
    Op::Score {
        scored: board().scored(name.as_bytes()),
        mark,
    }
}

fn put(name: &str, value: f64) -> Op {
    mark(
        name,
        Mark::Put {
            score: score(value),
            when: When::Always,
            beat: Beat::Any,
        },
    )
}

fn add(name: &str, by: f64, beat: Beat) -> Op {
    mark(
        name,
        Mark::Add {
            by: score(by),
            when: When::Always,
            beat,
        },
    )
}

fn script(ops: impl IntoIterator<Item = Op>) -> Script {
    ops.into_iter().fold(Script::new(), Script::then)
}

fn written(key: Vec<u8>, value: Vec<u8>, lifetime: Lifetime) -> KvOp {
    KvOp::Put {
        key,
        value,
        ends: lifetime.into(),
    }
}

fn head(count: &str) -> KvOp {
    written(b"z".to_vec(), count.as_bytes().to_vec(), Lifetime::Lasting)
}

fn scored(name: &str, value: f64, lifetime: Lifetime) -> KvOp {
    written(
        board().scored(name.as_bytes()).key().to_vec(),
        score(value).encode().to_vec(),
        lifetime,
    )
}

fn ranked(name: &str, value: f64, lifetime: Lifetime) -> KvOp {
    written(
        board().ranked(score(value), name.as_bytes()),
        Vec::new(),
        lifetime,
    )
}

fn unranked(name: &str, value: f64) -> KvOp {
    KvOp::Delete {
        key: board().ranked(score(value), name.as_bytes()),
    }
}

fn encoded(value: f64) -> Answer {
    Answer::Value(Some(score(value).encode().to_vec()))
}

/// What running `ops` on nothing leaves, lasting.
fn kept(ops: impl IntoIterator<Item = Op>) -> Living {
    let (batch, _) = run_at(&script(ops), &Living::new(), 0).unwrap();
    super::ops(batch)
        .into_iter()
        .filter_map(|op| match op {
            KvOp::Put { key, value, ends } => {
                Some((key, (value, ends.counted_from(Deadline::ZERO))))
            }
            KvOp::Delete { .. } => None,
        })
        .collect()
}

#[test]
fn members_sort_by_their_scores() {
    let (batch, answers) = run_at(
        &script([put("b", 2.0), put("a", 1.0), put("c", -3.5)]),
        &Living::new(),
        0,
    )
    .unwrap();
    assert_eq!(answers, vec![Answer::Integer(1); 3], "all added");
    let held = ops(batch);
    assert_eq!(held.first(), Some(&head("3")), "counted once each");
    let ranks: Vec<_> = held
        .iter()
        .filter_map(|op| match op {
            KvOp::Put { key, .. } => board().read_ranked(key),
            KvOp::Delete { .. } => None,
        })
        .map(|(score, name)| (score.get(), name.to_vec()))
        .collect();
    assert_eq!(
        ranks,
        [
            (-3.5, b"c".to_vec()),
            (1.0, b"a".to_vec()),
            (2.0, b"b".to_vec())
        ],
        "the keys in score order"
    );
}

#[test]
fn a_new_score_moves_the_member() {
    let before = kept([put("a", 1.0)]);
    let (batch, answers) = run_at(&script([put("a", 5.0)]), &before, 0).unwrap();
    assert_eq!(answers, [Answer::Integer(2)], "changed");
    assert_eq!(
        ops(batch),
        [
            head("1"),
            scored("a", 5.0, Lifetime::Lasting),
            unranked("a", 1.0),
            ranked("a", 5.0, Lifetime::Lasting),
        ]
    );
    let (batch_2, answers_2) = run_at(&script([put("a", 1.0)]), &before, 0).unwrap();
    assert_eq!(answers_2, [Answer::Integer(0)], "the same score");
    assert!(batch_2.is_empty(), "writes nothing");
}

#[test]
fn scores_are_put_as_their_conditions_say() {
    let before = kept([put("a", 3.0)]);
    let put_if = |name: &str, value: f64, when: When, beat: Beat| {
        mark(
            name,
            Mark::Put {
                score: score(value),
                when,
                beat,
            },
        )
    };
    let answer = |op: Op| run_at(&script([op]), &before, 0).unwrap().1;
    assert_eq!(
        answer(put_if("a", 4.0, When::Absent, Beat::Any)),
        [Answer::Integer(0)]
    );
    assert_eq!(
        answer(put_if("b", 4.0, When::Present, Beat::Any)),
        [Answer::Integer(0)]
    );
    assert_eq!(
        answer(put_if("a", 2.0, When::Always, Beat::Higher)),
        [Answer::Integer(0)]
    );
    assert_eq!(
        answer(put_if("a", 4.0, When::Always, Beat::Higher)),
        [Answer::Integer(2)]
    );
    assert_eq!(
        answer(put_if("a", 4.0, When::Always, Beat::Lower)),
        [Answer::Integer(0)]
    );
    assert_eq!(
        answer(put_if("a", 2.0, When::Always, Beat::Lower)),
        [Answer::Integer(2)]
    );
    assert_eq!(
        answer(put_if("b", 1.0, When::Always, Beat::Higher)),
        [Answer::Integer(1)],
        "a new member takes any score"
    );
}

#[test]
fn scores_add_up() {
    let before = kept([put("a", 1.5)]);
    let (batch, answers) = run_at(
        &script([add("a", 2.0, Beat::Any), add("b", -1.0, Beat::Any)]),
        &before,
        0,
    )
    .unwrap();
    assert_eq!(answers, [encoded(3.5), encoded(-1.0)]);
    assert_eq!(
        ops(batch),
        [
            head("2"),
            scored("a", 3.5, Lifetime::Lasting),
            scored("b", -1.0, Lifetime::Lasting),
            ranked("b", -1.0, Lifetime::Lasting),
            unranked("a", 1.5),
            ranked("a", 3.5, Lifetime::Lasting),
        ]
    );
    let (_, answers_2) = run_at(&script([add("a", -1.0, Beat::Higher)]), &before, 0).unwrap();
    assert_eq!(answers_2, [Answer::Value(None)], "not higher, not written");
    let (_, answers_same) = run_at(&script([add("a", 0.0, Beat::Higher)]), &before, 0).unwrap();
    assert_eq!(
        answers_same,
        [Answer::Value(None)],
        "the same score is not higher"
    );
    let (_, answers_lower) = run_at(&script([add("a", 0.0, Beat::Lower)]), &before, 0).unwrap();
    assert_eq!(answers_lower, [Answer::Value(None)], "nor lower");
    let (batch_3, answers_3) = run_at(&script([add("a", 0.0, Beat::Any)]), &before, 0).unwrap();
    assert_eq!(answers_3, [encoded(1.5)]);
    assert!(batch_3.is_empty(), "adding nothing writes nothing");
    let infinite = kept([put("a", f64::INFINITY)]);
    assert_eq!(
        run_at(
            &script([add("a", f64::NEG_INFINITY, Beat::Any)]),
            &infinite,
            0
        ),
        Err(Failure::NotANumber(board().scored(b"a").key().to_vec()))
    );
}

#[test]
fn taking_a_member_takes_both_its_keys() {
    let before = kept([put("a", 1.0), put("b", 2.0)]);
    let take = |name| mark(name, Mark::Take);
    let (batch, answers) = run_at(&script([take("a"), take("x")]), &before, 0).unwrap();
    assert_eq!(answers, [Answer::Integer(1), Answer::Integer(0)]);
    assert_eq!(
        ops(batch),
        [
            head("1"),
            KvOp::Delete {
                key: board().scored(b"a").key().to_vec()
            },
            unranked("a", 1.0),
        ]
    );
    let (batch_2, _) = run_at(&script([take("a"), take("b")]), &before, 0).unwrap();
    assert_eq!(
        ops(batch_2).first(),
        Some(&KvOp::Delete { key: b"z".to_vec() }),
        "the last member takes the head"
    );
}

#[test]
fn a_score_reads_as_it_was_put() {
    let before = kept([put("a", -0.25)]);
    let (batch, answers) = run_at(
        &script([mark("a", Mark::Get), mark("b", Mark::Get)]),
        &before,
        0,
    )
    .unwrap();
    assert_eq!(answers, [encoded(-0.25), Answer::Value(None)]);
    assert!(batch.is_empty());
}

#[test]
fn members_live_and_go_with_their_head() {
    let mut before = kept([put("a", 1.0)]);
    if let Some((_, lifetime)) = before.get_mut(&b"z"[..]) {
        *lifetime = until(5);
    }
    let (batch, _) = run_at(&script([put("b", 2.0)]), &before, 4).unwrap();
    assert_eq!(
        ops(batch),
        [
            written(b"z".to_vec(), b"2".to_vec(), until(5)),
            scored("b", 2.0, until(5)),
            ranked("b", 2.0, until(5)),
        ],
        "a new member lives as long as the head"
    );
    let (_, answers) = run_at(&script([mark("a", Mark::Get)]), &before, 5).unwrap();
    assert_eq!(answers, [Answer::Value(None)], "gone with the head");
    let (batch_2, _) = run_at(&script([put("b", 2.0)]), &before, 5).unwrap();
    assert_eq!(
        ops(batch_2),
        [
            head("1"),
            KvOp::Delete {
                key: board().scored(b"a").key().to_vec()
            },
            scored("b", 2.0, Lifetime::Lasting),
            unranked("a", 1.0),
            ranked("b", 2.0, Lifetime::Lasting),
        ],
        "what the old set left is cleared"
    );
}

#[test]
fn a_member_that_holds_no_score_fails() {
    let mut before = kept([put("a", 1.0)]);
    let _replaced = before.insert(
        board().scored(b"a").key().to_vec(),
        (b"x".to_vec(), Lifetime::Lasting),
    );
    assert_eq!(
        run_at(&script([mark("a", Mark::Get)]), &before, 0),
        Err(Failure::NotANumber(board().scored(b"a").key().to_vec()))
    );
}

#[test]
fn ranked_keys_read_back() {
    let set = board();
    assert_eq!(set.scored(b"ann").name(), b"ann");
    assert_eq!(set.scored(b"ann").scores(), set);
    assert_eq!(set.ranks(), b"z\0s");
    assert_eq!(set.ranks_end(), b"z\0t");
    let key = set.ranked(score(2.0), b"ann");
    assert!(set.ranks() < key && key < set.ranks_end());
    assert_eq!(set.read_ranked(&key), Some((score(2.0), &b"ann"[..])));
    assert_eq!(set.read_ranked(b"z\0s\x01"), None, "too short");
    assert_eq!(
        set.read_ranked(set.scored(b"ann").key()),
        None,
        "not ranked"
    );
}

#[test]
fn score_bounds_hold_the_members_within() {
    use std::ops::Bound::{Excluded, Included, Unbounded};
    let set = board();
    let two = score(2.0);
    let keys = |value: f64| {
        [
            set.ranked(score(value), b""),
            set.ranked(score(value), b"\xff\xff"),
        ]
    };
    let within =
        |low, high, key: &[u8]| set.start(low).as_slice() <= key && key < set.end(high).as_slice();
    for key in keys(2.0) {
        assert!(within(Included(two), Included(two), &key));
        assert!(!within(Excluded(two), Unbounded, &key));
        assert!(!within(Unbounded, Excluded(two), &key));
        assert!(within(Unbounded, Unbounded, &key));
    }
    let next = f64::from_bits(2.0_f64.to_bits() + 1);
    for key in keys(next) {
        assert!(within(Excluded(two), Unbounded, &key), "the next score up");
        assert!(!within(Unbounded, Included(two), &key));
    }
    let top = score(f64::INFINITY);
    assert!(within(Included(top), Included(top), &set.ranked(top, b"a")));
    assert!(set.end(Included(top)) <= set.ranks_end());
    assert_eq!(set.start(Unbounded), set.ranks());
    assert_eq!(set.end(Unbounded), set.ranks_end());
}

#[test]
fn only_a_strictly_better_score_beats_one_held() {
    let (one, two) = (Some(score(1.0)), score(2.0));
    assert!(Beat::Higher.admits(one, two) && !Beat::Higher.admits(Some(two), two));
    assert!(Beat::Lower.admits(Some(two), score(1.0)) && !Beat::Lower.admits(Some(two), two));
    assert!(Beat::Any.admits(Some(two), two));
    assert!(
        Beat::Higher.admits(None, score(-1.0)),
        "a new member takes any"
    );
}
