//! Operations a caller picks one at a time on a [`Session`].

use std::convert::Infallible;
use std::ops::Bound;

use super::{Living, living, put};
use crate::across::Deadline;
use crate::command::script::{Bounds, Lives, Op, Session, When};
use crate::command::txn::KvOp;
use crate::lifetime::Lifetime;
use crate::outcome::{Answer, Failure};

fn set(key: &str, value: &str) -> Op {
    Op::Put {
        key: key.as_bytes().to_vec(),
        value: value.as_bytes().to_vec(),
        when: When::Always,
        lives: Lives::AsBefore,
    }
}

fn add(key: &str, by: i64) -> Op {
    Op::Add {
        key: key.as_bytes().to_vec(),
        by,
        within: Bounds::new(i64::MIN, i64::MAX).unwrap(),
    }
}

fn ran(session: &mut Session<'_, Living>, op: &Op) -> Result<Answer, Failure> {
    let ran: Result<_, Infallible> = session.run(op);
    let Ok(ran) = ran;
    ran
}

fn entries(
    session: &mut Session<'_, Living>,
    start: Bound<&[u8]>,
    end: Bound<&[u8]>,
) -> Vec<(Vec<u8>, Vec<u8>)> {
    let entries: Result<_, Infallible> = session.entries(start, end);
    let Ok(entries) = entries;
    entries
}

#[test]
fn each_operation_sees_those_before_and_a_failure_ends_nothing() {
    let mut held = living();
    let mut session = Session::new(Deadline::ZERO, &mut held);
    assert_eq!(ran(&mut session, &set("z", "x")), Ok(Answer::Value(None)));
    assert_eq!(
        ran(&mut session, &add("z", 1)),
        Err(Failure::NotInteger(b"z".to_vec())),
        "the write before is seen"
    );
    assert_eq!(
        ran(&mut session, &add("n", 2)),
        Ok(Answer::Integer(2)),
        "the session goes on after a failure"
    );
    assert_eq!(session.now(), Deadline::ZERO);
    let ops: Vec<KvOp> = session.into_batch().into_ops().collect();
    assert_eq!(
        ops,
        [
            put("n", "2"),
            KvOp::Put {
                key: b"z".to_vec(),
                value: b"x".to_vec(),
                lifetime: Lifetime::Lasting,
            },
        ],
        "the failed add wrote nothing"
    );
}

#[test]
fn entries_are_the_keys_living_now_as_the_session_left_them() {
    let mut held = living();
    let mut session = Session::new(Deadline::from_millis(7), &mut held);
    let removed = Op::Take { key: b"a".to_vec() };
    assert!(ran(&mut session, &removed).is_ok());
    assert!(ran(&mut session, &set("bb", "2")).is_ok());
    assert_eq!(
        entries(&mut session, Bound::Unbounded, Bound::Unbounded),
        [
            (b"b".to_vec(), b"1".to_vec()),
            (b"bb".to_vec(), b"2".to_vec())
        ],
        "a taken, c expired at 5, bb written"
    );
    let entries: Result<_, Infallible> = session.entries(
        Bound::Excluded(b"b".as_slice()),
        Bound::Included(b"c".as_slice()),
    );
    let Ok(entries) = entries;
    assert_eq!(entries, [(b"bb".to_vec(), b"2".to_vec())], "within bounds");
}

#[test]
fn a_run_of_ops_that_fails_undoes_its_own_writes_and_no_others() {
    let mut held = living();
    let mut session = Session::new(Deadline::ZERO, &mut held);
    assert!(ran(&mut session, &set("k", "1")).is_ok());
    let failing = [set("k", "2"), set("m", "x"), add("m", 1)];
    let all: Result<_, Infallible> = session.run_all(&failing);
    assert_eq!(all, Ok(Err(Failure::NotInteger(b"m".to_vec()))));
    let cleared = Op::Clear {
        members: crate::command::script::Members::new("x"),
    };
    let fine: Result<_, Infallible> = session.run_all(&[add("k", 1), cleared]);
    assert!(matches!(fine, Ok(Ok(answers)) if answers.len() == 2));
    let ops: Vec<KvOp> = session.into_batch().into_ops().collect();
    assert_eq!(
        ops,
        [put("k", "2"), KvOp::Delete { key: b"x".to_vec() }],
        "the failed run left k as it was, and wrote no m"
    );
}

#[test]
fn reads_see_writes_and_batches_applied_to_the_session() {
    let mut held = living();
    let mut session = Session::new(Deadline::from_millis(7), &mut held);
    session.write(
        crate::command::txn::WriteBatch::new()
            .put("ab", "w")
            .delete("b"),
    );
    let value: Result<_, Infallible> = session.value(b"ab");
    assert_eq!(value, Ok(Some(b"w".to_vec())));
    let expired: Result<_, Infallible> = session.value(b"c");
    assert_eq!(expired, Ok(None), "c died at 5");
    let all = (Bound::Unbounded, Bound::Unbounded);
    let count: Result<_, Infallible> = session.count(all.0, all.1);
    assert_eq!(count, Ok(3), "a, ab and c, which a holding counts as held");
    let keys: Result<_, Infallible> = session.keys(all.0, all.1, 0, 2);
    assert_eq!(keys, Ok(vec![b"a".to_vec(), b"ab".to_vec()]));
    let later: Result<_, Infallible> = session.keys(all.0, all.1, 1, 1);
    assert_eq!(later, Ok(vec![b"ab".to_vec()]));
}

#[test]
fn a_session_shows_its_moment() {
    let mut held = living();
    let session = Session::new(Deadline::from_millis(7), &mut held);
    let shown = format!("{session:?}");
    assert!(
        shown.starts_with("Session") && shown.contains('7'),
        "{shown}"
    );
}

#[test]
fn a_forgotten_session_sees_the_keys_as_it_began() {
    let mut held = living();
    let mut session = Session::new(Deadline::ZERO, &mut held);
    assert!(!session.has_written());
    assert!(ran(&mut session, &set("n", "5")).is_ok());
    assert!(session.has_written());
    session.forget();
    assert!(!session.has_written(), "forgotten");
    assert_eq!(
        ran(&mut session, &add("n", 2)),
        Ok(Answer::Integer(2)),
        "the forgotten write is not seen"
    );
    let ops: Vec<KvOp> = session.into_batch().into_ops().collect();
    assert_eq!(ops, [put("n", "2")], "only what ran after is written");
}
