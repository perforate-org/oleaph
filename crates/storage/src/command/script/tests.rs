use std::collections::BTreeMap;
use std::convert::Infallible;
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader};
use proptest::prelude::*;

mod list;
mod members;
mod pick;
mod prefixed;
mod removing;
mod scores;
mod session;

use super::{
    Act, Beat, Bounds, Edit, Ends, Lives, Mark, Members, Op, Renew, Scores, Script, Side, Watch,
    When, integer,
};
use crate::across::Deadline;
use crate::command::script::Score;
use crate::command::txn::{KvOp, WriteBatch};
use crate::lifetime::Lifetime;
use crate::outcome::{Answer, Failure};
use crate::span::{End, Span, Spans};
use crate::version::Version;

type Held = BTreeMap<Vec<u8>, Vec<u8>>;

fn held(pairs: &[(&str, &str)]) -> Held {
    pairs
        .iter()
        .map(|(key, value)| (key.as_bytes().to_vec(), value.as_bytes().to_vec()))
        .collect()
}

/// Runs `script` on `held`: its writes and answers, or its failure.
fn run(script: &Script, held: &Held) -> Result<(WriteBatch, Vec<Answer>), Failure> {
    let mut living: Living = held
        .iter()
        .map(|(key, value)| (key.clone(), (value.clone(), Lifetime::Lasting)))
        .collect();
    let ran: Result<_, Infallible> = script.run(Deadline::ZERO, &mut living);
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
        ends: Ends::Never,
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
        [put("m", "-10"), put("n", "42"), put("z", "5")],
        "writes, the last to each key, in key order"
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
fn an_add_spends_only_what_its_bounds_leave() {
    let before = held(&[("stamina", "15")]);
    let spendable = Bounds::new(0, 100).unwrap();
    assert_eq!(
        run(
            &Script::new().add_within("stamina", -10, spendable),
            &before
        )
        .map(|(_, answers)| answers),
        Ok(vec![Answer::Integer(5)]),
        "enough"
    );
    assert_eq!(
        run(
            &Script::new().add_within("stamina", -15, spendable),
            &before
        )
        .map(|(_, answers)| answers),
        Ok(vec![Answer::Integer(0)]),
        "all of it, the least end included"
    );
    assert_eq!(
        run(
            &Script::new()
                .add("items", 1)
                .add_within("stamina", -20, spendable),
            &before
        ),
        Err(Failure::OutOfBounds(b"stamina".to_vec())),
        "not enough: nothing is written, the other add neither"
    );
    assert_eq!(
        run(&Script::new().add_within("stamina", 90, spendable), &before),
        Err(Failure::OutOfBounds(b"stamina".to_vec())),
        "past the most"
    );
    assert_eq!(
        run(&Script::new().add_within("none", -1, spendable), &before),
        Err(Failure::OutOfBounds(b"none".to_vec())),
        "a key that holds nothing holds 0"
    );
}

#[test]
fn bounds_that_end_before_they_begin_do_not_decode() {
    let mut encoded = Vec::new();
    Script::new()
        .add_within("k", 1, Bounds::new(-1, 1).unwrap())
        .encode(&mut encoded)
        .unwrap();
    // The least, then the most, end the add before the watch byte and the
    // quota.
    let most = encoded.len() - 1 - 8 - 8;
    let least = most - 8;
    encoded[least..most].copy_from_slice(&5_i64.to_le_bytes());
    assert_eq!(
        Script::decode(&mut Reader::new(&encoded)),
        Err(DecodeError::Invalid)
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
    assert!(
        Script::new().get("b").add("c", 1).fits(&Spans::from(&span)),
        "inside"
    );
    assert!(
        !Script::new().get("b").take("d").fits(&Spans::from(&span)),
        "one outside"
    );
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
        .append("x", "y")
        .then(Op::Put {
            key: b"k".to_vec(),
            value: b"w".to_vec(),
            when: When::Always,
            lives: Lives::AsBefore,
        })
        .then(Op::Expire {
            key: b"e".to_vec(),
            ends: Ends::After(Duration::from_millis(3)),
            when: Renew::Sooner,
        })
        .then(Op::Lifetime { key: b"l".to_vec() })
        .then(Op::Reap { key: b"r".to_vec() });
    let mut out = Vec::new();
    script.encode(&mut out).unwrap();
    assert_eq!(
        out,
        [
            &[9, 0, 0, 0][..],
            &[1, 1, 0, 0, 0, b'g'],
            &[2, 1, 0, 0, 0, b'p', 2, 1, 0, 1, 0, 0, 0, b'v'],
            &[3, 1, 0, 0, 0, b't'],
            &[4, 1, 0, 0, 0, b'a'],
            &(-2_i64).to_le_bytes(),
            &i64::MIN.to_le_bytes(),
            &i64::MAX.to_le_bytes(),
            &[5, 1, 0, 0, 0, b'x', 1, 0, 0, 0, b'y'],
            &[2, 1, 0, 0, 0, b'k', 1, 0, 1, 0, 0, 0, b'w'],
            &[6, 1, 0, 0, 0, b'e', 5, 2],
            &3_000_000_u64.to_le_bytes(),
            &[7, 1, 0, 0, 0, b'l'],
            &[8, 1, 0, 0, 0, b'r'],
            &[0],
            &(1_u64 << 30).to_le_bytes(),
        ]
        .concat(),
        "layout"
    );
    let watched = Script::new()
        .get("g")
        .watching(Watch::new(Version::new(7), [b"w".to_vec(), b"g".to_vec()]));
    let mut with_watch = Vec::new();
    watched.encode(&mut with_watch).unwrap();
    assert_eq!(
        with_watch,
        [
            &[1, 0, 0, 0, 1, 1, 0, 0, 0, b'g', 1][..],
            &7_u64.to_le_bytes(),
            &[2, 0, 0, 0, 1, 0, 0, 0, b'g', 1, 0, 0, 0, b'w'],
            &(1_u64 << 30).to_le_bytes(),
        ]
        .concat(),
        "watch layout"
    );
    assert_eq!(
        Script::decode(&mut Reader::new(&with_watch)),
        Ok(watched),
        "watch roundtrip"
    );
    let mut bad_watch = with_watch;
    if let Some(byte) = bad_watch.get_mut(10) {
        *byte = 2;
    }
    assert_eq!(
        Script::decode(&mut Reader::new(&bad_watch)),
        Err(DecodeError::Tag(2)),
        "watch tag"
    );
    for (at, tag) in [(4, 0), (4, 17), (16, 0), (16, 4), (17, 2), (18, 3)] {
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

fn ends() -> impl Strategy<Value = Ends> {
    prop_oneof![
        Just(Ends::Never),
        any::<u64>().prop_map(|at| Ends::At(Deadline::from_millis(at))),
        any::<u64>().prop_map(|nanos| Ends::After(Duration::from_nanos(nanos))),
    ]
}

fn renew() -> impl Strategy<Value = Renew> {
    prop_oneof![
        Just(Renew::Always),
        Just(Renew::Lasting),
        Just(Renew::Expiring),
        Just(Renew::Later),
        Just(Renew::Sooner),
        Just(Renew::ExpiringSooner),
    ]
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![3 => told(), 1 => told().prop_map(Op::whether)]
}

/// An operation that tells the value it finds, if it finds one.
fn told() -> impl Strategy<Value = Op> {
    let key = || proptest::collection::vec(any::<u8>(), 0..6);
    let when = prop_oneof![Just(When::Always), Just(When::Absent), Just(When::Present)];
    prop_oneof![
        key().prop_map(|key| Op::Get { key }),
        (
            key(),
            key(),
            when,
            prop_oneof![Just(Lives::AsBefore), ends().prop_map(Lives::Ending)]
        )
            .prop_map(|(key, value, when, lives)| Op::Put {
                key,
                value,
                when,
                lives
            }),
        key().prop_map(|key| Op::Take { key }),
        (key(), any::<i64>(), any::<i64>(), any::<i64>()).prop_map(|(key, by, one, other)| {
            Op::Add {
                key,
                by,
                within: Bounds::new(one.min(other), one.max(other)).unwrap(),
            }
        }),
        (key(), key()).prop_map(|(key, value)| Op::Append { key, value }),
        (key(), ends(), renew()).prop_map(|(key, ends, renew)| Op::Expire {
            key,
            ends,
            when: renew
        }),
        key().prop_map(|key| Op::Lifetime { key }),
        key().prop_map(|key| Op::Reap { key }),
        (key(), key(), act()).prop_map(|(head, name, act)| Op::Member {
            member: Members::new(head).member(&name),
            act,
        }),
        key().prop_map(|head| Op::Clear {
            members: Members::new(head),
        }),
        key().prop_map(|key| Op::Refuse { key }),
        (key(), ends(), renew()).prop_map(|(head, ends, renew)| Op::ExpireMembers {
            members: Members::new(head),
            ends,
            when: renew,
        }),
        (key(), key(), mark()).prop_map(|(head, name, mark)| Op::Score {
            scored: Scores::new(head).scored(&name),
            mark,
        }),
        (key(), any::<u64>(), any::<u64>()).prop_map(|(head, seed, count)| Op::Pick {
            members: Members::new(head),
            seed,
            count,
        }),
        (key(), edit()).prop_map(|(head, edit)| Op::List {
            members: Members::new(head),
            edit,
        }),
    ]
}

fn edit() -> impl Strategy<Value = Edit> {
    let key = || proptest::collection::vec(any::<u8>(), 0..6);
    prop_oneof![
        (
            side(),
            proptest::collection::vec(key(), 0..3),
            prop_oneof![Just(When::Always), Just(When::Present)]
        )
            .prop_map(|(side, values, when)| Edit::Push { side, values, when }),
        (side(), any::<u64>()).prop_map(|(side, count)| Edit::Pop { side, count }),
        (any::<i64>(), key()).prop_map(|(index, value)| Edit::Overwrite { index, value }),
        (side(), key(), key()).prop_map(|(side, pivot, value)| Edit::Insert { side, pivot, value }),
        (any::<i64>(), key()).prop_map(|(count, value)| Edit::Remove { count, value }),
        (any::<i64>(), any::<i64>()).prop_map(|(start, stop)| Edit::Trim { start, stop }),
        (side(), key(), side()).prop_map(|(from, to, side)| Edit::Move {
            from,
            to: Members::new(to),
            side,
        }),
    ]
}

fn side() -> impl Strategy<Value = Side> {
    prop_oneof![Just(Side::Front), Just(Side::Back)]
}

fn mark() -> impl Strategy<Value = Mark> {
    let score = || any::<f64>().prop_filter_map("not NaN", Score::new);
    let when = || prop_oneof![Just(When::Always), Just(When::Absent), Just(When::Present)];
    let beat = || prop_oneof![Just(Beat::Any), Just(Beat::Higher), Just(Beat::Lower)];
    prop_oneof![
        Just(Mark::Get),
        (score(), when(), beat()).prop_map(|(score, when, beat)| Mark::Put { score, when, beat }),
        (score(), when(), beat()).prop_map(|(by, when, beat)| Mark::Add { by, when, beat }),
        Just(Mark::Take),
    ]
}

fn act() -> impl Strategy<Value = Act> {
    let when = prop_oneof![Just(When::Always), Just(When::Absent), Just(When::Present)];
    prop_oneof![
        Just(Act::Get),
        (proptest::collection::vec(any::<u8>(), 0..6), when)
            .prop_map(|(value, when)| Act::Put { value, when }),
        Just(Act::Take),
        (any::<i64>(), any::<i64>(), any::<i64>()).prop_map(|(by, one, other)| Act::Add {
            by,
            within: Bounds::new(one.min(other), one.max(other)).unwrap(),
        }),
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

/// Keys with values and their lifetimes.
type Living = BTreeMap<Vec<u8>, (Vec<u8>, Lifetime)>;

fn until(millis: u64) -> Lifetime {
    Lifetime::Until(Deadline::from_millis(millis))
}

/// `a` lasting, `b` until 10 and `c` until 5.
fn living() -> Living {
    [("a", Lifetime::Lasting), ("b", until(10)), ("c", until(5))]
        .into_iter()
        .map(|(key, lifetime)| (key.as_bytes().to_vec(), (b"1".to_vec(), lifetime)))
        .collect()
}

/// Runs `script` at `now` on `held`.
fn run_at(script: &Script, held: &Living, now: u64) -> Result<(WriteBatch, Vec<Answer>), Failure> {
    let ran: Result<_, Infallible> = script.run(Deadline::from_millis(now), &mut held.clone());
    let Ok(ran) = ran;
    ran
}

fn put_for(key: &str, value: &str, lifetime: Lifetime) -> KvOp {
    KvOp::Put {
        key: key.as_bytes().to_vec(),
        value: value.as_bytes().to_vec(),
        ends: lifetime.into(),
    }
}

#[test]
fn a_value_past_its_deadline_is_not_there() {
    let script = Script::new().get("b").get("c").put("c", "2", When::Absent);
    let (batch, answers) = run_at(&script, &living(), 5).unwrap();
    assert_eq!(
        answers,
        [value("1"), Answer::Value(None), Answer::Value(None)]
    );
    assert_eq!(ops(batch), [put("c", "2")], "written as if absent");
}

#[test]
fn puts_give_new_values_their_lifetime_or_the_old_one() {
    let put = |key: &str, lives| Op::Put {
        key: key.as_bytes().to_vec(),
        value: b"2".to_vec(),
        when: When::Always,
        lives,
    };
    let script = Script::new()
        .then(put(
            "a",
            Lives::Ending(Ends::After(Duration::from_millis(15))),
        ))
        .then(put("b", Lives::AsBefore))
        .then(put("c", Lives::AsBefore))
        .then(put("d", Lives::Ending(Ends::At(Deadline::from_millis(4)))))
        .then(put("e", Lives::Ending(Ends::Never)));
    let (batch, _answers) = run_at(&script, &living(), 5).unwrap();
    assert_eq!(
        ops(batch),
        [
            put_for("a", "2", until(20)),
            put_for("b", "2", until(10)),
            put_for("c", "2", Lifetime::Lasting),
            KvOp::Delete { key: b"d".to_vec() },
            put_for("e", "2", Lifetime::Lasting),
        ],
        "a value already gone removes its key"
    );
}

#[test]
fn sums_and_appends_keep_the_lifetime() {
    let script = Script::new().add("b", 1).append("b", "x").add("c", 1);
    let (batch, answers) = run_at(&script, &living(), 5).unwrap();
    assert_eq!(
        answers,
        [Answer::Integer(2), Answer::Integer(2), Answer::Integer(1)]
    );
    assert_eq!(
        ops(batch),
        [
            put_for("b", "2x", until(10)),
            put_for("c", "1", Lifetime::Lasting)
        ]
    );
}

#[test]
fn expiring_renews_by_the_old_lifetime() {
    let expire = |key: &str, lifetime: Lifetime, when| Op::Expire {
        key: key.as_bytes().to_vec(),
        ends: lifetime.deadline().map_or(Ends::Never, Ends::At),
        when,
    };
    for (key, lifetime, when, renews) in [
        ("a", until(30), Renew::Always, true),
        ("a", until(30), Renew::Lasting, true),
        ("b", until(30), Renew::Lasting, false),
        ("a", until(30), Renew::Expiring, false),
        ("b", until(30), Renew::Expiring, true),
        ("b", until(30), Renew::Later, true),
        ("b", until(9), Renew::Later, false),
        ("b", until(10), Renew::Later, false),
        ("a", until(30), Renew::Later, false),
        ("b", until(9), Renew::Sooner, true),
        ("b", until(10), Renew::Sooner, false),
        ("b", until(30), Renew::Sooner, false),
        ("a", until(30), Renew::Sooner, true),
        ("a", until(30), Renew::ExpiringSooner, false),
        ("b", until(9), Renew::ExpiringSooner, true),
        ("b", until(10), Renew::ExpiringSooner, false),
        ("b", Lifetime::Lasting, Renew::Expiring, true),
        ("c", until(30), Renew::Always, false),
        ("z", until(30), Renew::Always, false),
    ] {
        let script = Script::new().then(expire(key, lifetime, when));
        let (batch, answers) = run_at(&script, &living(), 5).unwrap();
        assert_eq!(
            answers,
            [Answer::Integer(i64::from(renews))],
            "{key} {lifetime:?} {when:?}"
        );
        let expected = if renews {
            vec![put_for(key, "1", lifetime)]
        } else {
            Vec::new()
        };
        assert_eq!(ops(batch), expected, "{key} {lifetime:?} {when:?}");
    }
    let after = Script::new().then(Op::Expire {
        key: b"b".to_vec(),
        ends: Ends::After(Duration::from_millis(7)),
        when: Renew::Always,
    });
    let (later, _answers) = run_at(&after, &living(), 5).unwrap();
    assert_eq!(
        ops(later),
        [put_for("b", "1", until(12))],
        "after the moment"
    );
    let past = Script::new().then(expire("b", until(5), Renew::Always));
    let (gone, removed) = run_at(&past, &living(), 5).unwrap();
    assert_eq!(removed, [Answer::Integer(1)]);
    assert_eq!(ops(gone), [KvOp::Delete { key: b"b".to_vec() }], "gone");
}

#[test]
fn lifetimes_answer_with_the_moment() {
    let lifetime = |key: &str| Op::Lifetime {
        key: key.as_bytes().to_vec(),
    };
    let script = Script::new()
        .then(lifetime("a"))
        .then(lifetime("b"))
        .then(lifetime("c"))
        .then(lifetime("z"));
    let (batch, answers) = run_at(&script, &living(), 5).unwrap();
    assert!(batch.is_empty());
    let now = Deadline::from_millis(5);
    assert_eq!(
        answers,
        [
            Answer::Lifetime {
                lifetime: Some(Lifetime::Lasting),
                now
            },
            Answer::Lifetime {
                lifetime: Some(until(10)),
                now
            },
            Answer::Lifetime {
                lifetime: None,
                now
            },
            Answer::Lifetime {
                lifetime: None,
                now
            },
        ]
    );
}

#[test]
fn reaping_removes_only_what_is_gone() {
    let reap = |key: &str| Op::Reap {
        key: key.as_bytes().to_vec(),
    };
    let script = Script::new()
        .then(reap("a"))
        .then(reap("b"))
        .then(reap("c"))
        .then(reap("z"));
    let (batch, answers) = run_at(&script, &living(), 5).unwrap();
    assert_eq!(
        answers
            .iter()
            .filter(|&answer| *answer == Answer::Integer(1))
            .count(),
        1
    );
    assert_eq!(answers.get(2), Some(&Answer::Integer(1)));
    assert_eq!(ops(batch), [KvOp::Delete { key: b"c".to_vec() }]);
}

#[test]
fn bounds_hold_both_their_ends() {
    let one = Bounds::new(1, 1).unwrap();
    assert!(one.admits(1) && !one.admits(0) && !one.admits(2), "one");
    assert_eq!(Bounds::new(2, 1), None, "none");
    assert!(
        Bounds::ANY.admits(i64::MIN) && Bounds::ANY.admits(i64::MAX),
        "any"
    );
}
