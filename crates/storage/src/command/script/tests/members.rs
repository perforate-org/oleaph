//! Members counted under a head, as scripts run on them.

use super::{Living, ops, put, put_for, run_at, until};
use crate::across::Deadline;
use crate::command::script::{Act, Bounds, Ends, Members, Op, Renew, Script, When};
use crate::command::txn::KvOp;
use crate::lifetime::Lifetime;
use crate::outcome::{Answer, Failure};
use crate::span::{End, Span, Spans};

fn fields() -> Members {
    Members::new("h")
}

fn act(name: &str, act: Act) -> Op {
    Op::Member {
        member: fields().member(name.as_bytes()),
        act,
    }
}

fn set(name: &str, value: &str) -> Op {
    act(
        name,
        Act::Put {
            value: value.as_bytes().to_vec(),
            when: When::Always,
        },
    )
}

fn holding(pairs: &[(&str, &str, Lifetime)]) -> Living {
    pairs
        .iter()
        .map(|(key, value, lifetime)| {
            (
                key.as_bytes().to_vec(),
                (value.as_bytes().to_vec(), *lifetime),
            )
        })
        .collect()
}

fn delete(key: &str) -> KvOp {
    KvOp::Delete {
        key: key.as_bytes().to_vec(),
    }
}

fn script(ops: impl IntoIterator<Item = Op>) -> Script {
    ops.into_iter().fold(Script::new(), Script::then)
}

#[test]
fn members_are_counted_in_their_head() {
    let (batch, answers) = run_at(
        &script([set("a", "1"), set("b", "2"), set("a", "3")]),
        &Living::new(),
        0,
    )
    .unwrap();
    assert_eq!(
        answers,
        [
            Answer::Value(None),
            Answer::Value(None),
            Answer::Value(Some(b"1".to_vec()))
        ]
    );
    assert_eq!(
        ops(batch),
        [put("h", "2"), put("h\0a", "3"), put("h\0b", "2")],
        "two members, counted"
    );
}

#[test]
fn rewriting_a_member_writes_its_head_again() {
    let before = holding(&[
        ("h", "1", Lifetime::Lasting),
        ("h\0a", "1", Lifetime::Lasting),
    ]);
    let (batch, _) = run_at(&script([set("a", "2")]), &before, 0).unwrap();
    assert_eq!(
        ops(batch),
        [put("h", "1"), put("h\0a", "2")],
        "a watch on the head sees it"
    );
    let (batch_2, answers) = run_at(&script([act("a", Act::Get)]), &before, 0).unwrap();
    assert!(batch_2.is_empty(), "a read writes nothing");
    assert_eq!(answers, [Answer::Value(Some(b"1".to_vec()))]);
}

#[test]
fn members_read_as_nothing_without_their_head() {
    let orphans = holding(&[
        ("h\0a", "1", Lifetime::Lasting),
        ("h\0b", "2", Lifetime::Lasting),
    ]);
    let (_, answers) = run_at(&script([act("a", Act::Get)]), &orphans, 0).unwrap();
    assert_eq!(answers, [Answer::Value(None)], "no head");
    let (batch, answers_2) = run_at(&script([set("c", "3")]), &orphans, 0).unwrap();
    assert_eq!(answers_2, [Answer::Value(None)]);
    assert_eq!(
        ops(batch),
        [
            put("h", "1"),
            delete("h\0a"),
            delete("h\0b"),
            put("h\0c", "3")
        ],
        "what was left behind is cleared first"
    );
    let (batch_2, _) = run_at(&script([act("a", Act::Take)]), &orphans, 0).unwrap();
    assert!(batch_2.is_empty(), "removing nothing writes nothing");
}

#[test]
fn an_expired_head_takes_its_members_with_it() {
    let before = holding(&[("h", "1", until(5)), ("h\0a", "1", until(5))]);
    let (_, answers) = run_at(&script([act("a", Act::Get)]), &before, 4).unwrap();
    assert_eq!(answers, [Answer::Value(Some(b"1".to_vec()))], "alive");
    let (batch, _) = run_at(&script([set("b", "2")]), &before, 4).unwrap();
    assert_eq!(
        ops(batch),
        [put_for("h", "2", until(5)), put_for("h\0b", "2", until(5))],
        "the head keeps its lifetime, and a new member lives as long"
    );
    let (_, answers_2) = run_at(&script([act("a", Act::Get)]), &before, 5).unwrap();
    assert_eq!(answers_2, [Answer::Value(None)], "expired");
    let (batch_2, _) = run_at(&script([set("b", "2")]), &before, 5).unwrap();
    assert_eq!(
        ops(batch_2),
        [put("h", "1"), delete("h\0a"), put("h\0b", "2")],
        "a new head, lasting"
    );
}

#[test]
fn taking_the_last_member_removes_the_head() {
    let before = holding(&[
        ("h", "2", Lifetime::Lasting),
        ("h\0a", "1", Lifetime::Lasting),
        ("h\0b", "2", Lifetime::Lasting),
    ]);
    let (batch, answers) = run_at(
        &script([
            act("a", Act::Take),
            act("z", Act::Take),
            act("b", Act::Take),
        ]),
        &before,
        0,
    )
    .unwrap();
    assert_eq!(
        answers,
        [
            Answer::Value(Some(b"1".to_vec())),
            Answer::Value(None),
            Answer::Value(Some(b"2".to_vec()))
        ]
    );
    assert_eq!(ops(batch), [delete("h"), delete("h\0a"), delete("h\0b")]);
}

#[test]
fn members_add_within_their_bounds() {
    let before = holding(&[
        ("h", "1", Lifetime::Lasting),
        ("h\0gold", "5", Lifetime::Lasting),
    ]);
    let spend = |by| {
        act(
            "gold",
            Act::Add {
                by,
                within: Bounds::new(0, i64::MAX).unwrap(),
            },
        )
    };
    let (batch, answers) = run_at(&script([spend(-5)]), &before, 0).unwrap();
    assert_eq!(answers, [Answer::Integer(0)]);
    assert_eq!(ops(batch), [put("h", "1"), put("h\0gold", "0")]);
    assert_eq!(
        run_at(&script([spend(-6)]), &before, 0),
        Err(Failure::OutOfBounds(b"h\0gold".to_vec()))
    );
    let (batch_2, answers_2) = run_at(
        &script([act(
            "new",
            Act::Add {
                by: 3,
                within: Bounds::ANY,
            },
        )]),
        &before,
        0,
    )
    .unwrap();
    assert_eq!(answers_2, [Answer::Integer(3)]);
    assert_eq!(
        ops(batch_2),
        [put("h", "2"), put("h\0new", "3")],
        "a new member"
    );
}

#[test]
fn a_head_that_holds_no_count_fails() {
    let before = holding(&[("h", "x", Lifetime::Lasting)]);
    assert_eq!(
        run_at(&script([act("a", Act::Get)]), &before, 0),
        Err(Failure::NotInteger(b"h".to_vec()))
    );
}

#[test]
fn clearing_removes_the_head_and_every_member() {
    let before = holding(&[
        ("g", "outside", Lifetime::Lasting),
        ("h\0a", "1", Lifetime::Lasting),
        ("h\0b", "2", Lifetime::Lasting),
        ("h\x01", "outside", Lifetime::Lasting),
        ("h", "2", Lifetime::Lasting),
    ]);
    let clear = Op::Clear { members: fields() };
    let (batch, answers) = run_at(&script([set("c", "3"), clear.clone()]), &before, 0).unwrap();
    assert_eq!(answers, [Answer::Value(None), Answer::Integer(1)]);
    assert_eq!(
        ops(batch),
        [delete("h"), delete("h\0a"), delete("h\0b"), delete("h\0c")],
        "members it wrote too, and nothing else"
    );
    let gone = holding(&[("h\0a", "1", Lifetime::Lasting)]);
    let (batch_2, answers_2) = run_at(&script([clear]), &gone, 0).unwrap();
    assert_eq!(answers_2, [Answer::Integer(0)], "no head");
    assert_eq!(ops(batch_2), [delete("h"), delete("h\0a")]);
}

#[test]
fn refusing_fails_on_a_key_that_holds_a_value() {
    let before = holding(&[("s", "1", Lifetime::Lasting), ("old", "1", until(5))]);
    let refuse = |key: &str| Op::Refuse {
        key: key.as_bytes().to_vec(),
    };
    assert_eq!(
        run_at(&script([refuse("s"), set("a", "1")]), &before, 5),
        Err(Failure::Taken(b"s".to_vec()))
    );
    let (batch, answers) = run_at(&script([refuse("old"), refuse("none")]), &before, 5).unwrap();
    assert_eq!(
        answers,
        [Answer::Integer(0), Answer::Integer(0)],
        "gone, or never there"
    );
    assert!(batch.is_empty());
}

#[test]
fn scripts_on_members_fit_spans_by_all_of_them() {
    let all = script([set("a", "1")]);
    let inside = Span::new("h", End::Before(b"i".to_vec())).unwrap();
    assert!(all.fits(&Spans::from(&inside)));
    let cut = Span::new("h", End::Before(b"h\0b".to_vec())).unwrap();
    assert!(
        !all.fits(&Spans::from(&cut)),
        "the members run past the span"
    );
    let headless = Span::new("h\0", End::Before(b"i".to_vec())).unwrap();
    assert!(
        !all.fits(&Spans::from(&headless)),
        "the head lies before it"
    );
    let reads = all.reads();
    assert_eq!(reads.ranges().len(), 1, "the members it may clear");
    assert!(reads.keys().contains(b"h".as_slice()));
}

fn expire(ends: Ends, when: Renew) -> Op {
    Op::ExpireMembers {
        members: fields(),
        ends,
        when,
    }
}

#[test]
fn members_expire_with_their_head() {
    let before = holding(&[
        ("h", "2", Lifetime::Lasting),
        ("h\0a", "1", Lifetime::Lasting),
        ("h\0b", "2", Lifetime::Lasting),
        ("h\x01", "outside", Lifetime::Lasting),
    ]);
    let (batch, answers) = run_at(
        &script([expire(Ends::At(Deadline::from_millis(9)), Renew::Always)]),
        &before,
        0,
    )
    .unwrap();
    assert_eq!(answers, [Answer::Integer(1)]);
    assert_eq!(
        ops(batch),
        [
            put_for("h", "2", until(9)),
            put_for("h\0a", "1", until(9)),
            put_for("h\0b", "2", until(9))
        ],
        "every member lives as long as the head"
    );
    let (batch_2, answers_2) = run_at(
        &script([expire(Ends::At(Deadline::from_millis(9)), Renew::Expiring)]),
        &before,
        0,
    )
    .unwrap();
    assert_eq!(answers_2, [Answer::Integer(0)], "the head lasts");
    assert!(batch_2.is_empty());
    let (batch_3, answers_3) = run_at(
        &script([
            set("c", "3"),
            expire(Ends::At(Deadline::ZERO), Renew::Always),
        ]),
        &before,
        0,
    )
    .unwrap();
    assert_eq!(answers_3, [Answer::Value(None), Answer::Integer(1)]);
    assert_eq!(
        ops(batch_3),
        [delete("h"), delete("h\0a"), delete("h\0b"), delete("h\0c")],
        "a lifetime already over removes them all"
    );
    let (batch_4, answers_4) = run_at(
        &script([
            act("a", Act::Take),
            act("b", Act::Take),
            expire(Ends::Never, Renew::Always),
        ]),
        &before,
        0,
    )
    .unwrap();
    assert_eq!(answers_4.last(), Some(&Answer::Integer(0)), "no head left");
    assert_eq!(ops(batch_4), [delete("h"), delete("h\0a"), delete("h\0b")]);
}

#[test]
fn renewing_members_sees_what_the_script_wrote() {
    let before = holding(&[
        ("h", "1", Lifetime::Lasting),
        ("h\0a", "1", Lifetime::Lasting),
    ]);
    let (batch, _) = run_at(
        &script([
            set("b", "2"),
            act("a", Act::Take),
            expire(Ends::At(Deadline::from_millis(9)), Renew::Always),
        ]),
        &before,
        0,
    )
    .unwrap();
    assert_eq!(
        ops(batch),
        [
            put_for("h", "1", until(9)),
            delete("h\0a"),
            put_for("h\0b", "2", until(9))
        ],
        "the member it wrote, not the one it took"
    );
}
