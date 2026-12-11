//! Members counted under a head, as scripts run on them.

use super::{Living, ops, put, put_for, run_at, until};
use crate::command::batch::KvOp;
use crate::command::script::{Act, Bounds, Members, Op, Script, When};
use crate::lifetime::Lifetime;
use crate::outcome::{Answer, Failure};
use crate::span::{End, Span};

fn fields() -> Members {
    Members::new("h", "f:").unwrap()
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
        [put("f:a", "3"), put("f:b", "2"), put("h", "2")],
        "two members, counted"
    );
}

#[test]
fn rewriting_a_member_writes_its_head_again() {
    let before = holding(&[
        ("h", "1", Lifetime::Lasting),
        ("f:a", "1", Lifetime::Lasting),
    ]);
    let (batch, _) = run_at(&script([set("a", "2")]), &before, 0).unwrap();
    assert_eq!(
        ops(batch),
        [put("f:a", "2"), put("h", "1")],
        "a watch on the head sees it"
    );
    let (batch_2, answers) = run_at(&script([act("a", Act::Get)]), &before, 0).unwrap();
    assert!(batch_2.is_empty(), "a read writes nothing");
    assert_eq!(answers, [Answer::Value(Some(b"1".to_vec()))]);
}

#[test]
fn members_read_as_nothing_without_their_head() {
    let orphans = holding(&[
        ("f:a", "1", Lifetime::Lasting),
        ("f:b", "2", Lifetime::Lasting),
    ]);
    let (_, answers) = run_at(&script([act("a", Act::Get)]), &orphans, 0).unwrap();
    assert_eq!(answers, [Answer::Value(None)], "no head");
    let (batch, answers_2) = run_at(&script([set("c", "3")]), &orphans, 0).unwrap();
    assert_eq!(answers_2, [Answer::Value(None)]);
    assert_eq!(
        ops(batch),
        [delete("f:a"), delete("f:b"), put("f:c", "3"), put("h", "1")],
        "what was left behind is cleared first"
    );
    let (batch_2, _) = run_at(&script([act("a", Act::Take)]), &orphans, 0).unwrap();
    assert!(batch_2.is_empty(), "removing nothing writes nothing");
}

#[test]
fn an_expired_head_takes_its_members_with_it() {
    let before = holding(&[("h", "1", until(5)), ("f:a", "1", Lifetime::Lasting)]);
    let (_, answers) = run_at(&script([act("a", Act::Get)]), &before, 4).unwrap();
    assert_eq!(answers, [Answer::Value(Some(b"1".to_vec()))], "alive");
    let (batch, _) = run_at(&script([set("b", "2")]), &before, 4).unwrap();
    assert_eq!(
        ops(batch),
        [put("f:b", "2"), put_for("h", "2", until(5))],
        "the head keeps its lifetime"
    );
    let (_, answers_2) = run_at(&script([act("a", Act::Get)]), &before, 5).unwrap();
    assert_eq!(answers_2, [Answer::Value(None)], "expired");
    let (batch_2, _) = run_at(&script([set("b", "2")]), &before, 5).unwrap();
    assert_eq!(
        ops(batch_2),
        [delete("f:a"), put("f:b", "2"), put("h", "1")],
        "a new head, lasting"
    );
}

#[test]
fn taking_the_last_member_removes_the_head() {
    let before = holding(&[
        ("h", "2", Lifetime::Lasting),
        ("f:a", "1", Lifetime::Lasting),
        ("f:b", "2", Lifetime::Lasting),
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
    assert_eq!(ops(batch), [delete("f:a"), delete("f:b"), delete("h")]);
}

#[test]
fn members_add_within_their_bounds() {
    let before = holding(&[
        ("h", "1", Lifetime::Lasting),
        ("f:gold", "5", Lifetime::Lasting),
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
    assert_eq!(ops(batch), [put("f:gold", "0"), put("h", "1")]);
    assert_eq!(
        run_at(&script([spend(-6)]), &before, 0),
        Err(Failure::OutOfBounds(b"f:gold".to_vec()))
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
        [put("f:new", "3"), put("h", "2")],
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
        ("f", "outside", Lifetime::Lasting),
        ("f:a", "1", Lifetime::Lasting),
        ("f:b", "2", Lifetime::Lasting),
        ("f;", "outside", Lifetime::Lasting),
        ("h", "2", Lifetime::Lasting),
    ]);
    let clear = Op::Clear { members: fields() };
    let (batch, answers) = run_at(&script([set("c", "3"), clear.clone()]), &before, 0).unwrap();
    assert_eq!(answers, [Answer::Value(None), Answer::Integer(1)]);
    assert_eq!(
        ops(batch),
        [delete("f:a"), delete("f:b"), delete("f:c"), delete("h")],
        "members it wrote too, and nothing else"
    );
    let gone = holding(&[("f:a", "1", Lifetime::Lasting)]);
    let (batch_2, answers_2) = run_at(&script([clear]), &gone, 0).unwrap();
    assert_eq!(answers_2, [Answer::Integer(0)], "no head");
    assert_eq!(ops(batch_2), [delete("f:a"), delete("h")]);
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
    let inside = Span::new("f", End::Before(b"i".to_vec())).unwrap();
    assert!(all.fits(&inside));
    let cut = Span::new("f", End::Before(b"f:b".to_vec())).unwrap();
    assert!(!all.fits(&cut), "the members run past the span");
    let headless = Span::new("f", End::Before(b"g".to_vec())).unwrap();
    assert!(!all.fits(&headless), "the head lies past it");
    let reads = all.reads();
    assert_eq!(reads.ranges().len(), 1, "the members it may clear");
    assert!(reads.keys().contains(b"h".as_slice()));
}
