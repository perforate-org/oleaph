//! Calls across shards that stop for the answers to requests they send.

use super::{
    ID, call, claim_of, command, part, prepare, prepared, read_for, shards, spans, write_by,
};
use crate::across::{Deadline, Moments, Primary, TxnId};
use crate::command::Command;
use crate::command::ahead::{Ahead, Claim};
use crate::command::body::Digest;
use crate::command::call::Call;
use crate::command::kept::running::course::Halting;
use crate::command::outcall::Response;
use crate::command::outcall::awaited::Answers;
use crate::command::two_phase::{Decide, Decision, Prepare};
use crate::command::txn::WriteBatch;
use crate::outcome::{Abort, Outcome};
use crate::span::SpaceId;
use crate::state::KvState;
use oleaph_levels::Level;

/// Reads a key of each shard and writes one of the first, pays, and writes one of
/// the second.
const BUYS: &str = "read app/shop/a\nread app/shop/z\nput app/shop/b 1\npay a\nput app/shop/y 1";

const DEADLINE: Deadline = Deadline::from_millis(100);

fn buying() -> Call {
    call().told_apart([1; 16]).awaiting()
}

/// `turn` of the transaction decided at `primary`, in which `call` runs on what
/// `states` hold, as sent to the shard at `place`.
fn turn(
    states: &[KvState; 2],
    (call, turn): (&Call, u32),
    (primary, place): (&str, usize),
) -> Command {
    let read = read_for(states, BUYS, call);
    let claim = claim_of(call.clone(), BUYS, read).at_turn(turn);
    let primary = Primary::new(SpaceId::DEFAULT, primary);
    let ahead = Ahead::new((ID, primary, DEADLINE), claim, place).unwrap();
    Command::Ahead(Box::new(ahead))
}

/// Both shards, with the first turn prepared on each.
fn halted() -> [KvState; 2] {
    let before = shards(BUYS);
    let mut states = before.clone();
    for (place, state) in states.iter_mut().enumerate() {
        let sent = turn(&before, (&buying(), 0), ("app/shop/", place));
        assert_eq!(command(state, 3, sent), prepared(), "shard {place}");
    }
    states
}

/// The call that stopped on `state`, with what came back.
fn heard(state: &KvState) -> Call {
    let halting = part(state).halting().unwrap();
    let wanted = halting.wanted();
    let before = halting.call().answers().unwrap().clone();
    let mut answers: Answers = before.after(wanted).unwrap();
    for (want, _, request) in wanted.requests() {
        let url = request.url().as_bytes().to_vec();
        let came = Ok(Response::new(200, Vec::new(), url));
        answers.extend([(want, Deadline::from_millis(2), came)]);
    }
    halting.call().clone().hearing(answers)
}

fn decide(state: &mut KvState, decision: Decision) -> Outcome {
    let primary = Primary::new(SpaceId::DEFAULT, "app/shop/");
    let decide = Decide::new(ID, primary, DEADLINE, decision);
    command(state, 9, Command::Decide(decide))
}

const COMMIT: Decision = Decision::Commit(Moments::since(Deadline::ZERO));

#[test]
fn a_call_that_stops_is_held_on_each_shard_as_far_as_it_came() {
    let states = halted();
    let [left, right] = states.each_ref().map(part);
    assert_eq!(left.outline(), right.outline());
    assert!(left.halts() && right.halts());
    assert!(right.halting().is_none(), "one shard has it sent");
    let sent = left.halting().map(Halting::wanted).unwrap();
    let urls = sent.requests().map(|(_, _, sent)| sent.url().to_owned());
    assert_eq!(urls.collect::<Vec<_>>(), ["a"]);
    let writes = |part: &Prepare| part.transaction().writes().clone();
    assert_eq!(writes(left), WriteBatch::new().put("app/shop/b", "1"));
    assert_eq!(writes(right), WriteBatch::new(), "it has not come to that");

    let mut held = states[1].clone();
    let late = WriteBatch::new().put("app/shop/z", "9");
    let buys = Digest::component(BUYS.as_bytes());
    assert!(
        matches!(
            prepare(&mut held, 4, late, Some(buys)),
            Outcome::Aborted(Abort::Locked { by: ID, .. })
        ),
        "what it read stays"
    );
    for state in states.iter().map(part) {
        let whole = Command::Prepare(state.clone());
        let payload = whole.clone().encode().unwrap();
        assert_eq!(Command::decode(Level::FIRST, payload.payload()), Ok(whole));
    }
}

#[test]
fn a_call_that_stopped_never_commits() {
    for mut state in halted() {
        let committed = Decision::Committed(Deadline::from_millis(1));
        for told in [COMMIT, committed] {
            let refused = decide(&mut state, told);
            assert_eq!(refused, Outcome::Aborted(Abort::Wanting));
            assert!(state.prepared(ID).is_some(), "it is held on");
        }
        let _aborted = decide(&mut state, Decision::Abort);
        assert!(state.prepared(ID).is_none());
        assert_eq!(state.get(b"app/shop/b").unwrap(), None);
    }
}

/// Only the shard that decides is shown that all others hold their part.
#[test]
fn a_call_that_stops_is_decided_where_it_begins() {
    let mut states = shards(BUYS);
    let elsewhere = turn(&states, (&buying(), 0), ("app/shop/b", 0));
    let refused = Outcome::Aborted(Abort::Unfounded(ID));
    assert_eq!(command(&mut states[0], 3, elsewhere), refused);
    let answered = heard(&halted()[0]);
    let last = turn(&states, (&answered, 1), ("app/shop/b", 0));
    assert_eq!(
        command(&mut states[0], 3, last),
        refused,
        "nor a later turn"
    );

    let call = buying();
    let read = read_for(&states, BUYS, &call);
    let [_, right] = spans();
    let ran = (Digest::component(BUYS.as_bytes()).into(), Deadline::ZERO);
    let only = vec![(right, crate::version::Version::new(2))];
    let claim = Claim::new((SpaceId::DEFAULT, call), ran, read, only);
    // It read a key of the first too, so that is not the only reason.
    let txn = (ID, Primary::new(SpaceId::DEFAULT, "app/shop/"), DEADLINE);
    let ahead = Ahead::new(txn, claim.unwrap(), 0).unwrap();
    let sent = Command::Ahead(Box::new(ahead));
    assert_eq!(command(&mut states[1], 3, sent), refused);
}

#[test]
fn a_later_turn_takes_the_place_of_the_one_before() {
    let before = shards(BUYS);
    let mut states = halted();
    let call = heard(&states[0]);
    for (place, state) in states.iter_mut().enumerate() {
        let sent = turn(&before, (&call, 1), ("app/shop/", place));
        assert_eq!(command(state, 4, sent), prepared());
        assert_eq!((part(state).turn(), part(state).halts()), (1, false));
        let again = turn(&before, (&buying(), 0), ("app/shop/", place));
        assert_eq!(command(state, 4, again), prepared(), "as it is already");
        assert_eq!(part(state).turn(), 1, "an earlier one takes no place");
        let decided = decide(state, COMMIT);
        assert!(matches!(decided, Outcome::Decided(_)), "{decided:?}");
    }
    let holds = |state: &KvState, key: &[u8]| state.get(key).unwrap().is_some();
    assert!(holds(&states[0], b"app/shop/b") && holds(&states[1], b"app/shop/y"));
}

/// What it held until then is not let go of: a call that another holds back
/// tries again.
#[test]
fn a_part_is_held_on_when_none_takes_its_place() {
    let before = shards(BUYS);
    let [first, mut state] = halted();
    let call = heard(&first);
    let buys = Digest::component(BUYS.as_bytes());
    let late = WriteBatch::new().put("app/shop/y", "9");
    assert_eq!(prepare(&mut state, 4, late, Some(buys)), prepared());
    let held = part(&state).clone();
    let sent = turn(&before, (&call, 1), ("app/shop/", 1));
    let refused = command(&mut state, 5, sent);
    assert!(
        matches!(&refused, Outcome::Aborted(Abort::Locked { by, .. }) if *by == TxnId::new(4)),
        "{refused:?}"
    );
    assert_eq!(part(&state), &held);

    // Nor does a part that is to be decided elsewhere, or by then, take it.
    let mut alone = halted()[1].clone();
    let other = turn(&before, (&call, 1), ("app/shop/b", 1));
    assert_eq!(command(&mut alone, 4, other), prepared(), "as it is");
    assert_eq!(part(&alone), &held);
}

/// A key that it read was written before any shard held it.
#[test]
fn a_call_that_stops_is_held_only_for_what_the_keys_hold() {
    let before = shards(BUYS);
    let [_, mut right] = before.clone();
    write_by(&mut right, BUYS, ("app/shop/z", "3"));
    let sent = turn(&before, (&buying(), 0), ("app/shop/", 1));
    let refused = command(&mut right, 5, sent);
    assert!(
        matches!(refused, Outcome::Aborted(Abort::Conflict { .. })),
        "{refused:?}"
    );
}
