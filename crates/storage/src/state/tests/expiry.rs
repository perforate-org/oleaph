//! Values with deadlines: what reads and commands see as the clock the
//! commands carry moves on.

use std::borrow::Cow;
use std::ops::Bound::Unbounded;
use std::time::Duration;

use super::{KvState, Noted, Sure, reading, roundtrip, transaction};
use crate::across::{Deadline, Moments, Primary, TxnId};
use crate::command::Command;
use crate::command::script::{Op, Script};
use crate::command::two_phase::{Decide, Decision, Part, Prepare};
use crate::command::txn::{KeyRange, ReadSet, Transaction, WriteBatch};
use crate::lifetime::{Ends, Lifetime};
use crate::outcome::{Abort, Answer, Outcome};
use crate::span::{SpaceId, Span};
use crate::state::{Cut, Expired, Export};
use crate::version::Version;

fn until(millis: u64) -> Lifetime {
    Lifetime::Until(Deadline::from_millis(millis))
}

/// Applies `command` at `version` and `moment`.
fn at(state: &mut KvState, version: u64, moment: u64, command: Command) -> Outcome {
    state
        .apply_at(
            Version::new(version),
            Deadline::from_millis(moment),
            command,
        )
        .sure()
}

/// `a` lasting and `b` until 20, written at version 1 and moment 10.
fn living() -> KvState {
    let mut state = KvState::default();
    let batch = WriteBatch::new().put("a", "1").put_for("b", "2", until(20));
    let _written = at(&mut state, 1, 10, Command::Kv(batch));
    state
}

fn get(state: &KvState, key: &str) -> Option<Vec<u8>> {
    state.get(key.as_bytes()).sure().map(Cow::into_owned)
}

#[test]
fn reads_hide_values_from_their_deadline_on() {
    let mut state = living();
    assert_eq!(get(&state, "b"), Some(b"2".to_vec()), "before");
    assert_eq!(
        state
            .latest_by(Deadline::from_millis(19))
            .get(b"b")
            .sure()
            .as_deref(),
        Some(b"2".as_slice())
    );
    assert_eq!(
        state.latest_by(Deadline::from_millis(20)).get(b"b").sure(),
        None,
        "at the deadline, by the reader's clock"
    );
    assert_eq!(
        state.latest_by(Deadline::from_millis(5)).moment(),
        Deadline::from_millis(10),
        "never before the last command"
    );
    let _later = at(
        &mut state,
        2,
        25,
        Command::Kv(WriteBatch::new().put("c", "3")),
    );
    assert_eq!(get(&state, "b"), None, "after");
    assert_eq!(state.iter().map(Sure::sure).count(), 2, "a and c");
    assert_eq!(state.len().sure(), 2);
    let old = state.view(Version::new(1)).unwrap();
    assert_eq!(
        old.moment(),
        Deadline::from_millis(10),
        "the moment it was made at"
    );
    assert_eq!(
        old.get(b"b").sure().as_deref(),
        Some(b"2".as_slice()),
        "as it was"
    );
    assert_eq!(old.range(Unbounded, Unbounded).count(), 2, "a and b");
}

#[test]
fn the_clock_never_goes_back_and_moving_it_makes_a_version() {
    let mut state = living();
    let behind = at(
        &mut state,
        2,
        3,
        Command::Kv(WriteBatch::new().put_for("c", "3", until(15))),
    );
    assert_eq!(behind, Outcome::Committed(Version::new(2)));
    assert_eq!(
        state.now(),
        Deadline::from_millis(10),
        "an earlier stamp is the last"
    );
    assert_eq!(get(&state, "c"), Some(b"3".to_vec()));
    let mut noted = Vec::new();
    let empty = Script::new().get("c");
    let ran = state
        .apply_noting(
            Version::new(3),
            Deadline::from_millis(15),
            Command::Script(empty),
            |change| {
                noted.push(format!("{change:?}"));
            },
        )
        .sure();
    assert_eq!(
        ran,
        Outcome::Ran {
            at: Version::new(3),
            answers: vec![Answer::Value(None)],
        },
        "gone at its deadline"
    );
    assert_eq!(
        state.version(),
        Version::new(3),
        "made though it wrote nothing"
    );
    assert_eq!(noted, [format!("{:?}", Noted::Moment(Version::new(3)))]);
    assert_eq!(
        state.moment_of(Version::new(3)),
        Some(Deadline::from_millis(15))
    );
    assert_eq!(
        state.moment_of(Version::new(2)),
        None,
        "the clock did not move"
    );
    let moments: Vec<_> = state.moments().collect();
    assert_eq!(
        moments,
        [
            (Version::new(1), Deadline::from_millis(10)),
            (Version::new(3), Deadline::from_millis(15))
        ]
    );
    let behind = transaction(
        1,
        reading(&[b"c"], Vec::new()),
        WriteBatch::new().put("x", "1"),
    );
    let unmoved = at(&mut state, 4, 15, behind);
    assert!(matches!(unmoved, Outcome::Aborted(Abort::Conflict { .. })));
    assert_eq!(state.version(), Version::new(3), "nothing to make");
    assert_eq!(roundtrip(&state), Some(state), "the clock encodes");
}

#[test]
fn a_transaction_aborts_when_what_it_read_alive_is_gone() {
    let reads = || reading(&[b"b"], Vec::new());
    let write = || WriteBatch::new().put("x", "1");
    let mut state = living();
    let alive = at(&mut state, 2, 19, transaction(1, reads(), write()));
    assert_eq!(alive, Outcome::Committed(Version::new(2)), "still there");
    let mut state = living();
    let gone = at(&mut state, 2, 20, transaction(1, reads(), write()));
    assert_eq!(
        gone,
        Outcome::Aborted(Abort::Conflict {
            key: b"b".to_vec(),
            version: Version::new(2),
        }),
        "it read b alive"
    );
    assert_eq!(
        state.version(),
        Version::new(2),
        "the abort moved the clock"
    );
    let again = at(&mut state, 3, 21, transaction(2, reads(), write()));
    assert_eq!(
        again,
        Outcome::Committed(Version::new(3)),
        "read gone, still gone"
    );
    let scanned = reading(&[], vec![KeyRange::new(Unbounded, Unbounded)]);
    let mut state = living();
    let ranged = at(&mut state, 2, 30, transaction(1, scanned, write()));
    assert!(
        matches!(ranged, Outcome::Aborted(Abort::Conflict { .. })),
        "in a range"
    );
}

#[test]
fn a_reaper_removes_only_what_is_gone_and_parcels_skip_it() {
    let mut state = living();
    let reap = Script::new()
        .then(Op::Reap { key: b"a".to_vec() })
        .then(Op::Reap { key: b"b".to_vec() });
    let ran = at(&mut state, 2, 20, Command::Script(reap));
    assert_eq!(
        ran,
        Outcome::Ran {
            at: Version::new(2),
            answers: vec![Answer::Integer(0), Answer::Integer(1)],
        }
    );
    assert!(
        state.versions(b"b").sure().is_some(),
        "its versions stay readable"
    );
    let mut state = living();
    let _later = at(
        &mut state,
        2,
        25,
        Command::Kv(WriteBatch::new().put_for("c", "3", until(40))),
    );
    let mut export = Export::new(Span::FULL, Version::new(2), Cut::DEFAULT);
    let parcel = export.next_parcel(&state).sure().unwrap().unwrap();
    let entries: Vec<_> = parcel
        .entries()
        .map(|(key, stored)| (key.to_vec(), stored.value().to_vec(), stored.lifetime()))
        .collect();
    assert_eq!(
        entries,
        [
            (b"a".to_vec(), b"1".to_vec(), Lifetime::Lasting),
            (b"c".to_vec(), b"3".to_vec(), until(40)),
        ],
        "b is gone, c keeps its deadline"
    );
}

#[test]
fn a_split_keeps_the_clock_on_both_sides() {
    let mut state = living();
    let right = state
        .split_off(b"b", crate::state::Memory::default())
        .sure();
    assert_eq!(right.now(), state.now());
    assert_eq!(
        right.view(Version::new(1)).unwrap().moment(),
        Deadline::from_millis(10)
    );
}

#[test]
fn expired_keys_are_found_a_stretch_at_a_time() {
    let found = |keys: &[&str], next: Option<&str>, soonest: Option<u64>| Expired {
        keys: keys.iter().map(|key| key.as_bytes().to_vec()).collect(),
        next: next.map(|key| key.as_bytes().to_vec()),
        soonest: soonest.map(Deadline::from_millis),
    };
    let mut state = KvState::default();
    let batch = WriteBatch::new()
        .put_for("a", "1", until(20))
        .put("b", "2")
        .put_for("c", "3", until(30))
        .put_for("d", "4", until(20))
        .put_for("e", "5", until(40));
    let _written = at(&mut state, 1, 10, Command::Kv(batch));
    let _removed = at(
        &mut state,
        2,
        10,
        Command::Kv(WriteBatch::new().delete("e")),
    );
    assert_eq!(
        state.expired(b"", 9, Deadline::ZERO).sure(),
        found(&[], None, Some(20)),
        "none yet"
    );
    assert_eq!(
        state.expired(b"", 9, Deadline::from_millis(25)).sure(),
        found(&["a", "d"], None, Some(30)),
        "by a later moment"
    );
    let _moved = at(&mut state, 3, 25, Command::Kv(WriteBatch::new()));
    assert_eq!(
        state.expired(b"", 2, Deadline::ZERO).sure(),
        found(&["a"], Some("c"), None),
        "the first two"
    );
    assert_eq!(
        state.expired(b"c", 2, Deadline::ZERO).sure(),
        found(&["d"], None, Some(30)),
        "from c, removed e not counted"
    );
    assert_eq!(
        state.expired(b"b", 1, Deadline::ZERO).sure(),
        found(&[], Some("c"), None),
        "one"
    );
    let reaped = at(
        &mut state,
        4,
        25,
        Command::Script(
            Script::new()
                .then(Op::Reap { key: b"a".to_vec() })
                .then(Op::Reap { key: b"b".to_vec() }),
        ),
    );
    assert!(matches!(reaped, Outcome::Ran { .. }), "{reaped:?}");
    assert_eq!(
        state.expired(b"", 9, Deadline::ZERO).sure(),
        found(&["d"], None, Some(30)),
        "a reaped"
    );
    assert_eq!(
        state.get(b"b").sure().as_deref(),
        Some(&b"2"[..]),
        "b lasts"
    );
}

/// The transaction `id` that read `reads` as of version 1 and writes `w`,
/// decided there.
fn across(id: u128, reads: ReadSet) -> Prepare {
    let writes = WriteBatch::new().put("w", "1");
    let transaction = Transaction::new(Version::new(1), reads, writes);
    let part = Part::new(SpaceId::DEFAULT, transaction);
    let primary = Primary::new(SpaceId::DEFAULT, "w");
    Prepare::alone(TxnId::new(id), primary, Deadline::from_millis(1000), part).unwrap()
}

/// A shard that read `reads` in a transaction prepared at moment 10, and what
/// it answered.
fn prepared(reads: ReadSet) -> (KvState, Moments) {
    let mut state = living();
    let outcome = at(&mut state, 2, 10, Command::Prepare(across(1, reads)));
    let Outcome::Prepared { moments, .. } = outcome else {
        panic!("{outcome:?}");
    };
    (state, moments)
}

/// How transaction 1 comes out, told at `moment` to commit at `moments`.
fn commit(state: &mut KvState, moment: u64, moments: Moments) -> Outcome {
    let primary = Primary::new(SpaceId::DEFAULT, "w");
    let decision = Decision::Commit(moments);
    let decide = Decide::new(
        TxnId::new(1),
        primary,
        Deadline::from_millis(1000),
        decision,
    );
    at(state, 3, moment, Command::Decide(decide))
}

#[test]
fn a_part_says_when_what_it_read_expires() {
    assert!(living().is_clear(), "nothing is prepared");
    let past = Moments::past(Deadline::from_millis(10));
    let expires = past.until(Deadline::from_millis(20));
    let all = || vec![KeyRange::new(Unbounded, Unbounded)];
    for (reads, moments, what) in [
        (reading(&[b"b"], Vec::new()), expires, "b"),
        (reading(&[], all()), expires, "a range over b"),
        (
            reading(&[b"a", b"z"], Vec::new()),
            past,
            "a lasts, z is not there",
        ),
    ] {
        let (state, told) = prepared(reads);
        assert_eq!(told, moments, "{what}");
        assert!(!state.is_clear(), "{what}: not decided");
    }
}

#[test]
fn a_transaction_commits_before_what_it_read_expires_or_not_at_all() {
    let rolled_back = Outcome::Aborted(Abort::RolledBack(TxnId::new(1)));
    let any = Moments::since(Deadline::ZERO);
    let millis = Deadline::from_millis;
    for (moment, told, commits, what) in [
        (19, any, true, "b lives"),
        (20, any, false, "b expired"),
        (
            12,
            any.until(millis(12)),
            false,
            "what another part read expired",
        ),
        (12, any.until(millis(13)), true, "it lives"),
        (
            12,
            Moments::since(millis(20)),
            false,
            "another part is past it",
        ),
    ] {
        let (mut state, _) = prepared(reading(&[b"b"], Vec::new()));
        let mut decoded = roundtrip(&state).unwrap();
        let outcome = commit(&mut state, moment, told);
        assert_eq!(matches!(outcome, Outcome::Decided(_)), commits, "{what}");
        assert_eq!(state.get(b"w").sure().is_some(), commits, "{what}: w");
        if !commits {
            assert_eq!(outcome, rolled_back, "{what}");
        }
        // A snapshot does not forget when b expires.
        assert_eq!(
            commit(&mut decoded, moment, told),
            outcome,
            "{what}: decoded"
        );
    }
}

#[test]
fn a_part_told_that_its_transaction_committed_commits_though_a_value_expired_since() {
    let (mut state, _) = prepared(reading(&[b"b"], Vec::new()));
    let primary = Primary::new(SpaceId::DEFAULT, "w");
    let committed = Decision::Committed(Deadline::from_millis(15));
    let decide = Decide::new(
        TxnId::new(1),
        primary,
        Deadline::from_millis(1000),
        committed,
    );
    let outcome = at(&mut state, 3, 30, Command::Decide(decide));
    assert!(matches!(outcome, Outcome::Decided(_)), "{outcome:?}");
}

/// A batch that writes `w`, for 20 milliseconds.
fn briefly() -> WriteBatch {
    let ends = Ends::After(Duration::from_millis(20));
    WriteBatch::new().put_for("w", "1", ends)
}

/// How long the value `state` holds at `w` lives.
fn lives(state: &KvState) -> Option<Lifetime> {
    state.stored(b"w").sure().map(|(_, lifetime)| lifetime)
}

#[test]
fn a_value_lives_so_long_after_the_moment_the_shard_writes_it_at() {
    let mut state = living();
    let _written = at(&mut state, 2, 15, Command::Kv(briefly()));
    assert_eq!(lives(&state), Some(until(35)), "a batch");
    let transaction = Transaction::new(Version::new(2), ReadSet::default(), briefly());
    let _written = at(&mut state, 3, 19, Command::Txn(transaction));
    assert_eq!(lives(&state), Some(until(39)), "a transaction");
}

/// A shard that hears late that a transaction committed gives its values the
/// end that the others gave theirs.
#[test]
fn a_transaction_s_values_end_so_long_after_it_committed_on_every_shard() {
    let transaction = Transaction::new(Version::new(1), ReadSet::default(), briefly());
    let part = Part::new(SpaceId::DEFAULT, transaction);
    let primary = Primary::new(SpaceId::DEFAULT, "w");
    let deadline = Deadline::from_millis(1000);
    let id = TxnId::new(7);
    let prepare = Prepare::alone(id, primary.clone(), deadline, part).unwrap();
    let committed = Decision::Committed(Deadline::from_millis(15));
    let mut state = living();
    let _prepared = at(&mut state, 2, 12, Command::Prepare(prepare));
    let decide = Decide::new(id, primary, deadline, committed);
    let told = at(&mut state, 3, 25, Command::Decide(decide));
    assert!(matches!(told, Outcome::Decided(_)), "{told:?}");
    assert_eq!(lives(&state), Some(until(35)));
}
