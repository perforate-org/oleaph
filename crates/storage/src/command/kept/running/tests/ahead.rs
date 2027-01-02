//! Calls across shards that trust no coordinator.

use std::collections::BTreeMap;
use std::sync::Arc;

use oleaph_levels::Level;

use super::apps::{command, install, prepare, shop, version};
use super::interpreting;
use crate::across::{Deadline, Moments, Primary, TxnId};
use crate::command::Command;
use crate::command::ahead::{Ahead, Claim};
use crate::command::body::Chance;
use crate::command::body::{Access, Digest};
use crate::command::call::Call;
use crate::command::install::{Allowance, DaemonName, Install};
use crate::command::kept::running::Kept;
use crate::command::kept::running::leaving::Leaving;
use crate::command::outcall::cause::Cause;
use crate::command::outcall::daemon::{DaemonCall, DaemonTurn};
use crate::command::outcall::message::{Delivery, MessageId};
use crate::command::outcall::{OutcallId, Outcalled};
use crate::command::script::asked::{Asked, Published, Said};
use crate::command::script::graphing::Graphless;
use crate::command::script::scout::{Missing, Scout};
use crate::command::script::worked::{Recalled, Recalling};
use crate::command::two_phase::{Decide, Decision, Part, Prepare, Whole};
use crate::command::txn::{ReadSet, Transaction, WriteBatch};
use crate::outcome::{Abort, Interpreted, Outcome};
use crate::span::{End, SpaceId, Span, Spans};
use crate::state::{KvState, Noted};
use crate::version::Version;

mod halting;

/// Reads a key of each shard and all of the area, and writes one of each.
const SUMS: &str =
    "read app/shop/a\nread app/shop/z\nall\nput app/shop/b 1\nput app/shop/y 1\nburn 7";

const ID: TxnId = TxnId::new(9);

fn txn() -> (TxnId, Primary, Deadline) {
    let primary = Primary::new(SpaceId::DEFAULT, "app/shop/b");
    (ID, primary, Deadline::from_millis(100))
}

/// The keys of the two shards.
fn spans() -> [Spans; 2] {
    let at = b"app/shop/m".to_vec();
    [
        Span::new("", End::Before(at.clone())).unwrap(),
        Span::new(at, End::Unbounded).unwrap(),
    ]
    .map(Spans::from)
}

/// The two shards at version 2, with an app of `body`: `app/shop/a` holds
/// `1` on the first, `app/shop/z` holds `2` on the second.
fn shards(body: &str) -> [KvState; 2] {
    interpreting();
    [("app/shop/a", "1"), ("app/shop/z", "2")].map(|(key, value)| {
        let mut state = KvState::default();
        let batch = WriteBatch::new().put(key, value);
        let _written = command(&mut state, 1, Command::Kv(batch));
        let _installed = install(&mut state, 2, version(body));
        state
    })
}

/// Has another transaction of the app, which ran [`SUMS`], write `value` to
/// `key`, at versions 3 and 4.
fn write(state: &mut KvState, key: &str, value: &str) {
    write_by(state, SUMS, (key, value));
}

/// [`write`], by a transaction that ran `body`.
fn write_by(state: &mut KvState, body: &str, (key, value): (&str, &str)) {
    let batch = WriteBatch::new().put(key, value);
    let ran = Digest::component(body.as_bytes());
    assert_eq!(prepare(state, 3, batch, Some(ran)), prepared());
    let primary = Primary::new(SpaceId::DEFAULT, key);
    let commit = Decision::Commit(Moments::since(Deadline::ZERO));
    let decide = Decide::new(TxnId::new(3), primary, Deadline::from_millis(100), commit);
    let decided = command(state, 4, Command::Decide(decide));
    assert!(matches!(decided, Outcome::Decided(_)), "{decided:?}");
}

fn call() -> Call {
    Call::app(shop(), b"p".to_vec(), Vec::new(), Vec::new())
}

/// The keys of `span` on `states`, with what they hold.
fn within(states: &[KvState; 2], span: &Span) -> Vec<(Vec<u8>, Vec<u8>)> {
    let (start, end) = (std::ops::Bound::Included(span.start()), span.end().bound());
    let states = states.iter();
    let held = states.flat_map(|state| state.range(start, end).map(Result::unwrap));
    held.map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect()
}

/// Everything the app of `body` reads on `states`, as a coordinator finds
/// it.
fn read(states: &[KvState; 2], body: &str) -> Scout {
    read_for(states, body, &call())
}

/// [`read`], of `call`.
fn read_for(states: &[KvState; 2], body: &str, call: &Call) -> Scout {
    let digest = Digest::component(body.as_bytes());
    let kept = Kept::installed(states[0].procedure(digest), states[0].allowance(), digest);
    let mut scout = Scout::default();
    // Each run reads one key or span more than the one before.
    for _ in 0..64 {
        match kept.run(call, Deadline::ZERO, &mut scout) {
            Ok(ran) => {
                assert!(ran.is_ok());
                return scout;
            }
            Err(Missing::Keys(keys)) => {
                for key in keys {
                    let holder = states.iter().zip(spans()).find(|(_, s)| s.contains(&key));
                    let value = holder.unwrap().0.get(&key).unwrap().map(Into::into);
                    scout.read(key, value);
                }
            }
            Err(Missing::Windows(windows)) => {
                for window in windows {
                    let span = window.span();
                    scout.scanned(span, within(states, span));
                }
            }
            Err(missing @ (Missing::Graph(_) | Missing::Listed(_) | Missing::Result(_))) => {
                panic!("{missing:?}: it reads no graph, and asks for no result")
            }
        }
    }
    panic!("a run reads what the one before read");
}

/// The claim that the app of `body` read `read` on the two shards.
fn claim(body: &str, read: Scout) -> Claim {
    claim_of(call(), body, read)
}

/// [`claim`], as `call` ran.
fn claim_of(call: Call, body: &str, read: Scout) -> Claim {
    let at = Version::new(2);
    let digest = Digest::component(body.as_bytes());
    let shards = spans().map(|span| (span, at)).to_vec();
    let space = SpaceId::DEFAULT;
    let ran = (digest.into(), Deadline::ZERO);
    Claim::new((space, call), ran, read, shards).unwrap()
}

/// How the shard at `place` takes `claim` at version 3.
fn send(state: &mut KvState, claim: &Claim, place: usize) -> Outcome {
    let ahead = Ahead::new(txn(), claim.clone(), place).unwrap();
    command(state, 3, Command::Ahead(Box::new(ahead)))
}

/// Checks that `call`, whose claim says that it drew of what its coordinator
/// chose, draws of `drawn` on each shard, whatever that has for its own calls.
fn draws(call: Call, drawn: &str) {
    let body = "chance app/shop/b\nchance app/shop/y";
    let mut states = shards(body);
    let claim = claim_of(call, body, read(&states, body));
    let claim = claim.drawing_from(Chance::Drawn([9; 32]));
    let chances = [Chance::Drawn([7; 32]), Chance::Missing];
    for (place, (state, chance)) in states.iter_mut().zip(chances).enumerate() {
        let ahead = Ahead::new(txn(), claim.clone(), place).unwrap();
        let encoded = Command::Ahead(Box::new(ahead)).encode().unwrap();
        let read = Command::decode(Level::FIRST, encoded.payload()).unwrap();
        let at = (Version::new(3), Deadline::ZERO);
        let sent = state.apply_tried(at, (read, None, chance), &mut Graphless, |_| {});
        assert_eq!(sent, Ok(prepared()), "shard {place}");
    }
    let of = |state, key| {
        let written = WriteBatch::new().put(key, drawn);
        assert_eq!(*part(state).transaction().writes(), written);
    };
    of(&states[0], "app/shop/b");
    of(&states[1], "app/shop/y");
}

#[test]
fn a_coordinator_chooses_what_only_a_call_that_reads_draws() {
    draws(call().with_access(Access::Read), "Drawn");
    draws(call(), "Missing");
    let given = call().drawing(Some(crate::Random::Given([5; 32])));
    draws(given, "Given");
}

/// What a part told that it prepared comes to: it makes no version.
fn prepared() -> Outcome {
    Outcome::Prepared {
        version: Version::new(2),
        moments: Moments::past(Deadline::ZERO),
    }
}

/// The part the shard holds prepared.
fn part(state: &KvState) -> &Prepare {
    state.prepared(ID).unwrap()
}

#[test]
fn each_shard_finds_its_own_part_of_what_the_call_wrote() {
    let mut states = shards(SUMS);
    let claim = claim(SUMS, read(&states, SUMS));
    for (place, state) in states.iter_mut().enumerate() {
        assert_eq!(send(state, &claim, place), prepared(), "shard {place}");
        assert_eq!(send(state, &claim, place), prepared(), "sent twice");
    }
    let [left, right] = &states;
    assert_eq!(part(left).outline(), part(right).outline());
    assert_eq!(part(left).outline().parts().len(), 2);
    let writes = |state| part(state).transaction().writes().clone();
    assert_eq!(writes(left), WriteBatch::new().put("app/shop/b", "1"));
    assert_eq!(writes(right), WriteBatch::new().put("app/shop/y", "1"));
    for (state, span) in states.iter().zip(spans()) {
        assert!(part(state).fits(SpaceId::DEFAULT, &span));
    }
    // What it read stays as it is until the call is decided: keys it read
    // by themselves, and keys that would come up among those it read all
    // of.
    let mut held = states[0].clone();
    for key in ["app/shop/a", "app/shop/c"] {
        let late = WriteBatch::new().put(key, "9");
        let sums = Digest::component(SUMS.as_bytes());
        assert!(matches!(
            prepare(&mut held, 4, late, Some(sums)),
            Outcome::Aborted(Abort::Locked { .. })
        ));
    }
    let (id, primary, deadline) = txn();
    let commit = Decide::new(
        id,
        primary,
        deadline,
        Decision::Commit(Moments::since(Deadline::from_millis(1))),
    );
    let _decided = command(&mut held, 5, Command::Decide(commit));
    let written = held.get(b"app/shop/b").unwrap();
    assert_eq!(written.as_deref(), Some(b"1".as_slice()));
}

#[test]
fn a_shard_counts_the_fuel_the_call_burned_on_it() {
    let mut states = shards(SUMS);
    let claim = claim(SUMS, read(&states, SUMS));
    let ahead = Box::new(Ahead::new(txn(), claim, 0).unwrap());
    let (mut burned, mut named) = (Vec::new(), Vec::new());
    let outcome = states[0].apply_noting(
        Version::new(3),
        Deadline::ZERO,
        Command::Ahead(ahead),
        |noted| match noted {
            Noted::Burned(fuel) => burned.push(fuel),
            Noted::Txn(id) => named.push(id),
            Noted::Published(..) | _ => {}
        },
    );
    assert_eq!(outcome, Ok(prepared()));
    // The 7 it says, and what it moved: two keys, and six bytes.
    assert_eq!((burned, named), (vec![213], vec![ID]));
    let spent: Vec<u64> = states[0].usage().map(|(_, spent)| spent.fuel()).collect();
    assert_eq!(spent, [213]);
}

//= docs/apps.md#byzantine-fault-tolerant-spaces
//# Each committee checks the values that are its own and runs the call again,
//# so no node in between is trusted.
/// A lie about a shard's own keys: it refuses it.
#[test]
fn a_shard_refuses_a_claim_its_keys_do_not_bear_out() {
    let states = shards(SUMS);
    let honest = read(&states, SUMS);
    let lies = |lie: &dyn Fn(&mut Scout)| {
        let mut read = honest.clone();
        lie(&mut read);
        send(&mut states[0].clone(), &claim(SUMS, read), 0)
    };
    let refused = Outcome::Aborted(Abort::Unfounded(ID));
    assert_eq!(lies(&|_| {}), prepared());
    let whole = |entries: &[(&str, &str)]| {
        let area = Span::new("app/shop/", End::past_prefix(b"app/shop/")).unwrap();
        let entries = entries.iter().map(|(k, v)| ((*k).into(), (*v).into()));
        let mut read = Scout::default();
        read.scanned(&area, entries.collect());
        read
    };
    let told = |entries: &[(&str, &str)]| lies(&|read| *read = whole(entries));
    let (a, z) = (("app/shop/a", "1"), ("app/shop/z", "2"));
    assert_eq!(told(&[a, z]), prepared(), "all of it");
    assert_eq!(told(&[("app/shop/a", "9"), z]), refused, "another value");
    assert_eq!(told(&[z]), refused, "a key left out");
    assert_eq!(told(&[a, ("app/shop/c", "1"), z]), refused, "one made up");
    assert_eq!(
        told(&[a, ("app/shop/z", "9")]),
        prepared(),
        "the other shard's to refuse"
    );
}

#[test]
fn a_shard_refuses_a_lie_about_a_key_read_by_itself() {
    let body = "read app/shop/a\nread app/shop/c\nput app/shop/b 1";
    let states = shards(body);
    let told = |a: Option<&str>, c: Option<&str>| {
        let mut read = read(&states, body);
        for (key, value) in [("app/shop/a", a), ("app/shop/c", c)] {
            read.read(key.into(), value.map(Into::into));
        }
        send(&mut states[0].clone(), &claim(body, read), 0)
    };
    let refused = Outcome::Aborted(Abort::Unfounded(ID));
    assert_eq!(told(Some("1"), None), prepared());
    assert_eq!(told(Some("2"), None), refused);
    assert_eq!(told(None, None), refused);
    assert_eq!(told(Some("1"), Some("1")), refused);
}

/// Told two claims, each true of its own keys, the shards prepare parts of
/// two transactions, though they write the same.
#[test]
fn parts_of_two_claims_are_of_two_transactions() {
    let mut states = shards(SUMS);
    let honest = read(&states, SUMS);
    let mut lying = [states[0].clone(), states[1].clone()];
    write(&mut lying[1], "app/shop/z", "9");
    let other = read(&lying, SUMS);
    let [left, right] = &mut states;
    assert_eq!(send(right, &claim(SUMS, honest), 1), prepared());
    assert_eq!(send(left, &claim(SUMS, other), 0), prepared());
    let digests = [&*left, &*right].map(|state| part(state).outline().digest());
    assert_ne!(digests[0], digests[1]);
    let writes = |state| part(state).transaction().writes().clone();
    assert_eq!(writes(left), WriteBatch::new().put("app/shop/b", "1"));
}

#[test]
fn a_write_since_the_call_read_is_told_as_a_conflict() {
    let mut states = shards(SUMS);
    let claim = claim(SUMS, read(&states, SUMS));
    write(&mut states[0], "app/shop/a", "3");
    let ahead = Ahead::new(txn(), claim, 0).unwrap();
    assert!(matches!(
        command(&mut states[0], 5, Command::Ahead(Box::new(ahead))),
        Outcome::Aborted(Abort::Conflict { .. })
    ));
}

#[test]
fn a_claim_that_leaves_out_what_the_call_read_is_refused() {
    let mut states = shards(SUMS);
    let mut read = Scout::default();
    read.read(b"app/shop/a".to_vec(), Some(b"1".to_vec()));
    assert_eq!(
        send(&mut states[0], &claim(SUMS, read), 0),
        Outcome::Aborted(Abort::Unfounded(ID))
    );
}

#[test]
fn a_claim_of_keys_on_no_shard_it_names_is_refused() {
    let digest = Digest::component(SUMS.as_bytes());
    let states = shards(SUMS);
    let read = read(&states, SUMS);
    let [left, right] = spans();
    let told = |spans: &[&Spans]| {
        let shards = spans.iter().map(|span| ((*span).clone(), Version::new(2)));
        let made = (SpaceId::DEFAULT, call());
        let ran = (digest.into(), Deadline::ZERO);
        let claim = Claim::new(made, ran, read.clone(), shards.collect()).unwrap();
        send(&mut states[0].clone(), &claim, 0)
    };
    assert_eq!(told(&[&right, &left]), prepared(), "in any order");
    assert_eq!(
        told(&[&left]),
        Outcome::Aborted(Abort::Unfounded(ID)),
        "nobody checks the rest"
    );
    let far = Spans::from(Span::new("app/shop/n", End::Unbounded).unwrap());
    assert_eq!(
        told(&[&left, &far]),
        Outcome::Aborted(Abort::Unfounded(ID)),
        "nor what lies between"
    );
}

#[test]
fn a_call_that_writes_on_no_shard_it_names_is_refused() {
    let body = "read app/shop/a\nput app/shop/y 1";
    let states = shards(body);
    let [left, _right] = spans();
    let made = (SpaceId::DEFAULT, call());
    let ran = (Digest::component(body.as_bytes()).into(), Deadline::ZERO);
    let shards = vec![(left, Version::new(2))];
    let claim = Claim::new(made, ran, read(&states, body), shards).unwrap();
    assert_eq!(
        send(&mut states[0].clone(), &claim, 0),
        Outcome::Aborted(Abort::Unfounded(ID))
    );
}

/// It knows its values and that it runs, so that it could else get out of it
/// by reaching for what it may not.
#[test]
fn a_call_that_was_given_its_values_and_strays_has_run_and_failed() {
    let strays = "put elsewhere 1";
    for body in [strays, "put app/shop/b 1\nput elsewhere 1"] {
        let given = call().drawing(Some(crate::Random::Given([5; 32])));
        let mut states = shards(body);
        let claim = claim_of(given, body, read(&states, body));
        for (place, state) in states.iter_mut().enumerate() {
            assert_eq!(send(state, &claim, place), prepared(), "shard {place}");
            let writes = part(state).transaction().writes();
            assert_eq!(*writes, WriteBatch::new(), "shard {place}");
        }
    }
}

#[test]
fn a_call_across_shards_strays_nowhere() {
    let strays = "put elsewhere 1";
    let mut others = shards(strays);
    let straying = claim(strays, read(&others, strays));
    assert_eq!(
        send(&mut others[0], &straying, 0),
        Outcome::Aborted(Abort::Undeclared(b"elsewhere".to_vec()))
    );
}

#[test]
fn a_shard_runs_the_version_it_installed_near_its_clock() {
    let mut states = shards(SUMS);
    let read = read(&states, SUMS);
    let claimed = claim(SUMS, read.clone());
    let made = (SpaceId::DEFAULT, call());
    let late = (
        Digest::component(SUMS.as_bytes()).into(),
        Deadline::from_millis(60_001),
    );
    let shards = spans().map(|span| (span, Version::new(2))).to_vec();
    let late = Claim::new(made, late, read, shards).unwrap();
    assert_eq!(
        send(&mut states[0].clone(), &late, 0),
        Outcome::Aborted(Abort::Unfounded(ID)),
        "a moment far from now"
    );
    let _newer = install(&mut states[0], 3, version("burn 5"));
    let ahead = || Command::Ahead(Box::new(Ahead::new(txn(), claimed.clone(), 0).unwrap()));
    assert_eq!(
        command(&mut states[0], 4, ahead()),
        Outcome::Aborted(Abort::Reinstalled)
    );
    let mut burned = Vec::new();
    let again = states[0].apply_noting(Version::new(5), Deadline::ZERO, ahead(), |noted| {
        if let Noted::Burned(fuel) = noted {
            burned.push(fuel);
        }
    });
    assert_eq!(again, Ok(Outcome::Aborted(Abort::Reinstalled)));
    assert_eq!(burned, [0], "the newer version does not run");
    let _removed = install(&mut states[0], 6, Install::Removal(shop()));
    assert_eq!(
        command(&mut states[0], 7, ahead()),
        Outcome::Aborted(Abort::Uninstalled)
    );
}

#[test]
fn a_claim_is_of_an_app_s_call_on_shards_apart() {
    let at = Version::new(2);
    let [left, right] = spans();
    let digest = Digest::component(SUMS.as_bytes());
    let made = |call: Call, shards: &[&Spans]| {
        let shards = shards.iter().map(|span| ((*span).clone(), at)).collect();
        let ran = (digest.into(), Deadline::ZERO);
        Claim::new((SpaceId::DEFAULT, call), ran, Scout::default(), shards)
    };
    assert!(made(call(), &[&left, &right]).is_some());
    assert!(made(call(), &[]).is_none());
    assert!(
        made(call(), &[&left, &Span::FULL.into()]).is_none(),
        "they overlap"
    );
    assert!(made(call(), &[&right, &right]).is_none(), "twice the same");
    assert!(
        made(call(), &[&left, &Spans::default()]).is_none(),
        "no keys"
    );
    let by_digest = Call::procedure(digest, b"p".to_vec(), Vec::new(), Vec::new());
    assert!(made(by_digest, &[&left]).is_none(), "no app's");
    assert!(made(call().with_body(b"x".to_vec()), &[&left]).is_none());
    assert!(made(call().delivering(delivery()), &[&left]).is_some());
    let whole = made(call(), &[&left, &right]).unwrap();
    assert!(Ahead::new(txn(), whole.clone(), 1).is_some());
    assert!(Ahead::new(txn(), whole, 2).is_none(), "no third shard");
}

#[test]
fn it_goes_to_the_shard_that_holds_its_place() {
    let states = shards(SUMS);
    let claim = claim(SUMS, read(&states, SUMS));
    let fits = |place, space, held: &Spans| {
        let ahead = Ahead::new(txn(), claim.clone(), place).unwrap();
        Command::Ahead(Box::new(ahead)).fits(space, held)
    };
    let [left, right] = spans();
    assert!(fits(0, SpaceId::DEFAULT, &left));
    assert!(fits(1, SpaceId::DEFAULT, &right));
    let whole = Spans::from(Span::FULL);
    assert!(fits(0, SpaceId::DEFAULT, &whole), "it grew since");
    assert!(!fits(1, SpaceId::DEFAULT, &left));
    assert!(!fits(0, SpaceId::new(5), &left));
    let half = Span::new("", End::Before(b"app/shop/c".to_vec())).unwrap();
    assert!(!fits(0, SpaceId::DEFAULT, &half.into()), "split since");
}

#[test]
fn it_round_trips_as_a_command_and_within_a_part() {
    let mut states = shards(SUMS);
    let claim = claim(SUMS, read(&states, SUMS));
    let ahead = Ahead::new(txn(), claim.clone(), 1).unwrap();
    assert_eq!(ahead.id(), ID);
    assert_eq!(ahead.deadline(), Deadline::from_millis(100));
    let asked = Command::Ahead(Box::new(ahead));
    assert!(asked.is_repeatable());
    assert_eq!(asked.reach(), None);
    let encoded = asked.clone().encode().unwrap();
    assert_eq!(Command::decode(Level::FIRST, encoded.payload()), Ok(asked));
    assert_eq!(send(&mut states[0], &claim, 0), prepared());
    let held = Command::Prepare(part(&states[0]).clone());
    let written = held.clone().encode().unwrap();
    assert_eq!(Command::decode(Level::FIRST, written.payload()), Ok(held));
}

/// Writes on each shard, and touches nothing else.
const PUTS: &str = "put app/shop/b 1\nput app/shop/y 1\necho";

/// How a message that may be delivered until 50 is.
const fn delivery() -> Delivery {
    Delivery::new(MessageId::new([1; 20]), Deadline::from_millis(50))
}

/// The call that delivers it, whose first key is on the first shard.
fn delivered() -> Call {
    call().delivering(delivery())
}

/// How the shard takes the command that decides the transaction as
/// `decision`, at `version`.
fn decide(state: &mut KvState, version: u64, decision: Decision) -> Outcome {
    let (id, primary, deadline) = txn();
    let decide = Decide::new(id, primary, deadline, decision);
    command(state, version, Command::Decide(decide))
}

/// A part of another transaction that notes that `call` ran, and touches no
/// key besides, on the first shard.
fn taking(call: &Call) -> Command {
    let transaction = Transaction::new(Version::new(2), ReadSet::default(), WriteBatch::new());
    let part = Part::new(SpaceId::DEFAULT, transaction)
        .by(shop(), Digest::component(PUTS.as_bytes()))
        .leaving(Leaving::of(
            call,
            &Interpreted::Replied(Vec::new()),
            Asked::default(),
        ));
    let (_, primary, deadline) = txn();
    Command::Prepare(Prepare::alone(TxnId::new(8), primary, deadline, part).unwrap())
}

#[test]
fn a_part_that_takes_a_message_follows_its_sender() {
    let sent = Some(delivery().sent());
    let taking = taking(&delivered());
    assert_eq!(taking.follows(), sent);
    let Command::Prepare(prepare) = &taking else {
        panic!("a part: {taking:?}");
    };
    let (_, primary, deadline) = txn();
    let whole = Whole::new(prepare.id(), primary, deadline, prepare.part().clone());
    let whole = Command::Whole(whole.unwrap().unwrap());
    assert_eq!(whole.follows(), sent, "and on one shard alone");
    assert_eq!(Command::Call(delivered()).follows(), sent, "as a call does");
    let [mut left, right] = shards(PUTS);
    let claim = claim_of(call(), PUTS, read(&[left.clone(), right], PUTS));
    assert_eq!(send(&mut left, &claim, 0), prepared());
    let other = Command::Prepare(part(&left).clone());
    assert_eq!(other.follows(), None, "it takes none");
}

/// The shards, sent the parts of the call that delivers the message.
fn delivering() -> [KvState; 2] {
    let mut states = shards(PUTS);
    let claim = claim_of(delivered(), PUTS, read(&states, PUTS));
    for (place, state) in states.iter_mut().enumerate() {
        assert_eq!(send(state, &claim, place), prepared(), "shard {place}");
    }
    states
}

#[test]
fn a_call_across_shards_takes_its_message_as_it_commits() {
    let [mut left, mut right] = delivering();
    let again = Command::Call(delivered());
    assert_eq!(left.recalled(&again), None, "not yet");
    for command_of in [again.clone(), taking(&delivered())] {
        assert!(
            matches!(
                command(&mut left, 4, command_of),
                Outcome::Aborted(Abort::Held { by: ID, .. })
            ),
            "whether it takes it is not decided"
        );
    }
    let commit = Decision::Commit(Moments::since(Deadline::from_millis(1)));
    for state in [&mut left, &mut right] {
        assert!(matches!(decide(state, 6, commit), Outcome::Decided(_)));
    }
    let Some(Outcome::Called {
        at,
        reply,
        burned: 0,
    }) = left.recalled(&again)
    else {
        panic!("it took it");
    };
    assert_eq!(at.version(), Version::new(6));
    assert!(matches!(reply, Interpreted::Replied(_)), "{reply:?}");
    let told = Outcome::Called {
        at,
        reply,
        burned: 0,
    };
    assert_eq!(command(&mut left, 7, again.clone()), told, "runs nothing");
    assert_eq!(left.recalled(&Command::Call(call())), None, "no message");
    assert_eq!(right.recalled(&again), None, "the first key's shard alone");
    let twice = Outcome::Aborted(Abort::Delivered);
    assert_eq!(command(&mut left, 8, taking(&delivered())), twice);
}

/// The call of the daemon `bot`, in its turn at `position`, whose first key is
/// on the first shard.
fn of_bot(position: u64) -> Call {
    let bot: DaemonName = "bot".parse().unwrap();
    let turn = DaemonTurn::new(1, position, 1);
    call().from_daemon(bot.clone(), Some(DaemonCall::new(bot, turn, [7; 32])))
}

#[test]
fn a_daemon_s_call_across_shards_runs_once() {
    let mut states = shards(PUTS);
    let claim = claim_of(of_bot(1), PUTS, read(&states, PUTS));
    for (place, state) in states.iter_mut().enumerate() {
        assert_eq!(send(state, &claim, place), prepared(), "shard {place}");
    }
    let [mut left, mut right] = states;
    let whole = Command::Prepare(part(&left).clone());
    let payload = whole.clone().encode().unwrap();
    assert_eq!(Command::decode(Level::FIRST, payload.payload()), Ok(whole));
    let again = Command::Call(of_bot(1));
    assert_eq!(left.recalled(&again), None, "not yet");
    let held = command(&mut left, 4, again.clone());
    assert!(
        matches!(held, Outcome::Aborted(Abort::Held { by: ID, .. })),
        "whether it ran is not decided: {held:?}"
    );
    let commit = Decision::Commit(Moments::since(Deadline::from_millis(1)));
    for state in [&mut left, &mut right] {
        assert!(matches!(decide(state, 6, commit), Outcome::Decided(_)));
    }
    let told = left.recalled(&again);
    assert!(matches!(told, Some(Outcome::Called { .. })), "{told:?}");
    assert_eq!(Some(command(&mut left, 7, again.clone())), told, "no run");
    assert_eq!(right.recalled(&again), None, "the first key's shard alone");
    let twice = command(&mut left, 8, taking(&of_bot(1)));
    assert!(matches!(twice, Outcome::Aborted(_)), "{twice:?}");
}

#[test]
fn a_call_across_shards_that_aborts_takes_no_message() {
    let [mut left, _] = delivering();
    let _aborted = decide(&mut left, 4, Decision::Abort);
    assert_eq!(left.recalled(&Command::Call(delivered())), None);
    let taken = command(&mut left, 5, taking(&delivered()));
    assert!(matches!(taken, Outcome::Prepared { .. }), "{taken:?}");
}

#[test]
fn a_call_across_shards_takes_no_message_past_its_moment() {
    let mut left = shards(PUTS)[0].clone();
    let late = left.apply_noting(
        Version::new(3),
        Deadline::from_millis(51),
        taking(&delivered()),
        |_| {},
    );
    assert_eq!(late, Ok(Outcome::Aborted(Abort::Expired)));
}

/// One prepared in time may commit after the message's moment: whoever
/// delivers it again then is not told that it came too late.
#[test]
fn a_message_a_part_takes_is_not_late_before_the_part_is_decided() {
    let late = Deadline::from_millis(51);
    for (decision, runs) in [
        (
            Decision::Commit(Moments::since(Deadline::from_millis(51))),
            true,
        ),
        (Decision::Abort, false),
    ] {
        let [mut left, _] = delivering();
        let mut at = |version, command| {
            let taken = left.apply_noting(Version::new(version), late, command, |_| {});
            (taken.unwrap(), left.became(delivery(), late))
        };
        let (again, became) = at(4, Command::Call(delivered()));
        assert!(
            matches!(again, Outcome::Aborted(Abort::Held { by: ID, .. })),
            "{again:?}"
        );
        assert_eq!(became, None, "not known yet");
        let (id, primary, deadline) = txn();
        let decide = Decide::new(id, primary, deadline, decision);
        let (_, settled) = at(5, Command::Decide(decide));
        let (told, _) = at(6, Command::Call(delivered()));
        assert_eq!(settled.as_ref(), Some(&told), "as it is told");
        let ran = matches!(told, Outcome::Called { .. });
        assert_eq!(ran, runs, "{told:?}");
        assert!(ran || told == Outcome::Aborted(Abort::Expired));
    }
}

#[test]
fn what_a_message_became_is_open_until_its_moment_and_forgotten_an_hour_after() {
    let left = shards(PUTS)[0].clone();
    assert_eq!(left.became(delivery(), Deadline::from_millis(50)), None);
    let hour = 3_600_000_u64;
    let forgotten = hour.checked_add(51).unwrap();
    for (now, why) in [(51, Abort::Expired), (forgotten, Abort::Unrecalled)] {
        let became = left.became(delivery(), Deadline::from_millis(now));
        assert_eq!(became, Some(Outcome::Aborted(why)), "at {now}");
    }
}

/// The part that takes a message is of its call's first key, whatever else
/// it touches.
#[test]
fn a_part_that_takes_a_message_lies_where_its_call_begins() {
    let states = delivering();
    let [left, right] = states.each_ref().map(part);
    assert!(left.part().cause().is_some());
    assert_eq!(right.part().cause(), None);
    let span = |start: &str, end: &str| Span::new(start, End::Before(end.into())).unwrap();
    let begins = span("app/shop/", "app/shop/a");
    assert!(left.touches(&begins), "though it writes nothing there");
    assert!(!right.touches(&begins));
    let fits = |held: Span| left.fits(SpaceId::DEFAULT, &held.into());
    assert!(fits(span("app/shop/", "app/shop/c")));
    assert!(!fits(span("app/shop/a", "app/shop/c")));
    for whole in [left, right] {
        let sent = Command::Prepare(whole.clone());
        let payload = sent.clone().encode().unwrap();
        assert_eq!(Command::decode(Level::FIRST, payload.payload()), Ok(sent));
    }
}

/// What the call leaves besides its writes: a message on the room, a timer
/// whose handler's keys are on the second shard, and a message whose reply
/// goes to a handler on each.
const ASKS: &str = "read app/shop/a\nsay hi\nafter y\ntell b\nsay bye\ntell z";

/// The shards, with their parts of [`ASKS`] prepared.
fn asking() -> [KvState; 2] {
    let mut states = shards(ASKS);
    let claim = claim(ASKS, read(&states, ASKS));
    for (place, state) in states.iter_mut().enumerate() {
        assert_eq!(send(state, &claim, place), prepared(), "shard {place}");
    }
    states
}

/// What `state` publishes as it decides its part at `version`, as
/// `decision` says.
fn told(state: &mut KvState, version: u64, decision: Decision) -> Vec<Published> {
    let (id, primary, deadline) = txn();
    let decide = Command::Decide(Decide::new(id, primary, deadline, decision));
    let mut published = Vec::new();
    let _decided = state.apply_noting(
        Version::new(version),
        Deadline::from_millis(20),
        decide,
        |noted| {
            if let Noted::Published(app, message) = noted {
                assert_eq!(app, &shop());
                published.push(message.clone());
            }
        },
    );
    published
}

/// The first key of the handler of each outcall `state` awaits, with its
/// place among them and the message it sends, if it does.
fn awaited(state: &KvState) -> Vec<(OutcallId, Vec<u8>, Option<Delivery>)> {
    let sent = state.outbox().map(|(id, sent)| {
        let delivery = Call::delivered(sent).and_then(|call| call.delivery());
        (id, Call::handling(sent).home(), delivery)
    });
    sent.collect()
}

#[test]
fn a_call_across_shards_asks_as_it_commits() {
    let [mut left, mut right] = asking();
    for state in [&left, &right] {
        assert_eq!(awaited(state), [], "not yet");
    }
    let commit = Decision::Commit(Moments::since(Deadline::from_millis(20)));
    let say = |text: &str| Published::new("room", Said::Text(text.into()));
    let told_left = told(&mut left, 6, commit);
    assert_eq!(told_left, [say("hi"), say("bye")], "in order");
    assert_eq!(
        told(&mut right, 6, commit),
        [],
        "the first key's shard alone"
    );
    assert_eq!(told(&mut left, 7, commit), [], "told once");
    let id = |index| OutcallId::new(Version::new(6), index);
    let [mine, theirs] = [&left, &right].map(awaited);
    let [(first, near, Some(one))] = mine.as_slice() else {
        panic!("{mine:?}");
    };
    assert_eq!((*first, near.as_slice()), (id(0), &b"app/shop/b"[..]));
    let [(timer, after, None), (second, far, Some(other))] = theirs.as_slice() else {
        panic!("{theirs:?}");
    };
    assert_eq!((*timer, after.as_slice()), (id(0), &b"app/shop/y"[..]));
    assert_eq!((*second, far.as_slice()), (id(1), &b"app/shop/z"[..]));
    assert_ne!(one.id(), other.id(), "two messages");
}

#[test]
fn a_call_across_shards_that_aborts_asks_for_nothing() {
    for mut state in asking() {
        assert_eq!(told(&mut state, 6, Decision::Abort), []);
        assert_eq!(awaited(&state), []);
    }
}

/// A part names what it leaves: two shards that would not leave the same
/// commit neither, and a part is written down whole.
#[test]
fn what_a_call_leaves_is_of_its_part() {
    let states = asking();
    let [left, right] = states.each_ref().map(part);
    let span = |start: &str, end: &str| Span::new(start, End::Before(end.into())).unwrap();
    for (part, at) in [
        (left, "app/shop/b"),
        (right, "app/shop/y"),
        (right, "app/shop/z"),
    ] {
        let here = span(at, &format!("{at}~"));
        assert!(part.touches(&here), "{at}, though it writes nothing there");
        let beside = Spans::from(span("app/shop/c", "app/shop/d"));
        assert!(!part.fits(SpaceId::DEFAULT, &beside));
    }
    assert!(!left.touches(&span("app/shop/y", "app/shop/zz")));
    for whole in [left, right] {
        let sent = Command::Prepare(whole.clone());
        let payload = sent.clone().encode().unwrap();
        assert_eq!(Command::decode(Level::FIRST, payload.payload()), Ok(sent));
    }
    let bare = left.part().clone().leaving(Leaving::default());
    assert_ne!(bare.digest().ok(), left.part().digest().ok());
}

#[test]
fn a_call_that_only_publishes_leaves_it_with_its_first_key() {
    let said = |text| Published::new("room", Said::Bytes([text].into()));
    let mut asked = Asked::default();
    asked.publish(said(1));
    let replied = Interpreted::Replied(Vec::new());
    let left = Leaving::of(&call(), &replied, asked);
    assert_ne!(left, Leaving::default());
    assert_eq!(left.homes().collect::<Vec<_>>(), [b"app/shop/"]);
    let [here, there] = spans().map(|held| left.within(&held));
    assert_eq!(here, left);
    assert_eq!(there, Leaving::default());
    assert_eq!(there, Leaving::default());
    let mut encoded = Vec::new();
    left.encode(&mut encoded).unwrap();
    let mut reader = oleaph_codec::Reader::new(&encoded);
    assert_eq!(Leaving::decode(&mut reader), Ok(left));
    let nothing = Leaving::of(&call(), &replied, Asked::default());
    assert_eq!(nothing, Leaving::default());
    assert_eq!(nothing.homes().count(), 0);
}

/// No shard would remember that it took the message.
#[test]
fn a_claim_without_the_shard_of_its_call_s_first_key_is_refused() {
    let body = "put app/shop/y 1";
    let states = shards(body);
    let found = read(&states, body);
    let [_, right] = states;
    let [_, held] = spans();
    let told = |call: Call| {
        let ran = (Digest::component(body.as_bytes()).into(), Deadline::ZERO);
        let shards = vec![(held.clone(), Version::new(2))];
        let made = (SpaceId::DEFAULT, call);
        let claim = Claim::new(made, ran, found.clone(), shards).unwrap();
        send(&mut right.clone(), &claim, 0)
    };
    assert_eq!(told(call()), prepared());
    let refused = Outcome::Aborted(Abort::Unfounded(ID));
    assert_eq!(told(delivered()), refused);
}

/// Sets a timer when it is given nothing; as its handler, writes on each
/// shard.
const RINGS: &str = "later\nput app/shop/b 1\nput app/shop/y 1";

/// The timer the first shard sets as [`RINGS`] runs there, at version 3.
const TIMER: OutcallId = OutcallId::new(Version::new(3), 0);

/// The shards, the first of which awaits [`TIMER`], and the call of its
/// handler once it fired.
fn ringing() -> ([KvState; 2], Call) {
    let mut states = shards(RINGS);
    let asked = command(&mut states[0], 3, Command::Call(call()));
    assert!(matches!(asked, Outcome::Called { .. }), "{asked:?}");
    let sent = states[0].outbox().map(|(_, sent)| sent.clone());
    let sent = sent.collect::<Vec<_>>().remove(0);
    (states, Call::answering(&Outcalled::fired(TIMER), &sent))
}

/// The claim that `handler` found neither key it writes.
fn handing(handler: &Call) -> Claim {
    let mut read = Scout::default();
    for key in ["app/shop/b", "app/shop/y"] {
        read.read(key.into(), None);
    }
    claim_of(handler.clone(), RINGS, read)
}

/// The part of `handler` on the shard at `place`, sent at version 4.
fn hand(state: &mut KvState, handler: &Call, place: usize) -> Outcome {
    let claim = handing(handler);
    let ahead = Ahead::new(txn(), claim, place).unwrap();
    command(state, 4, Command::Ahead(Box::new(ahead)))
}

#[test]
fn a_handler_across_shards_is_handed_its_answer_once() {
    let ([mut left, mut right], handler) = ringing();
    for (place, state) in [&mut left, &mut right].into_iter().enumerate() {
        let sent = hand(state, &handler, place);
        assert!(
            matches!(sent, Outcome::Prepared { .. }),
            "{place}: {sent:?}"
        );
    }
    assert_eq!(part(&right).part().cause(), None, "the first key's alone");
    let fired = Command::Outcalled(Outcalled::fired(TIMER));
    for (version, again) in [(5, Command::Call(handler.clone())), (6, fired.clone())] {
        let held = command(&mut left, version, again);
        assert!(
            matches!(held, Outcome::Aborted(Abort::Held { by: ID, .. })),
            "{held:?}"
        );
        assert_eq!(left.outbox().count(), 1, "awaited until it is decided");
    }
    let commit = Decision::Commit(Moments::since(Deadline::from_millis(1)));
    for (state, wrote) in [(&mut left, "app/shop/b"), (&mut right, "app/shop/y")] {
        assert!(matches!(decide(state, 7, commit), Outcome::Decided(_)));
        assert_eq!(
            state.get(wrote.as_bytes()).unwrap().as_deref(),
            Some(&b"1"[..])
        );
    }
    assert_eq!(left.outbox().count(), 0, "as the handler's writes apply");
    let unawaited = Outcome::Aborted(Abort::Unawaited);
    for (version, again) in [(8, Command::Call(handler.clone())), (9, fired)] {
        assert_eq!(command(&mut left, version, again), unawaited);
    }
    let again = command(&mut left, 10, taking(&handler));
    assert_eq!(again, unawaited);
}

#[test]
fn a_handler_across_shards_that_aborts_is_awaited_still() {
    let ([mut left, _], handler) = ringing();
    assert!(matches!(
        hand(&mut left, &handler, 0),
        Outcome::Prepared { .. }
    ));
    let _aborted = decide(&mut left, 5, Decision::Abort);
    assert_eq!(left.outbox().count(), 1);
    // Whose shard's keys hold both runs it alone, once.
    let ran = command(&mut left, 6, Command::Call(handler.clone()));
    assert!(matches!(ran, Outcome::Called { .. }), "{ran:?}");
    assert_eq!(left.outbox().count(), 0);
}

#[test]
fn a_call_that_hands_an_answer_on_round_trips() {
    let ([mut left, _], handler) = ringing();
    assert_eq!(handler.cause(), Some(&Cause::Answer(TIMER)));
    assert_eq!(handler.delivery(), None, "no message");
    let sent = hand(&mut left, &handler, 0);
    assert!(matches!(sent, Outcome::Prepared { .. }), "{sent:?}");
    let whole = Command::Prepare(part(&left).clone());
    assert_eq!(whole.follows(), None, "from no other shard's clock");
    for command in [Command::Call(handler), whole] {
        let payload = command.clone().encode().unwrap();
        assert_eq!(
            Command::decode(Level::FIRST, payload.payload()),
            Ok(command)
        );
    }
}

/// Of calls the same brought, one runs: a message by its id, whenever it
/// may be delivered until.
#[test]
fn causes_are_the_same_by_what_brought_them() {
    let message = |id, until| {
        let id = MessageId::new([id; 20]);
        Cause::Message(Delivery::new(id, Deadline::from_millis(until)))
    };
    let answer = |index| Cause::Answer(OutcallId::new(Version::new(3), index));
    assert!(message(1, 5).is_of(&message(1, 6)));
    assert!(!message(1, 5).is_of(&message(2, 5)));
    assert!(answer(0).is_of(&answer(0)));
    assert!(!answer(0).is_of(&answer(1)));
    assert!(!answer(0).is_of(&message(1, 5)) && !message(1, 5).is_of(&answer(0)));
    let called = |position| of_bot(position).cause().unwrap().clone();
    assert!(called(1).is_of(&called(1)));
    assert!(!called(1).is_of(&called(2)));
    assert!(!called(1).is_of(&answer(0)) && !answer(0).is_of(&called(1)));
    let taken = call().delivering(Delivery::new(MessageId::new([1; 20]), Deadline::MAX));
    assert!(taken.is_by_shard() && !call().is_by_shard());
    assert!(!of_bot(1).is_by_shard(), "a program makes it");
}

#[test]
fn a_call_draws_the_same_at_the_moment_it_runs_at() {
    let draws = |call: Call, now| call.draws(Deadline::from_millis(now)).unwrap();
    assert_eq!(draws(call(), 1), draws(call(), 1));
    assert_ne!(draws(call(), 1), draws(call(), 2), "another moment");
    let other = Call::app(shop(), b"q".to_vec(), Vec::new(), Vec::new());
    assert_ne!(draws(call(), 1), draws(other, 1), "another call");
}

/// What was looked for of each question.
#[derive(Debug, Default)]
struct Found(BTreeMap<&'static [u8], Recalled>);

impl Recalling for Found {
    fn recall(&self, question: &[u8]) -> Option<Recalled> {
        self.0.get(question).cloned()
    }
}

#[test]
fn a_call_away_from_its_shards_stops_at_a_result_until_it_is_looked_for() {
    interpreting();
    let digest = Digest::component(b"shop");
    let kept = Kept::installed(
        Some(b"recall sum".as_slice().into()),
        Allowance::DEFAULT,
        digest,
    );
    let run = |scout: &mut Scout| {
        let ran = kept.run(&call(), Deadline::ZERO, scout)?;
        Ok::<_, Missing>(ran.unwrap().into_parts().0)
    };
    let replied = |text: &str| Ok(Interpreted::Replied(text.into()));
    assert_eq!(
        run(&mut Scout::default()),
        replied("none"),
        "nothing finds any"
    );

    let finding = |found: &Arc<Found>| Scout::default().finding(Arc::<Found>::clone(found));
    let [none, without, with] = [
        BTreeMap::new(),
        BTreeMap::from([(b"sum".as_slice(), Recalled::Nowhere)]),
        BTreeMap::from([(b"sum".as_slice(), Recalled::Kept(b"5".as_slice().into()))]),
    ]
    .map(|found| Arc::new(Found(found)));
    let missing = Err(Missing::Result(b"sum".to_vec()));
    assert_eq!(run(&mut finding(&none)), missing);
    assert_eq!(run(&mut finding(&without)), replied("none"));
    assert_eq!(run(&mut finding(&with)), replied("5"));
    assert_eq!(finding(&with), finding(&with));
    assert_ne!(finding(&with), finding(&without));
    assert_ne!(finding(&with), Scout::default());
}

#[test]
fn an_app_that_works_out_no_results_says_so() {
    interpreting();
    let digest = Digest::component(b"shop");
    let kept = Kept::installed(Some(b"echo".as_slice().into()), Allowance::DEFAULT, digest);
    let call = call().working_out(b"sum".to_vec()).unwrap();
    let ran = kept.run(&call, Deadline::ZERO, &mut Scout::default());
    let failed = Interpreted::Failed(b"ERR the app works out no results".to_vec());
    assert_eq!(ran.unwrap().unwrap().into_parts().0, failed);
}
