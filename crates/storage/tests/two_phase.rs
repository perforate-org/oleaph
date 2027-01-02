//! The two phases of a transaction across shards on one shard's state:
//! what a prepared transaction locks, how a decision applies, and that a
//! decision is made once however often it is told.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test code: a failure should panic with context"
)]

use std::ops::Bound::{Excluded, Included};

use criterion as _;
use oleaph_codec::Reader;
use oleaph_levels::Level;
use oleaph_storage::Sure as _;
use oleaph_storage::{
    Abort, Collect, Command, Contents, Deadline, Decide, Decided, Decision, Draft, End, Fate,
    Finished, Handing, KvState, Lock, Moments, Noted, Outcome, Outline, Prepare, Primary, Sought,
    SpaceId, Span, Spans, Stage, Stamp, Standing, Transaction, TxnId, Version, Versions, Way,
    WriteBatch,
};

/// `key` of the default space, as a primary.
fn primary(key: &str) -> Primary {
    Primary::new(SpaceId::DEFAULT, key)
}
use proptest as _;
use tempfile as _;

/// A state that holds `a = 1` and `b = 2`, both written at version 1.
fn state() -> KvState {
    let mut state = KvState::default();
    let batch = WriteBatch::new().put("a", "1").put("b", "2");
    let _outcome = state.apply(Version::new(1), Command::Kv(batch)).sure();
    state
}

/// When the coordinator of every transaction here means to decide it.
const DEADLINE: Deadline = Deadline::from_millis(1_000);

/// The start of the clock, which the commands here apply at.
const START: Deadline = Deadline::ZERO;

/// When a transaction prepared at the start commits at the earliest.
const PAST: Deadline = Deadline::from_nanos(1);

/// The part of the transaction `id` that reads `a` and writes `b`, with
/// `a` as its primary key.
fn part(state: &KvState, id: u128) -> Prepare {
    let mut draft = Draft::new(state.version());
    let _a = draft.get(state, b"a").unwrap();
    draft.put("b", "3");
    Prepare::alone(
        TxnId::new(id),
        primary("a"),
        DEADLINE,
        draft.into_part(SpaceId::DEFAULT),
    )
    .unwrap()
}

/// The transaction `draft` writes.
fn writes(draft: Draft) -> Transaction {
    match draft.finish() {
        Finished::Writes(transaction) => transaction,
        Finished::Reads(read) => panic!("it writes: {read:?}"),
    }
}

fn decide(id: u128, decision: Decision) -> Command {
    Command::Decide(Decide::new(
        TxnId::new(id),
        primary("a"),
        DEADLINE,
        decision,
    ))
}

fn locked(key: &str, id: u128) -> Outcome {
    Outcome::Aborted(Abort::Locked {
        key: key.as_bytes().to_vec(),
        by: TxnId::new(id),
        primary: primary("a"),
        deadline: DEADLINE,
    })
}

#[test]
fn a_prepared_transaction_locks_what_it_read_and_writes() {
    let mut state = state();
    let prepare = Command::Prepare(part(&state, 7));
    assert_eq!(
        state.apply(Version::new(2), prepare).sure(),
        Outcome::Prepared {
            version: Version::new(1),
            moments: Moments::past(START)
        },
        "prepared"
    );
    assert!(state.is_locked(), "locked");
    let pending: Vec<_> = state
        .pending()
        .map(|prepared| {
            (
                prepared.id(),
                prepared.primary().clone(),
                prepared.deadline(),
            )
        })
        .collect();
    assert_eq!(
        pending,
        [(TxnId::new(7), primary("a"), DEADLINE)],
        "pending"
    );
    assert_eq!(
        state.get(b"b").sure().as_deref(),
        Some(b"2".as_slice()),
        "held back"
    );

    let write_read = Command::Kv(WriteBatch::new().put("a", "9"));
    assert_eq!(
        state.apply(Version::new(3), write_read).sure(),
        locked("a", 7),
        "read"
    );
    let write_written = Command::Kv(WriteBatch::new().delete("b"));
    assert_eq!(
        state.apply(Version::new(4), write_written).sure(),
        locked("b", 7),
        "written"
    );
    let elsewhere = Command::Kv(WriteBatch::new().put("c", "3"));
    assert_eq!(
        state.apply(Version::new(5), elsewhere).sure(),
        Outcome::Committed(Version::new(5)),
        "an unlocked key"
    );

    let mut reader = Draft::new(state.version());
    let _b = reader.get(&state, b"b").unwrap();
    reader.put("c", "4");
    let reads_written = Command::Txn(writes(reader));
    assert_eq!(
        state.apply(Version::new(6), reads_written).sure(),
        locked("b", 7),
        "get"
    );
    let mut scanner = Draft::new(state.version());
    let _entries = scanner
        .range(&state, Excluded(b"a"), Included(b"b"))
        .unwrap();
    scanner.put("c", "4");
    let scans_written = Command::Txn(writes(scanner));
    assert_eq!(
        state.apply(Version::new(7), scans_written).sure(),
        locked("b", 7),
        "range"
    );
    let mut sharer = Draft::new(state.version());
    let _a = sharer.get(&state, b"a").unwrap();
    sharer.put("c", "5");
    let shares_a_read = Command::Txn(writes(sharer));
    assert_eq!(
        state.apply(Version::new(8), shares_a_read).sure(),
        Outcome::Committed(Version::new(8)),
        "reads do not conflict with reads"
    );
    let mut splitter = state.clone();
    let right = splitter
        .split_off(b"a", oleaph_storage::Memory::default())
        .sure();
    assert!(right.is_locked() && !splitter.is_locked(), "by primary key");
}

#[test]
fn a_split_hands_each_decision_to_the_half_of_its_primary_key() {
    let mut state = state();
    let elsewhere = Decide::new(TxnId::new(9), primary("z"), DEADLINE, Decision::Abort);
    let _decided = state
        .apply(Version::new(2), Command::Decide(elsewhere))
        .sure();
    let _here = state
        .apply(Version::new(3), decide(8, Decision::Abort))
        .sure();
    let right = state
        .split_off(b"m", oleaph_storage::Memory::default())
        .sure();
    assert_eq!(
        right.decided(TxnId::new(9)),
        Some(Decided::Aborted),
        "right"
    );
    assert_eq!(state.decided(TxnId::new(9)), None, "not left");
    assert_eq!(state.decided(TxnId::new(8)), Some(Decided::Aborted), "left");
    assert_eq!(right.decided(TxnId::new(8)), None, "not right");
}

#[test]
fn a_split_hands_each_prepared_part_to_the_half_of_its_primary_key() {
    let mut state = state();
    let _here = state
        .apply(Version::new(2), Command::Prepare(part(&state, 7)))
        .sure();
    let mut draft = Draft::new(state.version());
    draft.put("c", "1");
    let far = Prepare::alone(
        TxnId::new(9),
        primary("z"),
        DEADLINE,
        draft.into_part(SpaceId::DEFAULT),
    )
    .unwrap();
    let _far = state.apply(Version::new(3), Command::Prepare(far)).sure();
    let right = state
        .split_off(b"m", oleaph_storage::Memory::default())
        .sure();
    let ids = |half: &KvState| half.pending().map(Prepare::id).collect::<Vec<_>>();
    assert_eq!(ids(&state), [TxnId::new(7)], "left");
    assert_eq!(ids(&right), [TxnId::new(9)], "right");
}

#[test]
fn a_state_fits_a_span_only_with_every_part_it_holds() {
    let mut state = KvState::default();
    let _prepared = state
        .apply(Version::new(1), Command::Prepare(part(&state, 7)))
        .sure();
    let all = Span::new("", End::Unbounded).unwrap();
    assert!(state.fits(&Spans::from(&all)).sure(), "every key");
    let after = Span::new("c", End::Unbounded).unwrap();
    assert!(
        !state.fits(&Spans::from(&after)).sure(),
        "the part reads a and writes b"
    );
}

#[test]
fn a_commit_applies_the_writes_held_back_once() {
    let mut state = state();
    let _prepared = state
        .apply(Version::new(2), Command::Prepare(part(&state, 7)))
        .sure();
    assert_eq!(
        state
            .apply(
                Version::new(3),
                decide(7, Decision::Commit(Moments::since(START)))
            )
            .sure(),
        Outcome::Decided(Stamp::new(Version::new(3), PAST)),
        "committed"
    );
    assert_eq!(
        state.get(b"b").sure().as_deref(),
        Some(b"3".as_slice()),
        "written"
    );
    assert!(!state.is_locked(), "unlocked");
    assert_eq!(
        state.decided(TxnId::new(7)),
        Some(Decided::Committed(Stamp::new(Version::new(3), PAST))),
        "recorded"
    );
    for (version, command) in [
        (4, decide(7, Decision::Commit(Moments::since(START)))),
        (5, decide(7, Decision::Abort)),
        (6, Command::Prepare(part(&state, 7))),
    ] {
        assert_eq!(
            state.apply(Version::new(version), command).sure(),
            Outcome::Decided(Stamp::new(Version::new(3), PAST)),
            "told again at {version}"
        );
    }
    assert!(!state.is_locked(), "a late prepare locks nothing");
    assert_eq!(state.version(), Version::new(3), "nothing more written");
}

#[test]
fn an_abort_drops_the_writes_and_outlasts_a_late_prepare() {
    let mut state = state();
    let rolled_back = Outcome::Aborted(Abort::RolledBack(TxnId::new(7)));
    let _prepared = state
        .apply(Version::new(2), Command::Prepare(part(&state, 7)))
        .sure();
    assert_eq!(
        state
            .apply(Version::new(3), decide(7, Decision::Abort))
            .sure(),
        rolled_back,
        "aborted"
    );
    assert_eq!(
        state.get(b"b").sure().as_deref(),
        Some(b"2".as_slice()),
        "not written"
    );
    assert!(!state.is_locked(), "unlocked");
    let late = Command::Prepare(part(&state, 7));
    assert_eq!(
        state.apply(Version::new(4), late).sure(),
        rolled_back,
        "late"
    );
    assert!(!state.is_locked(), "still unlocked");
    assert_eq!(
        state
            .apply(
                Version::new(5),
                decide(8, Decision::Commit(Moments::since(START)))
            )
            .sure(),
        Outcome::Aborted(Abort::RolledBack(TxnId::new(8))),
        "a commit of a part never prepared"
    );
    assert_eq!(
        state.decided(TxnId::new(8)),
        Some(Decided::Aborted),
        "aborted"
    );
}

#[test]
fn a_prepare_checks_its_reads_and_the_locks() {
    let mut state = state();
    let outdated = part(&state, 7);
    let _changed = state
        .apply(
            Version::new(2),
            Command::Kv(WriteBatch::new().put("a", "5")),
        )
        .sure();
    assert!(
        matches!(
            state
                .apply(Version::new(3), Command::Prepare(outdated))
                .sure(),
            Outcome::Aborted(Abort::Conflict { .. })
        ),
        "a read changed"
    );
    let _prepared = state
        .apply(Version::new(4), Command::Prepare(part(&state, 7)))
        .sure();
    assert_eq!(
        state
            .apply(Version::new(5), Command::Prepare(part(&state, 7)))
            .sure(),
        Outcome::Prepared {
            version: Version::new(2),
            moments: Moments::past(START)
        },
        "the same part again"
    );
    assert_eq!(
        state
            .apply(Version::new(6), Command::Prepare(part(&state, 8)))
            .sure(),
        locked("b", 7),
        "another transaction's lock"
    );
}

#[test]
fn locks_and_decisions_survive_encoding() {
    let mut state = state();
    let _prepared = state
        .apply(Version::new(2), Command::Prepare(part(&state, 7)))
        .sure();
    let _decided = state
        .apply(Version::new(3), decide(8, Decision::Abort))
        .sure();
    let _committing = state
        .apply(Version::new(4), Command::Prepare(part(&state, 9)))
        .sure();
    let _committed = state
        .apply(
            Version::new(5),
            decide(9, Decision::Commit(Moments::since(START))),
        )
        .sure();
    let mut out = Vec::new();
    state.encode(&mut out).unwrap();
    let decoded = KvState::decode(&mut Reader::new(&out)).unwrap();
    assert_eq!(decoded, state, "roundtrip");
    assert!(decoded.is_locked(), "still locked");
    assert_eq!(
        decoded.decided(TxnId::new(8)),
        Some(Decided::Aborted),
        "kept"
    );
}

#[test]
fn commands_of_both_phases_roundtrip() {
    let state = state();
    for command in [
        Command::Prepare(part(&state, u128::MAX)),
        Command::Prepare(
            Prepare::alone(
                TxnId::new(1),
                primary(""),
                Deadline::MAX,
                Draft::new(state.version()).into_part(SpaceId::DEFAULT),
            )
            .unwrap(),
        ),
        decide(1, Decision::Commit(Moments::since(START))),
        decide(2, Decision::Abort),
    ] {
        let encoded = command.clone().encode().unwrap();
        assert_eq!(
            Command::decode(Level::FIRST, encoded.payload()),
            Ok(command),
            "roundtrip"
        );
    }
    assert_eq!(TxnId::new(255).to_string(), "tff", "display");
}

/// A step of collecting at `horizon` milliseconds.
const fn fence(horizon: u64) -> Command {
    Command::Collect(Collect::Fence(Deadline::from_millis(horizon)))
}

const fn forget(horizon: u64) -> Command {
    Command::Collect(Collect::Forget(Deadline::from_millis(horizon)))
}

#[test]
fn a_fence_waits_for_the_transactions_prepared_before_it() {
    let mut state = state();
    let _prepared = state
        .apply(Version::new(2), Command::Prepare(part(&state, 7)))
        .sure();
    let held = Outcome::Aborted(Abort::Held {
        by: TxnId::new(7),
        primary: primary("a"),
        deadline: DEADLINE,
    });
    assert_eq!(
        state.apply(Version::new(3), fence(1_001)).sure(),
        held,
        "held"
    );
    assert_eq!(
        state.apply(Version::new(4), fence(1_000)).sure(),
        Outcome::Committed(Version::new(1)),
        "a fence at the deadline passes"
    );
    let _aborted = state
        .apply(Version::new(5), decide(7, Decision::Abort))
        .sure();
    assert_eq!(
        state.apply(Version::new(6), fence(1_001)).sure(),
        Outcome::Committed(Version::new(1)),
        "once it is decided"
    );
    assert_eq!(state.version(), Version::new(1), "nothing written");
}

//= docs/architecture.md#transactions
//# A `Prepare` that arrives late is refused, so it cannot bring a lock back.
#[test]
fn behind_the_fence_nothing_is_prepared_or_decided_and_decisions_are_forgotten() {
    let mut state = state();
    let _aborted = state
        .apply(Version::new(2), decide(7, Decision::Abort))
        .sure();
    let _prepared = state
        .apply(Version::new(3), Command::Prepare(part(&state, 8)))
        .sure();
    let _committed = state
        .apply(
            Version::new(4),
            decide(8, Decision::Commit(Moments::since(START))),
        )
        .sure();
    assert_eq!(
        state.apply(Version::new(5), forget(2_000)).sure(),
        Outcome::Committed(Version::new(4)),
        "forgets"
    );
    assert_eq!(
        state.decided(TxnId::new(7)),
        Some(Decided::Aborted),
        "nothing before the fence"
    );
    assert_eq!(state.decisions().count(), 2, "both kept");
    let _fenced = state.apply(Version::new(6), fence(2_000)).sure();
    let _lower = state.apply(Version::new(7), fence(500)).sure();
    let _forgotten = state.apply(Version::new(8), forget(3_000)).sure();
    assert_eq!(state.decided(TxnId::new(7)), None, "forgotten");
    assert_eq!(state.decisions().count(), 0, "none kept");
    assert_eq!(state.decided(TxnId::new(8)), None, "forgotten too");
    let fenced = |id| Outcome::Aborted(Abort::Fenced(TxnId::new(id)));
    assert_eq!(
        state
            .apply(Version::new(9), Command::Prepare(part(&state, 7)))
            .sure(),
        fenced(7),
        "a late prepare"
    );
    assert_eq!(
        state
            .apply(
                Version::new(10),
                decide(8, Decision::Commit(Moments::since(START)))
            )
            .sure(),
        fenced(8),
        "a late decision"
    );
    assert!(!state.is_locked(), "nothing locked");
    assert_eq!(state.decided(TxnId::new(8)), None, "nor recorded");
    let later = |id| {
        let mut draft = Draft::new(state.version());
        draft.put("c", "1");
        Prepare::alone(
            TxnId::new(id),
            primary("c"),
            Deadline::from_millis(2_000),
            draft.into_part(SpaceId::DEFAULT),
        )
        .unwrap()
    };
    assert_eq!(
        state
            .apply(Version::new(11), Command::Prepare(later(9)))
            .sure(),
        Outcome::Prepared {
            version: Version::new(4),
            moments: Moments::past(PAST)
        },
        "a transaction at the fence"
    );
    let right = state
        .split_off(b"b", oleaph_storage::Memory::default())
        .sure();
    assert!(right.is_locked(), "by its primary key");
    let mut right = right;
    assert_eq!(
        right
            .apply(Version::new(12), Command::Prepare(part(&state, 10)))
            .sure(),
        fenced(10),
        "the other half keeps the fence"
    );
}

/// A primary fenced before its part came never committed the transaction,
/// and says so until it forgets: another shard that holds a part prepared
/// asks it, and is fenced itself only once told.
#[test]
fn behind_the_fence_a_transaction_never_prepared_is_aborted_until_it_is_forgotten() {
    let mut state = state();
    let _fenced = state.apply(Version::new(2), fence(2_000)).sure();
    let rolled_back = Outcome::Aborted(Abort::RolledBack(TxnId::new(7)));
    assert_eq!(
        state
            .apply(Version::new(3), decide(7, Decision::Abort))
            .sure(),
        rolled_back,
        "never decided, so aborted"
    );
    assert_eq!(
        state
            .apply(
                Version::new(4),
                decide(7, Decision::Commit(Moments::since(START)))
            )
            .sure(),
        rolled_back,
        "for good"
    );
    let _forgotten = state.apply(Version::new(5), forget(2_000)).sure();
    let fenced = Outcome::Aborted(Abort::Fenced(TxnId::new(7)));
    assert_eq!(
        state
            .apply(Version::new(6), decide(7, Decision::Abort))
            .sure(),
        fenced,
        "it may have been decided"
    );
    let mut out = Vec::new();
    state.encode(&mut out).unwrap();
    let mut decoded = KvState::decode(&mut Reader::new(&out)).unwrap();
    let mut right = state
        .split_off(b"b", oleaph_storage::Memory::default())
        .sure();
    for (copy, what) in [(&mut decoded, "read back"), (&mut right, "split off")] {
        assert_eq!(
            copy.apply(Version::new(7), decide(7, Decision::Abort))
                .sure(),
            fenced,
            "{what}"
        );
    }
}

#[test]
fn the_fence_and_what_it_kept_survive_encoding() {
    let mut state = state();
    let _aborted = state
        .apply(Version::new(2), decide(7, Decision::Abort))
        .sure();
    let _fenced = state.apply(Version::new(3), fence(2_000)).sure();
    let mut out = Vec::new();
    state.encode(&mut out).unwrap();
    let mut decoded = KvState::decode(&mut Reader::new(&out)).unwrap();
    assert_eq!(decoded, state, "roundtrip");
    assert_eq!(
        decoded
            .apply(Version::new(4), Command::Prepare(part(&state, 8)))
            .sure(),
        Outcome::Aborted(Abort::Fenced(TxnId::new(8))),
        "still fenced"
    );
}

#[test]
fn a_deadline_passes_after_its_moment() {
    assert!(!DEADLINE.has_passed(Deadline::from_millis(999)), "before");
    assert!(!DEADLINE.has_passed(DEADLINE), "at");
    assert!(DEADLINE.has_passed(Deadline::from_millis(1_001)), "after");
    assert_eq!(DEADLINE.millis(), 1_000, "millis");
    assert_eq!(DEADLINE.to_string(), "1000000000ns", "display");
}

#[test]
fn the_primary_key_is_the_first_key_written() {
    let state = state();
    let mut draft = Draft::new(state.version());
    assert_eq!(draft.first_write(), None, "nothing written");
    let _a = draft.get(&state, b"a").unwrap();
    assert_eq!(draft.first_write(), None, "only read");
    draft.put("c", "1");
    draft.delete("b");
    assert_eq!(draft.first_write(), Some(b"b".as_slice()), "in key order");
}

#[test]
fn a_shard_prepares_only_a_part_its_outline_names() {
    let mut state = state();
    let mut draft = Draft::new(state.version());
    draft.put("b", "3");
    let piece = draft.into_part(SpaceId::DEFAULT);
    let mut other = Draft::new(state.version());
    other.put("c", "3");
    let elsewhere = other.into_part(SpaceId::DEFAULT).digest().unwrap();
    let outline = Outline::of([elsewhere]).unwrap();
    let unlisted = Prepare::new(TxnId::new(1), primary("b"), DEADLINE, outline, piece);
    assert_eq!(
        state
            .apply(Version::new(2), Command::Prepare(unlisted))
            .sure(),
        Outcome::Aborted(Abort::Unlisted(TxnId::new(1))),
        "not in the transaction"
    );
    assert_eq!(
        state
            .apply(
                Version::new(3),
                Command::Kv(WriteBatch::new().put("b", "4"))
            )
            .sure(),
        Outcome::Committed(Version::new(3)),
        "it locked nothing"
    );
    let mut listed = Draft::new(state.version());
    listed.put("b", "5");
    let listed = listed.into_part(SpaceId::DEFAULT);
    let both = Outline::of([elsewhere, listed.digest().unwrap()]).unwrap();
    let listed = Prepare::new(TxnId::new(2), primary("b"), DEADLINE, both, listed);
    assert_eq!(
        state
            .apply(Version::new(4), Command::Prepare(listed))
            .sure(),
        Outcome::Prepared {
            version: Version::new(3),
            moments: Moments::past(START)
        },
        "one part of several"
    );
}

#[test]
fn a_part_fits_only_a_shard_of_its_space() {
    let state = state();
    let span = Span::new("", End::Unbounded).unwrap();
    let prepare = Command::Prepare(part(&state, 1));
    assert!(
        prepare.fits(SpaceId::DEFAULT, &Spans::from(&span)),
        "its space"
    );
    assert!(
        !prepare.fits(SpaceId::new(1), &Spans::from(&span)),
        "another"
    );
}

#[test]
fn a_shard_shows_where_each_transaction_stands() {
    let mut state = state();
    let prepare = part(&state, 7);
    let outline = prepare.outline().digest();
    let part = prepare.part().digest().unwrap();
    let mut noted = Vec::new();
    let _prepared = state
        .apply_noting(
            Version::new(2),
            Deadline::ZERO,
            Command::Prepare(prepare),
            |change| {
                noted.push(format!("{change:?}"));
            },
        )
        .sure();
    assert_eq!(noted, ["Txn(TxnId(7))"], "the prepare");
    let prepared = Standing::new(
        primary("a"),
        DEADLINE,
        Stage::Prepared {
            outline,
            part,
            turn: 0,
            moments: Moments::past(START),
        },
    );
    assert_eq!(state.standing(TxnId::new(7)), Some(prepared.clone()));
    let _aborted = state
        .apply(Version::new(3), decide(5, Decision::Abort))
        .sure();
    let aborted = Standing::new(
        primary("a"),
        DEADLINE,
        Stage::Decided {
            outline: None,
            decided: Decided::Aborted,
        },
    );
    let all: Vec<(TxnId, Standing)> = state.standings().collect();
    assert_eq!(
        all,
        [(TxnId::new(5), aborted), (TxnId::new(7), prepared)],
        "in id order, prepared or decided"
    );
    noted.clear();
    let _committed = state
        .apply_noting(
            Version::new(4),
            Deadline::ZERO,
            decide(7, Decision::Commit(Moments::since(START))),
            |change| {
                noted.push(if let Noted::Key(key, holds) = change {
                    format!("Key({key:?}) of {:?}", holds.map(Versions::count))
                } else {
                    format!("{change:?}")
                });
            },
        )
        .sure();
    assert_eq!(
        noted,
        [
            "Txn(TxnId(7))",
            "Moment(Version(4))",
            "Took([98], 3, 3)",
            "Put(Version(4), [98], Some(Stored { lifetime: Lasting, value: [51] }))",
            "Key([98]) of Some(2)"
        ],
        "the decision and its write"
    );
    let committed = Stage::Decided {
        outline: Some(outline),
        decided: Decided::Committed(Stamp::new(Version::new(4), PAST)),
    };
    assert_eq!(
        state
            .standing(TxnId::new(7))
            .map(|standing| standing.stage()),
        Some(committed),
        "with the outline it was prepared with"
    );
    let horizon = Deadline::from_millis(DEADLINE.millis() + 1);
    let _fenced = state
        .apply(Version::new(5), Command::Collect(Collect::Fence(horizon)))
        .sure();
    noted.clear();
    let _forgot = state
        .apply_noting(
            Version::new(6),
            Deadline::ZERO,
            Command::Collect(Collect::Forget(horizon)),
            |change| {
                noted.push(format!("{change:?}"));
            },
        )
        .sure();
    assert_eq!(noted, ["Txn(TxnId(5))", "Txn(TxnId(7))"], "each forgotten");
    assert_eq!(state.standing(TxnId::new(7)), None, "forgotten");
    assert_eq!(state.standings().count(), 0, "all of them");
}

/// The lock of the transaction `id`, decided at `a`.
fn lock(id: u128) -> Lock {
    Lock::new(TxnId::new(id), primary("a"), DEADLINE)
}

#[test]
fn a_read_learns_of_the_parts_prepared_beside_what_it_reads() {
    let mut state = state();
    let beside = |on: &KvState, key: &str| {
        let keys = [key.as_bytes().to_vec()];
        on.beside(Sought::Keys(&keys)).collect::<Vec<Lock>>()
    };
    let prepare = Command::Prepare(part(&state, 7));
    assert!(beside(&state, "b").is_empty(), "nothing prepared");
    let _prepared = state.apply(Version::new(2), prepare).sure();
    assert_eq!(beside(&state, "b"), [lock(7)], "what it writes");
    assert!(beside(&state, "a").is_empty(), "what it only read");
    let _told = state
        .apply(Version::new(3), decide(7, Decision::Committed(PAST)))
        .sure();
    assert!(beside(&state, "b").is_empty(), "applied");
}

#[test]
fn a_shard_names_the_keys_its_parts_are_to_change() {
    let mut state = state();
    let named = |on: &KvState, start: &str, end: &str| {
        let span = Span::new(start, End::Before(end.into())).unwrap();
        on.locked(&span).collect::<Vec<_>>()
    };
    assert_eq!(named(&state, "a", "z"), [], "nothing prepared");
    let prepare = Command::Prepare(part(&state, 7));
    let _prepared = state.apply(Version::new(2), prepare).sure();
    let written = [(b"b".to_vec(), lock(7))];
    assert_eq!(named(&state, "a", "z"), written, "not what it only read");
    assert_eq!(named(&state, "a", "b"), [], "in no other keys");
    let abort = decide(7, Decision::Abort);
    let _told = state.apply(Version::new(3), abort).sure();
    assert_eq!(named(&state, "a", "z"), [], "it is over");
}

#[test]
fn a_primary_tells_what_became_of_a_transaction() {
    let mut state = state();
    assert_eq!(state.fate(&lock(7)), Ok(Fate::Open), "never heard of");
    let (first, second) = (part(&state, 7), decide(8, Decision::Abort));
    let _prepared = state.apply(Version::new(2), Command::Prepare(first)).sure();
    assert_eq!(state.fate(&lock(7)), Ok(Fate::Open), "prepared");
    let _committed = state
        .apply(
            Version::new(3),
            decide(7, Decision::Commit(Moments::since(PAST))),
        )
        .sure();
    let at = Stamp::new(Version::new(3), PAST);
    let committed = Fate::Decided(Decided::Committed(at));
    assert_eq!(state.fate(&lock(7)), Ok(committed), "committed");
    let _aborted = state.apply(Version::new(4), second).sure();
    let aborted = Fate::Decided(Decided::Aborted);
    assert_eq!(state.fate(&lock(8)), Ok(aborted), "aborted");
    for (version, step) in [(5, fence(2_000)), (6, forget(2_000))] {
        let _collected = state.apply(Version::new(version), step).sure();
    }
    assert_eq!(state.fate(&lock(7)), Ok(Fate::Forgotten), "forgotten");
    let later = Lock::new(TxnId::new(9), primary("a"), Deadline::from_millis(2_000));
    assert_eq!(state.fate(&later), Ok(Fate::Open), "past what it forgot");
}

#[test]
fn a_shard_that_gives_the_primary_key_away_does_not_tell() {
    let mut state = state();
    let span = Span::new("a", End::Before(b"b".to_vec())).unwrap();
    let giving = Draft::new(state.version())
        .into_part(SpaceId::DEFAULT)
        .handing(Handing::new(Way::Give, span, Contents::new([7; 32])));
    let giving = Prepare::alone(TxnId::new(3), primary("z"), DEADLINE, giving).unwrap();
    let prepared = state
        .apply(Version::new(2), Command::Prepare(giving))
        .sure();
    assert!(matches!(prepared, Outcome::Prepared { .. }), "{prepared:?}");
    let held = Abort::Held {
        by: TxnId::new(3),
        primary: primary("z"),
        deadline: DEADLINE,
    };
    assert_eq!(state.fate(&lock(7)), Err(held), "it may be decided there");
    let elsewhere = Lock::new(TxnId::new(7), primary("b"), DEADLINE);
    assert_eq!(state.fate(&elsewhere), Ok(Fate::Open), "what it keeps");
}
