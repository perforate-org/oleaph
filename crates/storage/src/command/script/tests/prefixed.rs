//! Scripts, writes and transactions in a key space inside another: they do
//! there what they do to its keys.

use std::ops::Bound;
use std::time::Duration;

use proptest::prelude::*;

use super::{Living, living, op, run_at, until};
use crate::command::Command;
use crate::command::script::prefix::Prefix;
use crate::command::script::{
    Act, Beat, Bounds, Edit, Ends, Mark, Members, Op, Renew, Score, Scores, Script, Side, Watch,
    When,
};
use crate::command::two_phase::{Part, Whole};
use crate::command::txn::{KeyRange, ReadSet, Transaction, WriteBatch};
use crate::lifetime::Parcel;
use crate::outcome::{Abort, Failure, Outcome, Stale};
use crate::span::{End, NamespaceId, Span, Spans};
use crate::version::Version;
use crate::{Deadline, Digest, Primary, TxnId};

/// The space, whose prefix ends at the last byte there is.
fn space() -> Prefix {
    Prefix::new(b"t\xFF")
}

/// `held` in the space, between two neighbours that hold it too.
fn among(held: &Living) -> Living {
    let spaces = [Prefix::new("t"), space(), Prefix::new("u")];
    let placed = spaces.iter().flat_map(|space| {
        held.iter()
            .map(|(key, value)| (space.key(key), value.clone()))
    });
    placed.collect()
}

fn placed(script: Script) -> Script {
    match space().command(Command::Script(script)) {
        Some(Command::Script(placed)) => placed,
        other => panic!("{other:?}"),
    }
}

/// Checks that `script` writes and answers in the space what it does on
/// `held` alone.
fn alike(script: &Script, held: &Living) {
    let alone = run_at(script, held, 5);
    let there = run_at(&placed(script.clone()), &among(held), 5);
    match (alone, there) {
        (Ok((batch, answers)), Ok((written, told))) => {
            assert_eq!(told, answers);
            let batch = space().command(Command::Kv(batch));
            assert_eq!(batch, Some(Command::Kv(written)));
        }
        (Err(alone), Err(there)) => {
            let there = space().abort(Abort::Failed(there));
            assert_eq!(there, Some(Abort::Failed(alone)));
        }
        other => panic!("{other:?}"),
    }
}

/// Operations of every kind on the same few keys, so that each finds what
/// those before it left.
fn every_kind() -> Vec<Op> {
    let key = |name: &str| name.as_bytes().to_vec();
    let (hash, list, other) = (
        Members::new("hash"),
        Members::new("list"),
        Members::new("other"),
    );
    let push = |values: [&str; 3]| Edit::Push {
        side: Side::Back,
        values: values.map(key).to_vec(),
        when: When::Always,
    };
    let sum = |by| Act::Add {
        by,
        within: Bounds::ANY,
    };
    let mut ops = Script::new()
        .put("n", "1", When::Absent)
        .add("n", 4)
        .append("n", "0")
        .get("n")
        .take("a")
        .get("a")
        .ops()
        .to_vec();
    ops.extend([
        Op::Expire {
            key: key("b"),
            ends: Ends::Never,
            when: Renew::Always,
        },
        Op::Lifetime { key: key("b") },
        Op::Reap { key: key("c") },
        Op::Refuse { key: key("a") },
        Op::Member {
            member: hash.member(b"gold"),
            act: sum(3),
        },
        Op::Member {
            member: hash.member(b"wood"),
            act: sum(4),
        },
        Op::ExpireMembers {
            members: hash.clone(),
            ends: Ends::After(Duration::from_millis(9)),
            when: Renew::Always,
        },
        Op::Pick {
            members: hash.clone(),
            seed: 3,
            count: 1,
        },
        Op::Score {
            scored: Scores::new("rank").scored(b"ann"),
            mark: Mark::Put {
                score: Score::new(2.0).unwrap(),
                when: When::Always,
                beat: Beat::Any,
            },
        },
        Op::Score {
            scored: Scores::new("rank").scored(b"ann"),
            mark: Mark::Get,
        },
        Op::List {
            members: list.clone(),
            edit: push(["x", "y", "z"]),
        },
        Op::List {
            members: list,
            edit: Edit::Move {
                from: Side::Front,
                to: other.clone(),
                side: Side::Back,
            },
        },
        Op::List {
            members: other,
            edit: Edit::Pop {
                side: Side::Front,
                count: 2,
            },
        },
        Op::Clear { members: hash },
    ]);
    ops
}

#[test]
fn each_operation_does_in_a_space_what_it_does_alone() {
    let ops = every_kind();
    for many in 1..=ops.len() {
        let script = ops
            .iter()
            .take(many)
            .cloned()
            .fold(Script::new(), Script::then);
        assert!(run_at(&script, &living(), 5).is_ok(), "{many} run");
        alike(&script, &living());
    }
    // It fails on the key as the space names it.
    alike(
        &Script::new().then(Op::Refuse { key: b"a".to_vec() }),
        &living(),
    );
}

proptest! {
    #[test]
    fn scripts_do_in_a_space_what_they_do_alone(ops in proptest::collection::vec(op(), 0..6)) {
        let script = ops.into_iter().fold(Script::new(), Script::then);
        alike(&script, &living());
    }
}

#[test]
fn a_watch_and_reads_move_into_the_space() {
    let watch = Watch::new(Version::new(3), [b"a".to_vec()]);
    let script = placed(Script::new().get("b").watching(watch));
    let watched = Watch::new(Version::new(3), [space().key(b"a")]);
    assert_eq!(script.watch(), Some(&watched));

    let reads = |keys: &[&[u8]], ranges| {
        let keys = keys.iter().map(|key| key.to_vec()).collect();
        ReadSet::new(keys, ranges)
    };
    let ranges = vec![
        KeyRange::new(Bound::Unbounded, Bound::Included(b"c")),
        KeyRange::new(Bound::Excluded(b"d"), Bound::Unbounded),
        KeyRange::new(Bound::Included(b"z"), Bound::Excluded(b"b")),
    ];
    let writes = WriteBatch::new().put("a", "1");
    let transaction = Transaction::new(Version::new(7), reads(&[b"k"], ranges), writes);
    let Some(Command::Txn(moved)) = space().command(Command::Txn(transaction)) else {
        panic!("a transaction moves");
    };
    assert_eq!(moved.read_at(), Version::new(7));
    let written = WriteBatch::new().put(space().key(b"a"), "1");
    assert_eq!(moved.writes(), &written);
    for (key, read) in [
        (&b"k"[..], true),
        (b"", true),
        (b"c", true),
        (b"c\0", false),
        (b"d", false),
        (b"d\0", true),
        (b"\xFF\xFF", true),
    ] {
        assert_eq!(moved.read_key(&space().key(key)), read, "{key:?}");
    }
    let whole = Spans::from(space().span(&Span::FULL).unwrap());
    assert!(moved.fits(&whole), "nothing past the space");
}

#[test]
fn a_transaction_decided_in_one_command_moves_as_one_the_shard_keeps_no_decision_of() {
    let writes = WriteBatch::new().put("a", "1");
    let transaction = Transaction::new(Version::new(7), ReadSet::default(), writes);
    let part = Part::new(NamespaceId::DEFAULT, transaction.clone());
    let whole = |piece| {
        let primary = Primary::new(NamespaceId::DEFAULT, "a");
        let whole = Whole::new(TxnId::new(1), primary, Deadline::from_millis(9), piece);
        Command::Whole(whole.unwrap().unwrap())
    };
    let moved = space().command(whole(part.clone()));
    assert!(moved.is_some(), "it is of keys alone");
    assert_eq!(moved, space().command(Command::Txn(transaction)));
    let app = part.by("app".parse().unwrap(), Digest::of(b"app"));
    assert_eq!(space().command(whole(app)), None, "an app's is not");
}

#[test]
fn a_transaction_is_told_by_the_first_key_it_touches() {
    let touches = |written: &[&str], read: &[&str], start| {
        let writes = written.iter().fold(WriteBatch::new(), |batch, key| {
            batch.put(key.as_bytes(), "v")
        });
        let keys = read.iter().map(|key| key.as_bytes().to_vec()).collect();
        let ranges = vec![KeyRange::new(start, Bound::Unbounded)];
        let transaction = Transaction::new(Version::new(7), ReadSet::new(keys, ranges), writes);
        transaction.first_key().map(<[u8]>::to_vec)
    };
    let scan = Bound::Included(&b"s"[..]);
    assert_eq!(touches(&["w"], &["r"], scan), Some(b"w".to_vec()), "writes");
    assert_eq!(touches(&[], &["r"], scan), Some(b"r".to_vec()), "reads");
    assert_eq!(touches(&[], &[], scan), Some(b"s".to_vec()), "scans");
    let after = Bound::Excluded(&b"s"[..]);
    assert_eq!(touches(&[], &[], after), Some(b"s".to_vec()), "past one");
    assert_eq!(touches(&[], &[], Bound::Unbounded), None, "from no key");
}

#[test]
fn only_reads_and_writes_of_keys_move_into_a_space() {
    assert_eq!(space().command(Command::Tick), None);
}

#[test]
fn what_a_shard_answers_names_the_keys_of_the_space() {
    let version = Version::new(3);
    let stale = |key: Vec<u8>| Stale::Written { key, version };
    let aborts: [fn(Vec<u8>) -> Abort; 6] = [
        |key| Abort::Conflict {
            key,
            version: Version::ZERO,
        },
        Abort::Expiring,
        Abort::Undeclared,
        |key| Abort::Failed(Failure::Taken(key)),
        |key| Abort::Failed(Failure::Overflow(key)),
        |key| Abort::Failed(Failure::NotANumber(key)),
    ];
    for abort in aborts {
        let there = Outcome::Aborted(abort(space().key(b"a")));
        let alone = Outcome::Aborted(abort(b"a".to_vec()));
        assert_eq!(space().outcome(there), Some(alone));
        let other = Outcome::Aborted(abort(b"ua".to_vec()));
        assert_eq!(space().outcome(other), None, "another's key");
    }
    let watched = Abort::Watched(stale(space().key(b"a")));
    assert_eq!(
        space().abort(watched),
        Some(Abort::Watched(stale(b"a".to_vec())))
    );
    for outcome in [
        Outcome::Committed(version),
        Outcome::Aborted(Abort::Crowded),
    ] {
        assert_eq!(space().outcome(outcome.clone()), Some(outcome), "no key");
    }
}

#[test]
fn a_parcel_leaves_the_space() {
    let stored = crate::lifetime::Stored::new(b"1", until(9)).encode();
    let parcel = |key: Vec<u8>| Parcel::of(vec![(key, stored.clone())]).unwrap();
    let moved = space().parcel(parcel(space().key(b"a")));
    assert_eq!(moved, Some(parcel(b"a".to_vec())));
    assert_eq!(space().parcel(parcel(b"ua".to_vec())), None, "another's");
}

#[test]
fn a_span_keeps_its_keys_in_the_space() {
    let span = Span::new("b", End::Before(b"c".to_vec())).unwrap();
    let moved = space().span(&span).unwrap();
    for (key, inside) in [(b"a", false), (b"b", true), (b"c", false)] {
        assert_eq!(moved.contains(&space().key(key)), inside, "{key:?}");
    }
    assert!(!moved.contains(b"b"), "outside");
}
