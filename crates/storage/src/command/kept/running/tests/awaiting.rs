//! Calls that stop for the answers to requests they send.

use proptest::prelude::*;

use super::interpreting;
use crate::across::Deadline;
use crate::command::Command;
use crate::command::call::Call;
use crate::command::install::Install;
use crate::command::kept::running::touches::Touches;
use crate::command::outcall::inline::{Answers, Want, Wanted};
use crate::command::outcall::{Method, Request, Response, Unanswered};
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
    let mut answers = answers.after(wanted);
    for (want, _, request) in wanted.requests() {
        let url = request.url().as_bytes().to_vec();
        answers.hear(want, LATER, Ok(Response::new(200, Vec::new(), url)));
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
    assert_eq!(wanted.at(), NOW);
    assert_eq!(touches, Touches::new([key("seat")], [key("seat")]));

    let second = answered(&call, Answers::default(), &wanted);
    let (more, all) = stopped(&state, &second, LATER);
    let urls = |wanted: &Wanted| -> Vec<String> {
        let requests = wanted.requests();
        requests.map(|(_, _, sent)| sent.url().to_owned()).collect()
    };
    assert_eq!(
        (urls(&wanted), urls(&more)),
        (vec!["a".into()], vec!["b".into()])
    );
    // A line that sets a key reads how long its value lives.
    let keys = || [key("seat"), key("paid")];
    assert_eq!(all, Touches::new(keys(), keys()));
    let draws = |call: &Call, now| call.draws(now).unwrap();
    assert_eq!(
        draws(&first, NOW),
        draws(&second, LATER),
        "it draws the same"
    );

    let heard = second.answers().unwrap().clone();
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

#[test]
fn a_call_whose_requests_nobody_sends_fails_at_them() {
    let mut state = having(BUYS);
    let Outcome::Called { reply, .. } = applied(&mut state, NOW, Command::Call(call())) else {
        panic!("it came to nothing");
    };
    assert_eq!(reply, Interpreted::Failed(super::UNSENT.to_vec()));
    assert_eq!(seat(&state), None);
}

//= docs/apps.md#await-the-answer
//# All runs of a call share the [fuel](#limits) of one.
#[test]
fn the_runs_of_a_call_share_its_fuel() {
    let mut state = having("given");
    let fuel = |state: &mut KvState, call| {
        let Outcome::Called { reply, .. } = applied(state, NOW, Command::Call(call)) else {
            panic!("it came to nothing");
        };
        let Interpreted::Replied(said) = reply else {
            panic!("{reply:?}");
        };
        let said = String::from_utf8(said).unwrap();
        said.split(' ').next().unwrap().parse::<u64>().unwrap()
    };
    let whole = fuel(&mut state, call());
    let wanted = |burned| Wanted::new(Vec::new()).of(([0; 32], NOW), burned);
    let after = |burned| call().hearing(Answers::default().after(&wanted(burned)));
    assert_eq!(fuel(&mut state, after(70)), whole.checked_sub(70).unwrap());
    assert_eq!(fuel(&mut state, after(u64::MAX)), 0, "it burned all");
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
        requests in requests(), draws: [u8; 32], at in deadlines(), burned: u64,
    ) {
        let places = "a.test b.test:81".parse().unwrap();
        let wanted = Wanted::new(requests).of((draws, at), burned).to(places);
        let mut bytes = Vec::new();
        wanted.encode(&mut bytes).unwrap();
        let mut reader = oleaph_codec::Reader::new(&bytes);
        prop_assert_eq!(Wanted::decode(&mut reader).unwrap(), wanted);
        prop_assert!(reader.finish().is_ok());
    }

    #[test]
    fn a_call_reads_back_with_its_answers(
        requests in requests(), at in deadlines(), burned: u64, came: bool,
    ) {
        let wanted = Wanted::new(requests).of(([0; 32], at), burned);
        let mut answers = if came { Answers::default().after(&wanted) } else { Answers::default() };
        for (nth, (want, _, _)) in wanted.requests().enumerate() {
            let response = Response::new(204, Vec::new(), b"x".to_vec());
            let fetched = if nth == 0 { Err(Unanswered::TimedOut) } else { Ok(response) };
            answers.hear(want, at, fetched);
        }
        let command = Command::Call(call().hearing(answers));
        let bytes = command.clone().encode().unwrap();
        prop_assert_eq!(Command::decode(bytes.payload()).unwrap(), command);
    }
}
