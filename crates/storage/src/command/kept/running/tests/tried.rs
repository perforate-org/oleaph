//! Calls that ran before their turn.

use proptest::prelude::*;

use super::interpreting;
use crate::across::Deadline;
use crate::command::Command;
use crate::command::app::AppName;
use crate::command::body::Digest;
use crate::command::call::Call;
use crate::command::install::{Fuel, Install};
use crate::command::kept::running::chance::Chance;
use crate::command::script::graphing::Graphless;
use crate::command::txn::WriteBatch;
use crate::outcome::{Abort, Interpreted, Outcome};
use crate::span::{End, Span, Spans};
use crate::state::{KvState, Left, Tried};
use crate::version::Version;

const NOW: Deadline = Deadline::from_nanos(9);

/// A call of the lines `body`, which may touch every key, with a number.
fn lines(body: &str) -> Call {
    let digest = Digest::component(body.as_bytes());
    Call::procedure(digest, b"p".to_vec(), vec![Vec::new()], Vec::new()).told_apart([1; 16])
}

/// A shard that keeps `bodies`, where `a` holds `1`.
fn keeping(bodies: &[&str]) -> KvState {
    interpreting();
    let mut state = KvState::default();
    for body in bodies {
        let call = lines(body).with_body(body.as_bytes().to_vec());
        let _ran = turn(&mut state, Command::Call(call), None);
    }
    for key in ["a", "b", "c"] {
        let _gone = turn(&mut state, Command::Kv(WriteBatch::new().delete(key)), None);
    }
    let _put = put(&mut state, "a");
    state
}

/// Applies `command` in its turn.
fn turn(state: &mut KvState, command: Command, tried: Option<Tried>) -> Outcome {
    let next = Version::new(state.version().get().checked_add(1).unwrap());
    let command = (command, tried, Chance::Call);
    let outcome = state.apply_tried((next, NOW), command, &mut Graphless, |_| {});
    outcome.unwrap_or_else(|never| match never {})
}

fn put(state: &mut KvState, key: &str) -> Outcome {
    turn(state, Command::Kv(WriteBatch::new().put(key, "1")), None)
}

/// What each of `calls` came to, run before their turn one after another.
fn trying(state: &KvState, calls: &[Call]) -> Vec<Option<Tried>> {
    let trials = state.trials((NOW, Chance::Call));
    let held = Spans::from(Span::FULL);
    let each = calls.iter().map(|call| trials.try_call(call, &held));
    each.collect()
}

fn tried(state: &KvState, call: &Call) -> Tried {
    trying(state, std::slice::from_ref(call)).remove(0).unwrap()
}

/// Whether what `tried` came to is what `call` comes to at `now`.
fn stands(state: &KvState, tried: &Tried, (call, now): (&Call, Deadline)) -> bool {
    let kept = state.resolve(call, state.now()).unwrap().unwrap();
    let whole = Spans::from(Span::FULL);
    let on = (&mut { state }, Some(&whole));
    let ran = tried.clone().come_to((call, now), &kept, on);
    ran.unwrap_or_else(|never| match never {}).is_some()
}

#[test]
fn a_call_need_not_run_again_while_it_finds_the_same() {
    let bodies = ["read a\nread b\nput c 1", "all"];
    let mut state = keeping(&bodies);
    let [some, all] = bodies.map(lines);
    let [of_some, of_all] = [&some, &all].map(|call| tried(&state, call));
    assert!(stands(&state, &of_some, (&some, NOW)));
    assert!(stands(&state, &of_all, (&all, NOW)));
    let later = Deadline::from_nanos(10);
    assert!(!stands(&state, &of_some, (&some, later)), "another moment");
    assert!(!stands(&state, &of_some, (&all, NOW)), "another call");

    let _put = put(&mut state, "d");
    assert!(stands(&state, &of_some, (&some, NOW)), "it read no d");
    assert!(!stands(&state, &of_all, (&all, NOW)), "it read every key");
    let _also = put(&mut state, "b");
    assert!(!stands(&state, &of_some, (&some, NOW)), "it found no b");
}

#[test]
fn a_call_runs_again_with_another_allowance() {
    let mut state = keeping(&["read a"]);
    let call = lines("read a");
    let before = tried(&state, &call);
    let fuel = Command::Install(Install::Fuel(Fuel::new(5)));
    let _less = turn(&mut state, fuel, None);
    assert!(!stands(&state, &before, (&call, NOW)));
}

#[test]
fn a_call_that_was_tried_comes_to_what_it_came_to() {
    let body = "read a\nput b 2\nburn 7";
    let mut state = keeping(&[body]);
    let call = lines(body);
    let before = tried(&state, &call);
    assert_eq!(before.burned(), 9, "7, and the byte it read and wrote");
    let outcome = turn(&mut state, Command::Call(call), Some(before));
    let Outcome::Called { reply, at, .. } = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(reply, Interpreted::Replied(b"1".to_vec()));
    assert_eq!(at.version(), state.version());
    assert_eq!(state.get(b"b").unwrap().as_deref(), Some(b"2".as_slice()));
}

#[test]
fn a_call_finds_what_those_tried_before_it_wrote() {
    let bodies = ["put b 2", "read b", "put a 3\nnonsense", "read a", "all"];
    let state = keeping(&bodies);
    let version = state.version();
    let tries = trying(&state, &bodies.map(lines));
    assert_eq!(state.version(), version, "nothing changed");
    let [Some(_), Some(reads), Some(_), Some(as_before), None] = tries.as_slice() else {
        panic!("only the range over what one wrote is not told: {tries:?}");
    };
    assert!(!stands(&state, reads, (&lines("read b"), NOW)));
    let mut state = state;
    let _put = turn(
        &mut state,
        Command::Kv(WriteBatch::new().put("b", "2")),
        None,
    );
    assert!(stands(&state, reads, (&lines("read b"), NOW)));
    assert!(
        stands(&state, as_before, (&lines("read a"), NOW)),
        "one that failed wrote nothing"
    );
}

#[test]
fn a_call_finds_what_those_of_the_block_before_left() {
    let bodies = ["put b 2", "read b", "put b 3\nput c 1", "all"];
    let state = keeping(&bodies);
    let [puts, reads, again, all] = bodies.map(lines);
    let held = Spans::from(Span::FULL);
    // What is left once `calls` ran after `before`.
    let left = |before: Left, calls: &[&Call]| {
        let trials = state.trials_after((NOW, Chance::Call), before.clone());
        for call in calls {
            assert!(trials.try_call(call, &held).is_some());
        }
        before.then(trials.into_left())
    };
    // Whether `b` is found to hold `value` after `before`.
    let finds = |before: &Left, value: &str| {
        let trials = state.trials_after((NOW, Chance::Call), before.clone());
        let tried = trials.try_call(&reads, &held).unwrap();
        let mut state = state.clone();
        let put = Command::Kv(WriteBatch::new().put("b", value));
        let _put = turn(&mut state, put, None);
        assert_eq!(trials.try_call(&all, &held), None, "a range over it");
        stands(&state, &tried, (&reads, NOW))
    };
    let once = left(Left::default(), &[&puts]);
    assert!(finds(&once, "2"));
    assert!(!finds(&once, "3"));
    let twice = left(once.clone(), &[&again]);
    assert!(finds(&twice, "3"), "the last of them");
    assert_eq!(left(twice.clone(), &[]), twice, "none wrote more");
    assert_eq!(left(twice.clone(), &[&again]), twice, "the same again");
    assert!(finds(&once, "2"), "others go on from it as it was");
}

#[test]
fn a_call_that_is_to_be_told_in_its_turn_alone_is_not_tried() {
    let state = keeping(&["node", "read a"]);
    assert_eq!(trying(&state, &[lines("node")]), [None], "of the graph");
    let brings = lines("read a").with_body(b"read a".to_vec());
    assert_eq!(trying(&state, &[brings]), [None], "it brings its body");
    let script = Call::new(Digest::component(b"read a"), Vec::new(), Vec::new());
    let script = script.told_apart([1; 16]);
    assert_eq!(trying(&state, &[script]), [None], "its body is a key");
    let unknown = lines("read b");
    assert_eq!(trying(&state, &[unknown]), [None], "no one has its body");
}

/// One that may reach for the graph reads beside it what its shard holds, and
/// stops at what it does not: it is told which that is, so it stands there
/// alone.
#[test]
fn a_call_that_may_reach_for_the_graph_stands_where_its_shard_holds_the_same() {
    interpreting();
    let shop: AppName = "shop".parse().unwrap();
    let call = Call::app(shop.clone(), Vec::new(), Vec::new(), Vec::new()).told_apart([1; 16]);
    let before_m = Spans::from(Span::new("", End::Before(b"m".to_vec())).unwrap());
    let whole = Spans::from(Span::FULL);
    let mut state = KvState::default();
    let install = Install::App {
        app: shop.clone(),
        body: b"beside n".to_vec(),
    };
    let _app = turn(&mut state, Command::Install(install), None);
    let come_to = |shard: &KvState, tried: &Tried, held: &Spans| {
        let kept = shard.resolve(&call, shard.now()).unwrap().unwrap();
        let on = (&mut { shard }, Some(held));
        let ran = tried.clone().come_to((&call, NOW), &kept, on);
        ran.unwrap_or_else(|never| match never {})
            .map(|ran| ran.into_parts().3)
    };
    let on = |shard: &KvState, held: &Spans| {
        shard
            .trials((NOW, Chance::Call))
            .try_call(&call, held)
            .unwrap()
    };

    let ungranted = on(&state, &before_m);
    let refused = Some(Some(Abort::Ungranted));
    assert_eq!(come_to(&state, &ungranted, &before_m), refused);
    assert_eq!(come_to(&state, &ungranted, &whole), refused, "all the same");

    let granting = Install::Grants {
        app: shop,
        grants: "read-graph".parse().unwrap(),
    };
    let _granted = turn(&mut state, Command::Install(granting), None);
    let short = on(&state, &before_m);
    let stopped = Some(Some(Abort::Ungraphed));
    assert_eq!(come_to(&state, &short, &before_m), stopped);
    assert_eq!(come_to(&state, &short, &whole), None);
    let all = on(&state, &whole);
    assert_eq!(come_to(&state, &all, &whole), Some(None));
    assert_eq!(come_to(&state, &all, &before_m), None);
}

proptest! {
    #[test]
    fn a_shard_comes_to_the_same_whether_calls_were_tried(
        turns in prop::collection::vec((0..8_usize, any::<bool>()), 0..10),
    ) {
        let bodies = [
            "read a\nput a 2",
            "read b\nput a 1",
            "all\nput b 2",
            "read a\nput b 1\nput a 3",
            "all",
            "put c 1\nnonsense",
            "put c 4",
        ];
        let mut state = keeping(&bodies);
        let mut plain = state.clone();
        // The last stands for a write that is no call.
        let calls: Vec<Option<Call>> = turns
            .iter()
            .map(|(body, _)| bodies.get(*body).map(|body| lines(body)))
            .collect();
        let known: Vec<Call> = calls.iter().flatten().cloned().collect();
        let mut tries = trying(&state, &known).into_iter();
        for (call, (_, uses)) in calls.into_iter().zip(&turns) {
            let before = call.as_ref().and_then(|_| tries.next().flatten());
            let other = || Command::Kv(WriteBatch::new().put("b", "5"));
            let command = call.map_or_else(other, Command::Call);
            let own = turn(&mut state, command.clone(), before.filter(|_| *uses));
            prop_assert_eq!(own, turn(&mut plain, command, None));
            prop_assert_eq!(state.version(), plain.version());
            for key in ["a", "b", "c"] {
                let key = key.as_bytes();
                prop_assert_eq!(state.get(key).unwrap(), plain.get(key).unwrap());
            }
        }
    }
}

#[test]
fn a_call_that_nothing_tells_apart_waits_for_its_turn_to_do_so() {
    interpreting();
    let shop: AppName = "shop".parse().unwrap();
    let mut state = KvState::default();
    let install = Install::App {
        app: shop.clone(),
        body: b"beside".to_vec(),
    };
    let _app = turn(&mut state, Command::Install(install), None);
    let alike = Call::app(shop, Vec::new(), Vec::new(), Vec::new());
    let told = alike.clone().told_apart([1; 16]);
    let digest = Digest::component(b"read a");
    let by_digest = Call::procedure(digest, b"p".to_vec(), Vec::new(), Vec::new());
    assert!(by_digest.is_like_another());
    assert!(alike.is_like_another() && !told.is_like_another());
    assert_eq!(told.clone().told_apart([2; 16]), told, "told apart once");
    let tried = trying(&state, &[alike.clone(), told.clone()]);
    assert_eq!(
        tried.iter().map(Option::is_some).collect::<Vec<_>>(),
        [false, true]
    );

    let placed = |call: &Call, version| call.clone().placed(Version::new(version), NOW);
    assert_eq!(placed(&alike, 2), placed(&alike, 2), "on every replica");
    assert_eq!(placed(&by_digest, 2), placed(&by_digest, 2));
    assert_ne!(placed(&alike, 2), placed(&alike, 3));
    assert_ne!(placed(&by_digest, 2), placed(&by_digest, 3));
    assert_eq!(placed(&told, 2), told);
}
