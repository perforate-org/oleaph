//! What transactions tell as they commit.

use crate::across::{Deadline, Moments, Primary, TxnId};
use crate::command::Command;
use crate::command::two_phase::{Decide, Decision, Part, Prepare, Whole};
use crate::command::txn::{Telling, WriteBatch};
use crate::draft::{Draft, Finished};
use crate::outcome::Outcome;
use crate::span::{End, Prefix, SpaceId, Span};
use crate::state::{KvState, Noted, Sure as _};
use crate::version::Version;

/// A transaction that read `k` at the first version, writes `writes` there
/// and tells `said`.
fn telling(writes: Option<&str>, said: &str) -> Draft {
    let mut draft = Draft::new(Version::new(1));
    draft.note_read(b"k");
    if let Some(value) = writes {
        draft.put("k", value);
    }
    draft.tell(Telling::new("home", said).unwrap());
    draft
}

fn logged(draft: Draft) -> Command {
    match draft.finish() {
        Finished::Writes(transaction) => Command::Txn(transaction),
        Finished::Reads(reads) => panic!("only read: {reads:?}"),
    }
}

/// A state that holds `k`.
fn state() -> KvState {
    let mut state = KvState::default();
    let (_, told) = apply(&mut state, Command::Kv(WriteBatch::new().put("k", "0")));
    assert!(told.is_empty());
    state
}

/// What came of `command`, at the next version, and what was told, each with
/// whether the write of `k` was told before.
fn apply(state: &mut KvState, command: Command) -> (Outcome, Vec<(String, bool)>) {
    let version = Version::new(state.version().get() + 1);
    let (mut told, mut wrote) = (Vec::new(), false);
    let outcome = state
        .apply_noting(
            version,
            Deadline::from_millis(1),
            command,
            |noted| match noted {
                Noted::Told(telling) => {
                    let said = [telling.home(), telling.message()].concat();
                    told.push((String::from_utf8(said).unwrap(), wrote));
                }
                Noted::Put(_, b"k", _) => wrote = true,
                _ => {}
            },
        )
        .sure();
    (outcome, told)
}

fn primary() -> Primary {
    Primary::new(SpaceId::DEFAULT, "home")
}

#[test]
fn a_transaction_tells_once_it_committed() {
    let mut state = state();
    let (outcome, told) = apply(&mut state, logged(telling(Some("1"), " hi")));
    assert!(matches!(outcome, Outcome::Committed(_)), "{outcome:?}");
    assert_eq!(told, [("home hi".to_owned(), true)]);
    // What it read changed since.
    let (outcome, told) = apply(&mut state, logged(telling(Some("2"), " again")));
    assert!(matches!(outcome, Outcome::Aborted(_)), "{outcome:?}");
    assert_eq!(told, []);
}

#[test]
fn one_that_only_tells_is_logged_and_writes_nothing() {
    let mut state = state();
    let mut alone = Draft::new(Version::new(1));
    alone.tell(Telling::new("home", "!").unwrap());
    for draft in [telling(None, "!"), alone] {
        let (outcome, told) = apply(&mut state, logged(draft));
        assert!(matches!(outcome, Outcome::Committed(_)), "{outcome:?}");
        assert_eq!(told, [("home!".to_owned(), false)]);
    }
    assert_eq!(state.get(b"home").sure(), None);
}

#[test]
fn one_that_forgets_what_it_writes_tells_nothing() {
    let mut draft = telling(Some("1"), "!");
    assert_eq!(draft.tells().map(Telling::message), Some(&b"!"[..]));
    draft.forget_writes();
    assert_eq!(draft.tells(), None);
    assert!(matches!(draft.finish(), Finished::Reads(_)));
}

#[test]
fn a_whole_transaction_tells_once_however_often_it_is_sent() {
    let mut state = state();
    let part = telling(Some("1"), "!").into_part(SpaceId::DEFAULT);
    let whole = Whole::new(TxnId::new(1), primary(), Deadline::from_millis(9), part);
    let whole = Command::Whole(whole.unwrap().unwrap());
    let (outcome, told) = apply(&mut state, whole.clone());
    assert!(matches!(outcome, Outcome::Decided(_)), "{outcome:?}");
    assert_eq!(told, [("home!".to_owned(), true)]);
    let (again, told) = apply(&mut state, whole);
    assert_eq!((again, told), (outcome, Vec::new()));
}

#[test]
fn a_prepared_part_tells_as_it_is_decided_to_commit() {
    for (decision, expected) in [
        (
            Decision::Commit(Moments::since(Deadline::ZERO)),
            vec![("home!".to_owned(), true)],
        ),
        (Decision::Abort, Vec::new()),
    ] {
        let mut state = state();
        let (id, deadline) = (TxnId::new(1), Deadline::from_millis(9));
        let part = telling(Some("1"), "!").into_part(SpaceId::DEFAULT);
        let prepare = Prepare::alone(id, primary(), deadline, part).unwrap();
        let (outcome, told) = apply(&mut state, Command::Prepare(prepare));
        assert!(matches!(outcome, Outcome::Prepared { .. }), "{outcome:?}");
        assert_eq!(told, []);
        let decide = Command::Decide(Decide::new(id, primary(), deadline, decision));
        let (_, told) = apply(&mut state, decide.clone());
        assert_eq!(told, expected);
        let (_, told) = apply(&mut state, decide);
        assert_eq!(told, [], "told already");
    }
}

/// So that what is told comes in the order of the log, and so that whoever
/// has commands of keys wait for each other need not think of it.
#[test]
fn one_that_tells_is_no_command_of_keys_alone() {
    let tells = logged(telling(Some("1"), "!"));
    assert!(!tells.is_of_keys());
    assert!(!tells.only_removes());
    let mut removes = Draft::new(Version::new(1));
    removes.delete("k");
    assert!(logged(removes.clone()).only_removes());
    removes.tell(Telling::new("home", "!").unwrap());
    assert!(!logged(removes).only_removes());
}

#[test]
fn in_an_area_it_tells_there() {
    let area = Prefix::new("m/");
    let Some(Command::Txn(under)) = logged(telling(None, "!")).under(&area) else {
        panic!("a transaction");
    };
    let told = under.tells().unwrap();
    assert_eq!((told.home(), told.message()), (&b"m/home"[..], &b"!"[..]));
    assert_eq!(under.first_key(), Some(&b"m/home"[..]));
    let touches = |from, to: &str| {
        let span = Span::new(from, End::Before(to.into())).unwrap();
        under.touches(&span)
    };
    assert!(touches("m/home", "m/i") && !touches("m/i", "m/j"));
}
