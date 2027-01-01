//! Operations a caller picks one at a time on a [`Session`].

use std::convert::Infallible;
use std::ops::Bound;

use oleaph_codec::Order;
use oleaph_graph::Refusal;

use super::{Living, living, put};
use crate::across::Deadline;
use crate::command::body::Access;
use crate::command::script::graphing::Bare;
use crate::command::script::holding::{Held, Holding, Unread};
use crate::command::script::quota::Quota;
use crate::command::script::seek::Searched;
use crate::command::script::{Bounds, Lives, Op, Script, Session, When};
use crate::command::txn::{KvOp, WriteBatch};
use crate::lifetime::{Ends, Lifetime};
use crate::outcome::{Abort, Answer, Failure};
use crate::span::{End, Limit, Span, Spans, Window};

fn set(key: &str, value: &str) -> Op {
    Op::Put {
        key: key.as_bytes().to_vec(),
        value: value.as_bytes().to_vec(),
        when: When::Always,
        lives: Lives::AsBefore,
    }
}

fn get(key: &str) -> Op {
    Op::Get {
        key: key.as_bytes().to_vec(),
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
                ends: Ends::Never,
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
fn the_first_keys_are_those_the_session_left() {
    let mut held = living();
    let mut session = Session::new(Deadline::from_millis(7), &mut held);
    let removed = Op::Take { key: b"a".to_vec() };
    assert!(ran(&mut session, &removed).is_ok());
    assert!(ran(&mut session, &set("bb", "2")).is_ok());
    let within = (Bound::Unbounded, Bound::Included(b"bb".as_slice()));
    let mut first = |order| {
        let first: Result<_, Infallible> = session.first(order, within, 1);
        let Ok(first) = first;
        first
    };
    assert_eq!(first(Order::Ascending), [b"b"], "past the one taken");
    assert_eq!(first(Order::Descending), [b"bb"], "the one written");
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
    session.write(WriteBatch::new().put("ab", "w").delete("b"));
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

/// What a session that may do `access` to the graph of a shard that holds the
/// keys before `m` leaves, when it writes `keys` beside that.
fn left_beside(access: Option<Access>, keys: &[&str]) -> (Result<(), Unread>, Option<Abort>) {
    let (mut held, mut graph) = (
        living(),
        Bare::new(Span::new("", End::Before(b"m".to_vec())).unwrap().into()),
    );
    let session = Session::new(Deadline::from_millis(0), &mut held);
    let mut session = session.beside(&mut graph, access, &Searched::NONE);
    let writes = keys.iter().map(|key| (key.as_bytes().to_vec(), None));
    let written = session.write_beside(writes);
    let (_batch, _asked, mut beside, stopped, _printed, _wanted) = session.into_parts();
    let batch = beside.written_with(WriteBatch::new());
    let is_written = batch.ops().len() == keys.len();
    assert_eq!(is_written, written.is_ok(), "all of them or none");
    (written, stopped)
}

#[test]
fn keys_beside_the_graph_are_written_by_whom_may_write_it() {
    let write = Some(Access::Write);
    assert_eq!(left_beside(write, &["a", "b"]), (Ok(()), None));
    for (access, keys, why) in [
        (None, ["a", "b"], Abort::Ungranted),
        (Some(Access::Read), ["a", "b"], Abort::Ungranted),
        (write, ["a", "n"], Abort::Ungraphed),
    ] {
        let left = left_beside(access, &keys);
        assert_eq!(left, (Err(Unread::Ungraphed), Some(why)), "{access:?}");
    }
}

#[test]
fn a_session_that_is_stopped_goes_on_with_nothing_of_the_graph() {
    let (mut held, mut graph) = (living(), Bare::new(Spans::default()));
    let mut session = Session::new(Deadline::from_millis(0), &mut held);
    let refused = || Abort::Graph(Refusal::Absent);
    assert_eq!(session.stop(refused()), Unread::Ungraphed, "without one");
    let mut session = session.beside(&mut graph, Some(Access::Write), &Searched::NONE);
    assert_eq!(session.list_graph(None), Ok(Some(Vec::new())));
    assert_eq!(session.stop(refused()), Unread::Ungraphed);
    assert_eq!(session.stop(Abort::Redrawn), Unread::Ungraphed);
    assert_eq!(session.list_graph(None), Err(Unread::Ungraphed));
    let (_batch, _asked, _beside, stopped, _printed, _wanted) = session.into_parts();
    assert_eq!(stopped, Some(refused()), "for the first reason");
}

/// Keys as those of a map, which fail as those of a shard may.
struct Fallible(Living);

impl Holding for Fallible {
    type Error = Unread;

    fn held(&mut self, key: &[u8]) -> Result<Option<Held>, Unread> {
        let Ok(held) = self.0.held(key);
        Ok(held)
    }

    fn keys_between(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> Result<Vec<Vec<u8>>, Unread> {
        let Ok(keys) = self.0.keys_between(start, end);
        Ok(keys)
    }
}

#[test]
fn keys_beside_the_graph_are_read_as_the_session_left_them() {
    let lasting = |key: &str| (key.into(), (key.into(), Lifetime::Lasting));
    let mut held = Fallible(["a", "b"].map(lasting).into());
    let mut graph = Bare::new(Span::new("", End::Before(b"m".to_vec())).unwrap().into());
    let session = Session::new(Deadline::from_millis(0), &mut held);
    let mut session = session.beside(&mut graph, Some(Access::Write), &Searched::NONE);
    let keys = ["b", "c", "a"].map(|key| key.as_bytes().to_vec());
    let [a, b] = ["a", "b"].map(|value| Some(value.as_bytes().to_vec()));
    let before = vec![b.clone(), None, a];
    assert_eq!(session.read_beside(&keys), Ok(before));
    assert_eq!(session.toll(), 2, "a byte of each it holds");
    let writes = [
        (b"a".to_vec(), None),
        (b"c".to_vec(), Some(b"new".to_vec())),
    ];
    assert_eq!(session.write_beside(writes), Ok(()));
    let after = vec![b, Some(b"new".to_vec()), None];
    assert_eq!(session.read_beside(&keys), Ok(after));
    let past = session.read_beside(&[b"a".to_vec(), b"n".to_vec()]);
    assert_eq!(past, Err(Unread::Ungraphed), "it is not here");
    let (_batch, _asked, _beside, stopped, _printed, _wanted) = session.into_parts();
    assert_eq!(stopped, Some(Abort::Ungraphed));
}

#[test]
fn windows_beside_the_graph_are_read_as_the_session_left_them() {
    let span = |start: &str, end: &str| Span::new(start, End::Before(end.into())).unwrap();
    let lasting = |key: &str| (key.into(), (key.into(), Lifetime::Lasting));
    let mut held = Fallible(["a", "b", "c", "d"].map(lasting).into());
    let mut graph = Bare::new(Span::new("", End::Before(b"m".to_vec())).unwrap().into());
    let session = Session::new(Deadline::from_millis(0), &mut held);
    let mut session = session.beside(&mut graph, Some(Access::Write), &Searched::NONE);
    let entry = |key: &str| (key.as_bytes().to_vec(), key.as_bytes().to_vec());
    let both = [span("a", "c"), span("d", "f")].map(Window::from);
    let before = vec![vec![entry("a"), entry("b")], vec![entry("d")]];
    assert_eq!(session.windows_beside(&both, 3), Ok(Some(before)));
    assert_eq!(session.toll(), 303, "three keys, and a byte of each");
    session.ran(7, oleaph_logs::Lines::NONE);
    assert_eq!((session.toll(), session.burned()), (303, 310));
    assert_eq!(session.windows_beside(&both, 2), Ok(None));
    let writes = [("b", None), ("e", Some(b"e".to_vec()))];
    let writes = writes.map(|(key, value)| (key.as_bytes().to_vec(), value));
    assert_eq!(session.write_beside(writes), Ok(()));
    let after = vec![vec![entry("a")], vec![entry("d"), entry("e")]];
    assert_eq!(session.windows_beside(&both, 3), Ok(Some(after)));
    let first = |order, most| {
        let limit = Limit::entries(most);
        [Window::new(span("a", "f"), order, limit)]
    };
    for (order, most, wanted) in [
        (Order::Ascending, 1, vec!["a"]),
        (Order::Ascending, 2, vec!["a", "c"]),
        (Order::Descending, 1, vec!["e"]),
        (Order::Descending, 3, vec!["e", "d", "c"]),
        (Order::Descending, 9, vec!["e", "d", "c", "a"]),
    ] {
        let wanted: Vec<_> = wanted.into_iter().map(entry).collect();
        let found = session.windows_beside(&first(order, most), 9);
        assert_eq!(found, Ok(Some(vec![wanted])), "{order:?} {most}");
    }
    let past = session.windows_beside(&[span("l", "n").into()], 9);
    assert_eq!(past, Err(Unread::Ungraphed), "it is not all here");
    let (_batch, _asked, _beside, stopped, _printed, _wanted) = session.into_parts();
    assert_eq!(stopped, Some(Abort::Ungraphed));
}

#[test]
fn a_session_tells_no_more_than_it_is_asked_to_carry() {
    let mut held = Living::new();
    let mut session = Session::new(Deadline::ZERO, &mut held);
    let _set = [("a", "12"), ("b", "345")].map(|(key, value)| ran(&mut session, &set(key, value)));
    let (enough, less) = (Quota::of(2 + 3 + 2 * 32), Quota::of(2 + 3 + 2 * 32 - 1));
    let too_much = Failure::TooMuch(enough.bytes());

    let keys = ["a", "b"].map(|key| key.as_bytes().to_vec());
    let values = vec![Some(b"12".to_vec()), Some(b"345".to_vec())];
    assert_eq!(session.values_within(&keys, enough), Ok(Ok(values)));
    assert_eq!(session.values_within(&keys, less), Ok(Err(too_much)));

    let all = (Bound::Unbounded, Bound::Unbounded);
    let with_keys = Quota::of(enough.bytes() + 2);
    let Ok(entries) = session.entries_within(all, with_keys);
    assert_eq!(entries.unwrap().len(), 2);
    let short = session.entries_within(all, Quota::of(enough.bytes() + 1));
    assert_eq!(short, Ok(Err(Failure::TooMuch(with_keys.bytes()))));

    // What one that told too much wrote is not there.
    let ops = [set("c", "6"), get("a"), get("b")];
    let answered = Quota::of(enough.bytes() + 32);
    assert_eq!(
        session.run_within(&ops, enough),
        Ok(Err(Failure::TooMuch(answered.bytes())))
    );
    assert_eq!(ran(&mut session, &get("c")), Ok(Answer::Value(None)));
    let Ok(answers) = session.run_within(&ops, answered);
    assert_eq!(answers.unwrap().len(), 3);
    assert_eq!(
        ran(&mut session, &get("c")),
        Ok(Answer::Value(Some(b"6".to_vec())))
    );
}

#[test]
fn a_script_weighs_what_it_takes_to_send() {
    let script = Script::new().then(set("key", "value"));
    let mut sent = Vec::new();
    script.encode(&mut sent).unwrap();
    assert_eq!(script.weight(), sent.len());
}
