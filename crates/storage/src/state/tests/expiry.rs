//! Values with deadlines: what reads and commands see as the clock the
//! commands carry moves on.

use std::ops::Bound::Unbounded;

use super::{KvState, Noted, Sure, reading, roundtrip, transaction};
use crate::across::Deadline;
use crate::command::Command;
use crate::command::batch::WriteBatch;
use crate::command::script::Script;
use crate::lifetime::Lifetime;
use crate::outcome::{Abort, Answer, Outcome};
use crate::span::Span;
use crate::state::{Cut, Export};
use crate::version::Version;

fn until(millis: u64) -> Lifetime {
    Lifetime::Until(Deadline::new(millis))
}

/// Applies `command` at `version` and `moment`.
fn at(state: &mut KvState, version: u64, moment: u64, command: Command) -> Outcome {
    state
        .apply_at(Version::new(version), Deadline::new(moment), command)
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
    state
        .get(key.as_bytes())
        .sure()
        .map(|value| value.into_owned())
}

#[test]
fn reads_hide_values_from_their_deadline_on() {
    let mut state = living();
    assert_eq!(get(&state, "b"), Some(b"2".to_vec()), "before");
    assert_eq!(
        state
            .latest_by(Deadline::new(19))
            .get(b"b")
            .sure()
            .as_deref(),
        Some(b"2".as_slice())
    );
    assert_eq!(
        state.latest_by(Deadline::new(20)).get(b"b").sure(),
        None,
        "at the deadline, by the reader's clock"
    );
    assert_eq!(
        state.latest_by(Deadline::new(5)).moment(),
        Deadline::new(10),
        "never before the last command"
    );
    let _later = at(
        &mut state,
        2,
        25,
        Command::Kv(WriteBatch::new().put("c", "3")),
    );
    assert_eq!(get(&state, "b"), None, "after");
    let entries: Vec<_> = state.iter().map(Sure::sure).collect();
    assert_eq!(entries.len(), 2, "a and c");
    assert_eq!(state.len().sure(), 2);
    let old = state.view(Version::new(1)).unwrap();
    assert_eq!(old.moment(), Deadline::new(10), "the moment it was made at");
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
        Deadline::new(10),
        "an earlier stamp is the last"
    );
    assert_eq!(get(&state, "c"), Some(b"3".to_vec()));
    let mut noted = Vec::new();
    let empty = Script::new().get("c");
    let ran = state
        .apply_noting(
            Version::new(3),
            Deadline::new(15),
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
    assert_eq!(state.moment_of(Version::new(3)), Some(Deadline::new(15)));
    assert_eq!(
        state.moment_of(Version::new(2)),
        None,
        "the clock did not move"
    );
    let moments: Vec<_> = state.moments().collect();
    assert_eq!(
        moments,
        [
            (Version::new(1), Deadline::new(10)),
            (Version::new(3), Deadline::new(15))
        ]
    );
    let stale = transaction(
        1,
        reading(&[b"c"], Vec::new()),
        WriteBatch::new().put("x", "1"),
    );
    let unmoved = at(&mut state, 4, 15, stale);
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
    let scanned = reading(
        &[],
        vec![crate::command::txn::KeyRange::new(Unbounded, Unbounded)],
    );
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
        .then(crate::command::script::Op::Reap { key: b"a".to_vec() })
        .then(crate::command::script::Op::Reap { key: b"b".to_vec() });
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
        Deadline::new(10)
    );
}
