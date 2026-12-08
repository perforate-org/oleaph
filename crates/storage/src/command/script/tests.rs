use std::collections::BTreeMap;
use std::convert::Infallible;

use oleaph_codec::{DecodeError, Reader};
use proptest::prelude::*;

use super::{Op, Script, When, integer};
use crate::command::batch::{KvOp, WriteBatch};
use crate::outcome::{Answer, Failure};
use crate::span::{End, Span};

type Held = BTreeMap<Vec<u8>, Vec<u8>>;

fn held(pairs: &[(&str, &str)]) -> Held {
    pairs
        .iter()
        .map(|(key, value)| (key.as_bytes().to_vec(), value.as_bytes().to_vec()))
        .collect()
}

/// Runs `script` on `held`: its writes and answers, or its failure.
fn run(script: &Script, held: &Held) -> Result<(WriteBatch, Vec<Answer>), Failure> {
    let ran: Result<_, Infallible> = script.run(|key| Ok(held.get(key).cloned()));
    let Ok(ran) = ran;
    ran
}

fn value(text: &str) -> Answer {
    Answer::Value(Some(text.as_bytes().to_vec()))
}

fn ops(batch: WriteBatch) -> Vec<KvOp> {
    batch.into_ops().collect()
}

fn put(key: &str, value: &str) -> KvOp {
    KvOp::Put {
        key: key.as_bytes().to_vec(),
        value: value.as_bytes().to_vec(),
    }
}

#[test]
fn reads_answer_what_keys_hold_and_write_nothing() {
    let (batch, answers) = run(&Script::new().get("a").get("b"), &held(&[("a", "1")])).unwrap();
    assert!(batch.is_empty(), "no writes");
    assert_eq!(answers, [value("1"), Answer::Value(None)], "answers");
}

#[test]
fn puts_write_when_the_key_holds_what_they_ask() {
    let before = held(&[("here", "old")]);
    for (when, key, writes) in [
        (When::Always, "here", true),
        (When::Always, "gone", true),
        (When::Absent, "here", false),
        (When::Absent, "gone", true),
        (When::Present, "here", true),
        (When::Present, "gone", false),
    ] {
        let (batch, answers) = run(&Script::new().put(key, "new", when), &before).unwrap();
        let old = before.get(key.as_bytes()).cloned();
        assert_eq!(
            answers,
            [Answer::Value(old)],
            "{when:?} {key}: the old value"
        );
        let expected = if writes {
            vec![put(key, "new")]
        } else {
            Vec::new()
        };
        assert_eq!(ops(batch), expected, "{when:?} {key}: writes");
    }
}

#[test]
fn takes_remove_keys_that_hold_values() {
    let before = held(&[("a", "1")]);
    let (batch, answers) = run(&Script::new().take("a").take("b"), &before).unwrap();
    assert_eq!(answers, [value("1"), Answer::Value(None)], "old values");
    assert_eq!(
        ops(batch),
        [KvOp::Delete { key: b"a".to_vec() }],
        "only the key that held one"
    );
}

#[test]
fn adds_write_sums_in_decimal() {
    let before = held(&[("n", "41"), ("m", "-3")]);
    let script = Script::new().add("n", 1).add("m", -7).add("z", 5);
    let (batch, answers) = run(&script, &before).unwrap();
    assert_eq!(
        answers,
        [
            Answer::Integer(42),
            Answer::Integer(-10),
            Answer::Integer(5)
        ],
        "sums, none being zero"
    );
    assert_eq!(
        ops(batch),
        [put("n", "42"), put("m", "-10"), put("z", "5")],
        "writes"
    );
}

#[test]
fn adds_fail_on_what_is_not_an_integer_or_would_overflow() {
    let before = held(&[("text", "x1"), ("top", "9223372036854775807")]);
    assert_eq!(
        run(&Script::new().add("text", 1), &before),
        Err(Failure::NotInteger(b"text".to_vec())),
        "text"
    );
    assert_eq!(
        run(&Script::new().add("top", 1), &before),
        Err(Failure::Overflow(b"top".to_vec())),
        "over"
    );
    assert_eq!(
        run(&Script::new().add("top", -1), &before).map(|(_, answers)| answers),
        Ok(vec![Answer::Integer(i64::MAX - 1)]),
        "under is fine"
    );
}

#[test]
fn appends_answer_the_new_length() {
    let before = held(&[("a", "ab")]);
    let (batch, answers) = run(&Script::new().append("a", "cd").append("b", "x"), &before).unwrap();
    assert_eq!(answers, [Answer::Integer(4), Answer::Integer(1)], "lengths");
    assert_eq!(ops(batch), [put("a", "abcd"), put("b", "x")], "joined");
}

#[test]
fn operations_see_the_writes_before_them() {
    let script = Script::new()
        .put("k", "5", When::Absent)
        .add("k", 2)
        .append("k", "0")
        .get("k")
        .take("k")
        .get("k")
        .put("k", "again", When::Absent);
    let (batch, answers) = run(&script, &Held::new()).unwrap();
    assert_eq!(
        answers,
        [
            Answer::Value(None),
            Answer::Integer(7),
            Answer::Integer(2),
            value("70"),
            value("70"),
            Answer::Value(None),
            Answer::Value(None),
        ],
        "each step on the last"
    );
    let last = ops(batch).into_iter().rfind(|op| op.key() == b"k");
    assert_eq!(last, Some(put("k", "again")), "the last write wins");
}

#[test]
fn a_failure_after_writes_writes_nothing() {
    let script = Script::new().put("a", "1", When::Always).add("text", 1);
    assert_eq!(
        run(&script, &held(&[("text", "no")])),
        Err(Failure::NotInteger(b"text".to_vec())),
        "all or none"
    );
}

#[test]
fn integers_are_read_strictly() {
    for (text, number) in [
        ("0", 0),
        ("7", 7),
        ("-12", -12),
        ("9223372036854775807", i64::MAX),
        ("-9223372036854775808", i64::MIN),
    ] {
        assert_eq!(integer(text.as_bytes()), Some(number), "{text}");
    }
    for text in [
        "",
        "-",
        "-0",
        "00",
        "01",
        "+1",
        " 1",
        "1 ",
        "1a",
        "9223372036854775808",
        "100000000000000000000",
    ] {
        assert_eq!(integer(text.as_bytes()), None, "{text}");
    }
}

#[test]
fn scripts_fit_spans_by_every_key() {
    let span = Span::new("b", End::Before(b"d".to_vec())).unwrap();
    assert!(Script::new().get("b").add("c", 1).fits(&span), "inside");
    assert!(!Script::new().get("b").take("d").fits(&span), "one outside");
    assert_eq!(
        Script::new().get("b").add("c", 1).reads().keys().len(),
        2,
        "every key is read"
    );
}

#[test]
fn a_script_has_a_fixed_encoding() {
    let script = Script::new()
        .get("g")
        .put("p", "v", When::Absent)
        .take("t")
        .add("a", -2)
        .append("x", "y");
    let mut out = Vec::new();
    script.encode(&mut out).unwrap();
    assert_eq!(
        out,
        [
            &[5, 0, 0, 0][..],
            &[1, 1, 0, 0, 0, b'g'],
            &[2, 1, 0, 0, 0, b'p', 2, 1, 0, 0, 0, b'v'],
            &[3, 1, 0, 0, 0, b't'],
            &[4, 1, 0, 0, 0, b'a'],
            &(-2_i64).to_le_bytes(),
            &[5, 1, 0, 0, 0, b'x', 1, 0, 0, 0, b'y'],
        ]
        .concat(),
        "layout"
    );
    for (at, tag) in [(4, 0), (4, 6), (16, 0), (16, 4)] {
        let mut bad = out.clone();
        if let Some(byte) = bad.get_mut(at) {
            *byte = tag;
        }
        assert_eq!(
            Script::decode(&mut Reader::new(&bad)),
            Err(DecodeError::Tag(tag)),
            "byte {at} as {tag}"
        );
    }
}

fn op() -> impl Strategy<Value = Op> {
    let key = || proptest::collection::vec(any::<u8>(), 0..6);
    let when = prop_oneof![Just(When::Always), Just(When::Absent), Just(When::Present)];
    prop_oneof![
        key().prop_map(|key| Op::Get { key }),
        (key(), key(), when).prop_map(|(key, value, when)| Op::Put { key, value, when }),
        key().prop_map(|key| Op::Take { key }),
        (key(), any::<i64>()).prop_map(|(key, by)| Op::Add { key, by }),
        (key(), key()).prop_map(|(key, value)| Op::Append { key, value }),
    ]
}

proptest! {
    #[test]
    fn scripts_roundtrip(ops in proptest::collection::vec(op(), 0..6)) {
        let script = ops.into_iter().fold(Script::new(), Script::then);
        let mut out = Vec::new();
        script.encode(&mut out).unwrap();
        let mut reader = Reader::new(&out);
        prop_assert_eq!(Script::decode(&mut reader), Ok(script));
        prop_assert_eq!(reader.finish(), Ok(()));
    }

    #[test]
    fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..48)) {
        drop(Script::decode(&mut Reader::new(&bytes)));
    }

    #[test]
    fn integers_read_what_sums_write(number in any::<i64>()) {
        prop_assert_eq!(integer(number.to_string().as_bytes()), Some(number));
    }

    #[test]
    fn only_what_sums_write_is_read(bytes in proptest::collection::vec(prop_oneof![Just(b'-'), Just(b'0'), Just(b'1'), Just(b'9'), any::<u8>()], 0..22)) {
        if let Some(number) = integer(&bytes) {
            prop_assert_eq!(number.to_string().into_bytes(), bytes);
        }
    }
}
