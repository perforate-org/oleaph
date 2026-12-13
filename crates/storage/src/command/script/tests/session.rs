//! Operations a caller picks one at a time on a [`Session`].

use std::convert::Infallible;
use std::ops::Bound;

use super::{Living, living, put};
use crate::across::Deadline;
use crate::command::batch::KvOp;
use crate::command::script::{Bounds, Lives, Op, Session, When};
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
    let mut session = Session::new(Deadline::new(0), &mut held);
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
    assert_eq!(session.now(), Deadline::new(0));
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
    let mut session = Session::new(Deadline::new(7), &mut held);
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
