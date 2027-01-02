//! Calls that stop for the answers to requests they send.

use oleaph_codec::Reader;
use oleaph_levels::Level;
use proptest::prelude::*;

use super::interpreting;
use crate::across::Deadline;
use crate::command::Command;
use crate::command::body::Chance;
use crate::command::call::Call;
use crate::command::install::Install;
use crate::command::kept::running::touches::Touches;
use crate::command::outcall::awaited::{Answers, Want, Wanted};
use crate::command::outcall::{Method, Request, Response, Unanswered};
use crate::command::script::graphing::Graphless;
use crate::outcome::{Abort, Interpreted, Outcome};
use crate::state::KvState;
use crate::version::Version;

const NOW: Deadline = Deadline::from_nanos(9);
const LATER: Deadline = Deadline::from_nanos(20);

/// A shard that has an app of the lines `body`.
fn having(body: &str) -> KvState {
    interpreting();
    let mut state = KvState::default();
    let install = Install::App {
        app: "shop".parse().unwrap(),
        body: body.as_bytes().to_vec(),
    };
    let installed = applied(&mut state, NOW, Command::Install(install));
    assert!(matches!(installed, Outcome::Committed(_)), "{installed:?}");
    state
}

fn applied(state: &mut KvState, now: Deadline, command: Command) -> Outcome {
    let next = Version::new(state.version().get().checked_add(1).unwrap());
    let outcome = state.apply_noting(next, now, command, |_| {});
    outcome.unwrap_or_else(|never| match never {})
}

fn call() -> Call {
    let app = "shop".parse().unwrap();
    Call::app(app, b"buy".to_vec(), Vec::new(), Vec::new()).told_apart([1; 16])
}

/// What `call` stops for, tried at `now`, and what it touched.
fn stopped(state: &KvState, call: &Call, now: Deadline) -> (Wanted, Touches) {
    let kept = state.resolve(call, now).unwrap().unwrap().tracing();
    let ran = kept.run(call, now, &mut &*state).unwrap().unwrap();
    (ran.wanted().unwrap().clone(), ran.touches().clone())
}

/// `call` with `answers`, and with what came back of `wanted`.
fn answered(call: &Call, answers: Answers, wanted: &Wanted) -> Call {
    let mut answers = answers.after(wanted).unwrap();
    for (want, _, request) in wanted.requests() {
        let url = request.url().as_bytes().to_vec();
        answers.extend([(want, LATER, Ok(Response::new(200, Vec::new(), url)))]);
    }
    call.clone().hearing(answers)
}

fn key(name: &str) -> Vec<u8> {
    [
        b"app/shop/".to_vec(),
        crate::group::key(name.as_bytes(), b""),
    ]
    .concat()
}

/// Who has the seat.
fn seat(state: &KvState) -> Option<Vec<u8>> {
    let held = state.latest().get(&key("seat")).unwrap();
    held.map(std::borrow::Cow::into_owned)
}

const BUYS: &str = "get seat\nset seat ann\nburn 5\npay a\nset paid yes\npay b";

//= docs/apps.md#await-the-answer
//# Nothing that it writes applies before it is done.
#[test]
fn a_call_that_awaits_an_answer_writes_nothing_and_runs_again_with_it() {
    let mut state = having(BUYS);
    let call = call();
    let first = call.clone().hearing(Answers::default());
    assert_eq!(
        applied(&mut state, NOW, Command::Call(first.clone())),
        Outcome::Aborted(Abort::Wanting)
    );
    assert_eq!(seat(&state), None, "nothing yet");
    let (wanted, touches) = stopped(&state, &first, NOW);
    assert!(wanted.burned() >= 5, "what it burned itself, and its reads");
    assert_eq!(touches, Touches::new([key("seat")], [key("seat")]));

    let second = answered(&call, Answers::default(), &wanted);
    let (more, all) = stopped(&state, &second, LATER);
    let urls = |of: &Wanted| -> Vec<String> {
        let requests = of.requests();
        requests.map(|(_, _, sent)| sent.url().to_owned()).collect()
    };
    assert_eq!(
        (urls(&wanted), urls(&more)),
        (vec!["a".into()], vec!["b".into()])
    );
    // A line that sets a key reads how long its value lives.
    let keys = || [key("seat"), key("paid")];
    assert_eq!(all, Touches::new(keys(), keys()));
    let draws = |of: &Call, now| of.draws(now).unwrap();
    assert_eq!(
        draws(&first, NOW),
        draws(&second, LATER),
        "it draws the same"
    );

    let heard = second.answers().unwrap().clone();
    assert_eq!(heard.began(), Some(NOW), "when it ran first");
    let third = answered(&call, heard, &more);
    let Outcome::Called { reply, .. } = applied(&mut state, LATER, Command::Call(third.clone()))
    else {
        panic!("it has all it awaits");
    };
    assert_eq!(reply, Interpreted::Replied(b"ab".to_vec()));
    assert_eq!(seat(&state), Some(b"ann".to_vec()));
    let both = wanted.burned() + more.burned();
    assert_eq!(
        third.answers().unwrap().burned(),
        both,
        "two runs before it"
    );
}

/// Its first run drew what whoever sends its requests chose, and sent some of
/// that: the last is to draw the same, whatever its shard has for others.
#[test]
fn all_runs_of_a_call_draw_of_what_was_chosen_for_it() {
    let shard = |state: &mut KvState, call| {
        let at = (Version::new(2), NOW);
        let asked = (Command::Call(call), None, Chance::Missing);
        let applied = state.apply_tried(at, asked, &mut Graphless, |_| {});
        applied.unwrap_or_else(|never| match never {})
    };
    let drawn = |answers: Answers| {
        let mut state = having("chance app/shop/a");
        let mut bytes = Vec::new();
        call().hearing(answers).encode(&mut bytes).unwrap();
        let read = Call::decode(&mut Reader::new(&bytes)).unwrap();
        let outcome = shard(&mut state, read);
        assert!(matches!(outcome, Outcome::Called { .. }), "{outcome:?}");
        let held = state.latest().get(b"app/shop/a").unwrap();
        held.map(std::borrow::Cow::into_owned)
    };
    let chosen = Answers::from(Chance::Drawn([3; 32]));
    assert_eq!(drawn(chosen), Some(b"Drawn".to_vec()));
    assert_eq!(drawn(Answers::default()), Some(b"Missing".to_vec()));
}

#[test]
fn a_call_whose_requests_nobody_sends_fails_at_them() {
    let mut state = having(BUYS);
    let Outcome::Called { reply, .. } = applied(&mut state, NOW, Command::Call(call())) else {
        panic!("it came to nothing");
    };
    assert_eq!(reply, Interpreted::Failed(crate::UNSENT.to_vec()));
    assert_eq!(seat(&state), None);
}

//= docs/apps.md#await-the-answer
//# All runs of a call share the fuel of one.
#[test]
fn the_runs_of_a_call_share_its_fuel() {
    let mut state = having("given");
    let mut fuel = |given| {
        let Outcome::Called { reply, .. } = applied(&mut state, NOW, Command::Call(given)) else {
            panic!("it came to nothing");
        };
        let Interpreted::Replied(said) = reply else {
            panic!("{reply:?}");
        };
        let said = String::from_utf8(said).unwrap();
        said.split(' ').next().unwrap().parse::<u64>().unwrap()
    };
    let whole = fuel(call());
    let wanted = |burned| Wanted::new(Vec::new()).of(([0; 32], Chance::Call, NOW), burned);
    let after = |burned| call().hearing(Answers::default().after(&wanted(burned)).unwrap());
    assert_eq!(fuel(after(70)), whole.checked_sub(70).unwrap());
    assert_eq!(fuel(after(u64::MAX)), 0, "it burned all");
}

#[test]
fn a_call_holds_back_those_that_would_change_what_it_saw() {
    let keys = |names: &[&str]| names.iter().map(|name| key(name)).collect::<Vec<_>>();
    let of = |reads: &[&str], writes: &[&str]| Touches::new(keys(reads), keys(writes));
    let held = of(&["price"], &["seat"]);
    for (other, waits) in [
        (of(&["price"], &[]), false),
        (of(&["price"], &["other"]), false),
        (of(&["seat"], &[]), true),
        (of(&[], &["seat"]), true),
        (of(&[], &["price"]), true),
        (of(&[], &[]), false),
    ] {
        assert_eq!(held.holds_back(&other), waits, "{other:?}");
    }
    let late = of(&["price", "seat"], &["seat", "price", "new"]);
    let unclaimed: Vec<_> = late.unclaimed(&held).collect();
    assert_eq!(unclaimed, [key("price")], "it read and had not written");
}

#[test]
fn a_call_that_lists_keys_holds_back_who_adds_one() {
    let state = having("all\npay a");
    let (_, touches) = stopped(&state, &call().hearing(Answers::default()), NOW);
    let adds = Touches::new(Vec::new(), [key("new")]);
    assert!(touches.holds_back(&adds), "{touches:?}");
}

#[test]
fn each_request_of_each_call_has_a_name_of_its_own() {
    let request = Request::new(Method::Put, "a", 3);
    let wants = [0, 1].map(|nth| (Want::of(&request, nth).unwrap(), request.clone()));
    let names = |draws| {
        let wanted = Wanted::new(wants.to_vec()).of(([draws; 32], Chance::Call, NOW), 0);
        let named = wanted.requests().map(|(_, name, _)| name);
        named.collect::<Vec<_>>()
    };
    assert_eq!(names(1), names(1), "the same each time it is sent");
    let all: std::collections::BTreeSet<_> = names(1).into_iter().chain(names(2)).collect();
    assert_eq!(all.len(), 4);
    assert!(all.iter().all(|name| name.len() == 32), "{all:?}");
}

fn deadlines() -> impl Strategy<Value = Deadline> {
    any::<u32>().prop_map(|nanos| Deadline::from_nanos(nanos.into()))
}

fn requests() -> impl Strategy<Value = Vec<(Want, Request)>> {
    let each = (any::<u32>(), "[a-z]{0,4}").prop_map(|(nth, url)| {
        let request = Request::new(Method::Put, &url, 3);
        (Want::of(&request, nth).unwrap(), request)
    });
    prop::collection::vec(each, 0..3)
}

proptest! {
    #[test]
    fn what_a_call_wants_reads_back(
        requests in requests(), draws: [u8; 32], drawn: [u8; 32], at in deadlines(), burned: u64,
    ) {
        let wanted = Wanted::new(requests).of((draws, Chance::Drawn(drawn), at), burned);
        let mut bytes = Vec::new();
        wanted.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        prop_assert_eq!(Wanted::decode(&mut reader).unwrap(), wanted);
        prop_assert!(reader.finish().is_ok());
    }

    #[test]
    fn a_call_reads_back_with_its_answers(
        requests in requests(), at in deadlines(), burned: u64, came: bool,
    ) {
        let wanted = Wanted::new(requests).of(([0; 32], Chance::Call, at), burned);
        let mut answers = if came { Answers::default().after(&wanted).unwrap() } else { Answers::default() };
        for (nth, (want, _, _)) in wanted.requests().enumerate() {
            let response = Response::new(204, Vec::new(), b"x".to_vec());
            let fetched = if nth == 0 { Err(Unanswered::TimedOut) } else { Ok(response) };
            answers.extend([(want, at, fetched)]);
        }
        let command = Command::Call(call().hearing(answers));
        let bytes = command.clone().encode().unwrap();
        prop_assert_eq!(Command::decode(Level::FIRST, bytes.payload()).unwrap(), command);
    }
}
