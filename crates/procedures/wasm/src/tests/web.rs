//! An app's HTTP handler, `tests/web-guest/src/main.rs`, written with
//! axum.

use std::sync::{Arc, Mutex};

use oleaph_shard::{Applied, Shard, ShardState};
use oleaph_storage::{
    Abort, Allowance, Answers, AppName, Bodies, Body, Call, Caller, Chance, Command, Deadline,
    Digest, Face, Fetched, Hit, Incoming, Install, Interpreted, Kept, KvState, Language, Method,
    Outcome, Request, Response, Searched, Seek, Seeking, UNSENT, Unanswered, Version,
};

use super::interpreting;
use crate::host::dice::Seeds;

#[path = "../../tests/rounds/served.rs"]
mod rounds;

/// The handler of `tests/web-guest/src/main.rs`, built by its `build.sh`.
pub(super) const WEB_GUEST: &[u8] = include_bytes!("../../tests/web-guest.wasm");

fn web() -> AppName {
    "web".parse().unwrap()
}

/// A shard that installed the handler as the app `web`.
fn installed() -> KvState {
    interpreting();
    let mut state = KvState::default();
    let install = Install::App {
        app: web(),
        body: WEB_GUEST.to_vec(),
    };
    let outcome = state
        .apply(Version::new(1), Command::Install(install))
        .unwrap_or_else(|never| match never {});
    assert_eq!(outcome, Outcome::Committed(Version::new(1)));
    state
}

/// What `method` on `target` with `body` came to at `version`, applied at
/// the moment `moment`.
fn visit(
    state: &mut KvState,
    (version, moment): (u64, u64),
    (method, target, body): (Method, &str, &str),
) -> Interpreted {
    let incoming = Incoming::new(method, target, Vec::new(), body.as_bytes().to_vec());
    let call = Call::web(web(), &incoming).unwrap();
    let outcome = state
        .apply_noting(
            Version::new(version),
            Deadline::from_millis(moment),
            Command::Call(call),
            |_| {},
        )
        .unwrap_or_else(|never| match never {});
    let Outcome::Called { reply, .. } = outcome else {
        panic!("not called: {outcome:?}");
    };
    reply
}

/// The status and body of the response `reply` holds.
pub(super) fn answered(reply: &Interpreted) -> (u16, String) {
    let Interpreted::Replied(bytes) = reply else {
        panic!("no response: {reply:?}");
    };
    let (status, _, body) = Response::try_from(bytes.as_slice()).unwrap().into_parts();
    (status, String::from_utf8_lossy(&body).into_owned())
}

fn get(state: &mut KvState, version: u64, target: &str) -> (u16, String) {
    answered(&visit(state, (version, 1_000), (Method::Get, target, "")))
}

#[test]
fn a_handler_answers_its_routes() {
    let mut state = installed();
    assert_eq!(get(&mut state, 2, "/"), (200, "hello".to_owned()));
    assert_eq!(get(&mut state, 3, "/nowhere").0, 404);
    let echoed = visit(&mut state, (4, 1_000), (Method::Post, "/echo", "posted"));
    assert_eq!(answered(&echoed), (200, "posted".to_owned()));
}

/// Tokio makes a task that received much rest: its channels say that they
/// have nothing yet. A shard that plays its log again applies calls without
/// end in one task, where each comes to what it came to on its own.
#[test]
fn a_call_comes_to_the_same_however_many_ran_before_it_in_the_task() {
    let mut state = installed();
    let posted = (Method::Post, "/echo", "posted");
    let alone = visit(&mut state, (2, 1_000), posted);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    runtime.block_on(async {
        for version in 3..=200 {
            let reply = visit(&mut state, (version, 1_000), posted);
            assert_eq!(reply, alone, "the call at {version}");
        }
    });
}

#[test]
fn a_handler_reads_who_called() {
    let mut state = installed();
    assert_eq!(get(&mut state, 2, "/caller"), (200, "Anonymous".to_owned()));
    let incoming = Incoming::new(Method::Get, "/caller", Vec::new(), Vec::new());
    let call = Call::web(web(), &incoming).unwrap().by(Caller::Shard);
    let outcome = state
        .apply_noting(
            Version::new(3),
            Deadline::from_millis(1_000),
            Command::Call(call),
            |_| {},
        )
        .unwrap_or_else(|never| match never {});
    let Outcome::Called { reply, .. } = outcome else {
        panic!("not called: {outcome:?}");
    };
    assert_eq!(answered(&reply), (200, "Shard".to_owned()));
}

#[test]
fn a_post_writes_the_apps_area_and_a_get_only_reads_it() {
    let mut state = installed();
    let post = |shard: &mut KvState, version| {
        answered(&visit(
            shard,
            (version, 1_000),
            (Method::Post, "/count", ""),
        ))
    };
    assert_eq!(post(&mut state, 2), (200, "1".to_owned()));
    assert_eq!(post(&mut state, 3), (200, "2".to_owned()));
    assert_eq!(get(&mut state, 4, "/count"), (200, "2".to_owned()));
    assert_eq!(
        state.get(b"app/web/count").unwrap().as_deref(),
        Some(b"2".as_slice()),
        "in the app's area"
    );
    assert_eq!(get(&mut state, 5, "/add").0, 403, "a GET may not write");
    assert_eq!(get(&mut state, 6, "/count"), (200, "2".to_owned()));
}

#[test]
fn a_handlers_clock_reads_the_calls_moment() {
    let mut state = installed();
    let now = visit(&mut state, (2, 1_234_567), (Method::Get, "/now", ""));
    assert_eq!(
        answered(&now),
        (200, "1234567 0".to_owned()),
        "the wall clock reads the moment, and the monotonic one counts from it"
    );
}

//= docs/apps.md#oleaph-apps
//# A call that writes runs on every replica alike, as part of applying the
//# write.
#[test]
fn a_handlers_randomness_is_the_same_on_every_replica_and_new_for_each_moment() {
    let random = |moment| {
        let mut state = installed();
        answered(&visit(
            &mut state,
            (2, moment),
            (Method::Get, "/random", ""),
        ))
    };
    assert_eq!(random(1_000), random(1_000), "alike on every replica");
    assert_ne!(random(1_000), random(1_001), "another moment");
}

#[test]
fn calls_that_ask_the_same_at_one_moment_draw_apart() {
    let mut state = installed();
    let first = get(&mut state, 2, "/random");
    assert_eq!(first.0, 200);
    assert_ne!(first, get(&mut state, 3, "/random"));

    let incoming = Incoming::new(Method::Get, "/random", Vec::new(), Vec::new());
    let call = Call::web(web(), &incoming).unwrap();
    let now = Deadline::from_millis(1_000);
    let seeds = |one: &Call| Seeds::of(one, now, Chance::Call);
    let seeded = seeds(&call);
    assert_eq!(seeded, seeds(&call));
    let numbered = call.clone().told_apart([1; 16]);
    assert_ne!(seeded, seeds(&numbered), "another number");
    let called = call.by(Caller::Shard);
    assert_ne!(seeded, seeds(&called), "another caller");
}

/// What the handler comes to for a `GET` of `target`, which draws of `chance`.
fn drawing(chance: Chance, target: &str) -> Outcome {
    let mut state = ShardState::new(Shard::first(), installed());
    let incoming = Incoming::new(Method::Get, target, Vec::new(), Vec::new());
    let call = Command::Call(Call::web(web(), &incoming).unwrap());
    let at = (Version::new(2), Deadline::from_millis(1_000));
    let Ok(Applied::Data(outcome)) = state.apply_drawing(at, (call, chance), |_| {}) else {
        panic!("the shard holds the app");
    };
    outcome
}

#[test]
fn what_a_handler_draws_is_made_of_what_its_shard_says() {
    let drawn = |chance| {
        let Outcome::Called { reply, .. } = drawing(chance, "/random") else {
            panic!("it ran");
        };
        answered(&reply)
    };
    let one = drawn(Chance::Drawn([1; 32]));
    assert_eq!(one.0, 200);
    assert_eq!(one, drawn(Chance::Drawn([1; 32])), "alike on every replica");
    assert_ne!(one, drawn(Chance::Drawn([2; 32])));
    assert_ne!(one, drawn(Chance::Call));
}

#[test]
fn a_handler_that_draws_where_there_is_nothing_yet_comes_to_nothing() {
    let came = drawing(Chance::Missing, "/random");
    assert_eq!(came, Outcome::Aborted(Abort::Undrawn));
    let other = drawing(Chance::Missing, "/count");
    assert!(matches!(other, Outcome::Called { .. }), "it drew nothing");
}

#[test]
fn a_handler_that_waits_on_the_clock_finds_it_moved_on() {
    let mut state = installed();
    assert_eq!(get(&mut state, 2, "/sleep"), (200, "1s".to_owned()));
    assert_eq!(
        get(&mut state, 3, "/wait-now"),
        (200, "waited".to_owned()),
        "a wait for the moment that stands, or for no time, is over at once"
    );
    assert_eq!(
        visit(&mut state, (4, 1_000), (Method::Get, "/for-good", "")),
        Interpreted::Failed(b"ERR the procedure waited on nothing".to_vec()),
        "a moment past the last one never comes"
    );
}

#[test]
fn a_handler_that_traps_fails_and_says_it_trapped() {
    let mut state = installed();
    let Interpreted::Failed(said) = visit(&mut state, (2, 1_000), (Method::Get, "/panic", ""))
    else {
        panic!("the handler trapped");
    };
    let said = String::from_utf8_lossy(&said);
    assert!(said.starts_with("ERR "), "{said}");
    assert!(!said.contains("clock"), "not a wait: {said}");
}

#[test]
fn a_handler_reads_the_resolution_of_its_clocks() {
    let mut state = installed();
    assert_eq!(
        get(&mut state, 2, "/resolution"),
        (200, "0.001000000 1000000".to_owned()),
        "a millisecond, as the shard's clock reads"
    );
}

#[test]
fn a_handler_writes_a_long_response_in_many_parts() {
    let mut state = installed();
    let (status, body) = get(&mut state, 2, "/long");
    assert_eq!(
        (status, body.len()),
        (200, 9 * (100 << 10)),
        "the body, read whole"
    );
}

#[test]
fn a_response_at_the_limit_is_answered() {
    let mut state = installed();
    let (status, body) = get(&mut state, 2, "/full");
    assert_eq!((status, body.len()), (200, 1 << 20), "a mebibyte, the most");
}

#[test]
fn a_response_larger_than_its_space_lets_it_be_fails() {
    let mut state = installed();
    let mut letting = |version, mebibytes| {
        let bodies = Install::Bodies(Bodies::new(1, mebibytes).unwrap());
        let _installed = state
            .apply(Version::new(version), Command::Install(bodies))
            .unwrap_or_else(|never| match never {});
        visit(&mut state, (version + 1, 1_000), (Method::Get, "/big", ""))
    };
    let (code, body) = answered(&letting(2, 2));
    assert_eq!((code, body.len()), (200, 2 << 20), "as large as it may be");
    assert!(
        letting(4, 1) == Interpreted::Failed(b"ERR the handler's response is too large".to_vec()),
        "larger"
    );
}

#[test]
fn a_handler_meets_the_web_as_one_and_procedures_by_name() {
    interpreting();
    let face = |bytes: &[u8]| {
        oleaph_storage::face(
            Language::Wasm,
            Body::new(Digest::component(bytes), bytes, Allowance::DEFAULT),
        )
    };
    assert_eq!(face(WEB_GUEST), Face::Handler);
    assert_eq!(face(super::GUEST), Face::Procedures);
    assert_eq!(face(b"not a component"), Face::Procedures);
}

#[test]
fn a_handler_sets_a_timer_whose_firing_its_procedure_takes() {
    use oleaph_storage::{OutcallId, Outcalled};
    let mut state = installed();
    let set = visit(&mut state, (2, 1_000), (Method::Post, "/later", "5000"));
    assert_eq!(answered(&set), (200, "set".to_owned()));
    let id = OutcallId::new(Version::new(2), 0);
    let outcome = state
        .apply_at(
            Version::new(3),
            Deadline::from_millis(5_000),
            Command::Outcalled(Outcalled::fired(id)),
        )
        .unwrap_or_else(|never| match never {});
    let Outcome::Called { reply, .. } = outcome else {
        panic!("not called: {outcome:?}");
    };
    assert_eq!(
        reply,
        Interpreted::Replied(b"later 10".to_vec()),
        "the procedure it names takes the firing, with the handler's WASI"
    );
    assert_eq!(get(&mut state, 4, "/count"), (200, "10".to_owned()));
}

#[test]
fn a_handlers_job_runs_every_period_until_it_stops() {
    use oleaph_storage::{OutcallId, Outcalled};
    let mut state = installed();
    let fire = |shard: &mut KvState, version: u64, (set, index): (u64, u32), at: u64| {
        let outcome = shard
            .apply_at(
                Version::new(version),
                Deadline::from_millis(at),
                Command::Outcalled(Outcalled::fired(OutcallId::new(Version::new(set), index))),
            )
            .unwrap_or_else(|never| match never {});
        let Outcome::Called { reply, .. } = outcome else {
            panic!("not called: {outcome:?}");
        };
        reply
    };
    let started = visit(&mut state, (2, 1_000), (Method::Post, "/every", ""));
    assert_eq!(answered(&started), (200, "done".to_owned()));
    let again = visit(&mut state, (3, 1_500), (Method::Post, "/every", ""));
    assert_eq!(
        answered(&again),
        (200, "done".to_owned()),
        "started already: no second timer"
    );
    // The tick sets the run, due when the tick was, and the next tick.
    assert_eq!(
        fire(&mut state, 4, (2, 0), 2_000),
        Interpreted::Replied(b"set".to_vec())
    );
    assert_eq!(
        fire(&mut state, 5, (4, 0), 2_000),
        Interpreted::Replied(b"ran".to_vec())
    );
    assert_eq!(get(&mut state, 6, "/count"), (200, "100".to_owned()));
    // A late tick sets the next one on the period's grid, still to come.
    assert_eq!(
        fire(&mut state, 7, (4, 1), 4_500),
        Interpreted::Replied(b"set".to_vec())
    );
    let stopped = visit(&mut state, (8, 4_600), (Method::Delete, "/every", ""));
    assert_eq!(answered(&stopped), (200, "done".to_owned()));
    assert_eq!(
        fire(&mut state, 9, (7, 0), 4_700),
        Interpreted::Replied(b"stopped".to_vec())
    );
    assert_eq!(
        fire(&mut state, 10, (7, 1), 5_000),
        Interpreted::Replied(b"stopped".to_vec())
    );
    assert_eq!(
        get(&mut state, 11, "/count"),
        (200, "100".to_owned()),
        "a stopped job runs nothing"
    );
}

#[test]
fn a_handler_says_the_cards_of_its_procedures() {
    interpreting();
    let body = Body::new(Digest::component(WEB_GUEST), WEB_GUEST, Allowance::DEFAULT);
    let cards = oleaph_storage::catalog(Language::Wasm, body).unwrap();
    let names: Vec<_> = cards
        .iter()
        .map(|card| (card.name(), card.access()))
        .collect();
    assert_eq!(names, [("rang", oleaph_storage::Access::Write)]);
}

#[test]
fn a_handlers_procedure_that_waits_on_the_clock_finds_it_moved_on() {
    let mut state = installed();
    let wait = Call::app(web(), b"wait".to_vec(), Vec::new(), Vec::new());
    let outcome = state
        .apply_at(
            Version::new(2),
            Deadline::from_millis(1_000),
            Command::Call(wait),
        )
        .unwrap_or_else(|never| match never {});
    let Outcome::Called { reply, .. } = outcome else {
        panic!("not called: {outcome:?}");
    };
    assert_eq!(reply, Interpreted::Replied(b"waited".to_vec()));
}

fn posts(target: &str, body: &str) -> Call {
    let incoming = Incoming::new(Method::Post, target, Vec::new(), body.as_bytes().to_vec());
    Call::web(web(), &incoming).unwrap().told_apart([1; 16])
}

#[expect(clippy::unnecessary_wraps, reason = "what a server answers")]
fn echoed(request: &Request) -> Fetched {
    let said = [b"got ", request.body()].concat();
    Ok(Response::new(200, Vec::new(), said))
}

#[test]
fn a_handler_runs_again_with_the_answer_to_what_it_sent() {
    let call = posts("/buy/7", "http://till/pay");
    let came = rounds::served((&mut installed(), 2), &call, echoed);
    let [round] = came.rounds() else {
        panic!("it asks once: {:?}", came.rounds());
    };
    let [order] = &round[..] else {
        panic!("for one thing: {round:?}");
    };
    assert_eq!(
        (order.method(), order.url()),
        (Method::Post, "http://till/pay")
    );
    let drawn = String::from_utf8(order.body().to_vec()).unwrap();
    assert!(drawn.starts_with("7 ["), "{drawn}");
    assert_eq!(
        came.said(),
        (200, format!("got {drawn}")),
        "it drew the same"
    );

    for (fetched, status) in [
        (Err(Unanswered::TimedOut), 502),
        (Err(Unanswered::Forbidden), 502),
        (Ok(Response::new(402, Vec::new(), Vec::new())), 402),
    ] {
        let other = rounds::served((&mut installed(), 2), &call, |_| fetched.clone());
        assert_eq!(other.said().0, status, "{fetched:?}");
    }
}

#[test]
fn what_a_handler_sends_at_once_is_asked_for_at_once() {
    let urls = |url: &str| posts("/both", &format!("http://till/{url}\nhttp://till/b"));
    for (first, count) in [("a", 2), ("b", 2)] {
        let came = rounds::served((&mut installed(), 2), &urls(first), echoed);
        assert_eq!(came.said(), (200, "got both got both".to_owned()));
        assert_eq!(came.counts(), [count], "the same one twice is two");
    }
}

#[test]
fn a_moment_that_a_handler_waits_for_comes_in_its_turn_among_the_answers() {
    // Each answer comes a quarter of a second after the one before.
    for (most, said, counts) in [
        (100, "0 at 100ms", vec![1]),
        (400, "1 at 400ms", vec![1, 1]),
        (700, "2 at 700ms", vec![1, 1, 1]),
        (751, "3 at 750ms", vec![1, 1, 1]),
    ] {
        let call = posts(&format!("/within/{most}"), "http://till/pay");
        let came = rounds::served((&mut installed(), 2), &call, echoed);
        assert_eq!(came.said(), (200, said.to_owned()));
        assert_eq!(came.counts(), counts, "{most}");
    }
}

#[test]
fn a_handler_sends_as_much_as_a_request_may_hold() {
    const MOST: usize = 2 << 20;
    let sends = |len: usize| {
        let call = posts(&format!("/bulk/{len}"), "http://till/pay");
        rounds::served((&mut installed(), 2), &call, |request| {
            let came = request.body().len().to_string().into_bytes();
            Ok(Response::new(200, Vec::new(), came))
        })
    };
    for len in [MOST, 1] {
        // The answer comes a quarter of a second after the call ran.
        let said = (200, format!("{len} at 250000000"));
        assert_eq!(sends(len).said(), said);
    }
    let over = sends(MOST.checked_add(1).unwrap());
    assert_eq!((over.said().0, over.counts()), (502, Vec::new()));
}

#[test]
fn a_handlers_procedure_runs_again_with_the_answer_to_what_it_sent() {
    let mut state = installed();
    let url = b"http://till/pay".to_vec();
    let call = Call::app(web(), b"pays".to_vec(), Vec::new(), vec![url]).told_apart([1; 16]);
    let now = Deadline::from_millis(1_000);
    let asks = call.clone().hearing(Answers::default());
    let kept = state.resolve(&asks, now).unwrap().unwrap();
    let ran = kept.run(&asks, now, &mut &state).unwrap().unwrap();
    let wanted = ran.wanted().unwrap();
    let mut answers = Answers::default().after(wanted).unwrap();
    answers.extend(
        wanted
            .requests()
            .map(|(want, _, request)| (want, now, echoed(request))),
    );
    let command = Command::Call(call.hearing(answers));
    let outcome = state.apply_noting(Version::new(2), now, command, |_| {});
    let Outcome::Called { reply, .. } = outcome.unwrap_or_else(|never| match never {}) else {
        panic!("not called");
    };
    assert_eq!(reply, Interpreted::Replied(b"got order".to_vec()));
}

#[test]
fn a_handler_whose_requests_nobody_sends_is_told_what_to_do() {
    let mut state = installed();
    let reply = visit(&mut state, (2, 1_000), (Method::Get, "/fetch", ""));
    assert_eq!(reply, Interpreted::Failed(UNSENT.to_vec()));
}

#[test]
fn a_handler_that_fails_leaves_why_with_the_shard() {
    let mut state = installed();
    assert_eq!(get(&mut state, 2, "/").0, 200);
    let _failed = visit(&mut state, (3, 1_000), (Method::Get, "/panic?of=it", ""));
    let told = state.told((None, &web()));
    let [fault] = told.faults() else {
        panic!("one: {told:?}");
    };
    assert_eq!((fault.count(), fault.path()), (1, "/panic?of=it"));
    assert!(
        fault.why().contains("the handler gave up"),
        "{}",
        fault.why()
    );
    let [page] = told.pages() else {
        panic!("one kind: {told:?}");
    };
    assert_eq!((page.route(), page.times().count()), ("other", 2));
}

/// An index that finds the first note of the keys it is asked for, and says
/// what it was asked.
#[derive(Debug, Default)]
struct Index(Mutex<Vec<Seek>>);

impl Seeking for Index {
    fn seek(&self, seek: &Seek) -> Option<Vec<Hit>> {
        self.0.lock().unwrap().push(seek.clone());
        let mut key = seek.span().start().to_vec();
        *key.last_mut()? = 4;
        Some(vec![Hit::new(key, 2, "green tea".to_owned(), 9)])
    }
}

/// What `method` on `/find/7/tea` answers where the node keeps `index` of
/// the shard.
fn sought(method: Method, index: Searched) -> (u16, String) {
    let state = installed();
    let incoming = Incoming::new(method, "/find/7/tea", Vec::new(), Vec::new());
    let call = Call::web(web(), &incoming).unwrap();
    let digest = Digest::component(WEB_GUEST);
    let kept = Kept::installed(Some(WEB_GUEST.into()), Allowance::DEFAULT, digest);
    let ran = kept
        .searching(index)
        .run(&call, Deadline::from_millis(1_000), &mut &state);
    let (reply, ..) = ran.unwrap().unwrap().into_parts();
    answered(&reply)
}

#[test]
fn a_handler_that_only_reads_searches_the_keys_it_asks_for() {
    let index = Arc::new(Index::default());
    let found = sought(Method::Get, Searched::from(Arc::clone(&index)));
    assert_eq!(found, (200, "4 #2 9 green tea\n".to_owned()));
    let asked = std::mem::take(&mut *index.0.lock().unwrap());
    let [seek] = asked.as_slice() else {
        panic!("{asked:?}");
    };
    assert_eq!((seek.query(), seek.most()), ("tea", 10));
    let span = seek.span();
    let at = |note: u64| [7_u64.to_be_bytes(), note.to_be_bytes()].concat();
    let head = span.start().strip_suffix(at(0).as_slice()).unwrap();
    let keyed = |whose: u64, note: u64| [head, &whose.to_be_bytes(), &note.to_be_bytes()].concat();
    assert!(span.contains(&keyed(7, u64::MAX)), "{span:?}");
    assert!(!span.contains(&keyed(8, 0)), "another's");
}

#[test]
fn a_handler_searches_nothing_without_an_index_nor_in_a_call_that_may_write() {
    assert_eq!(
        sought(Method::Get, Searched::NONE),
        (409, "refused: there is no index to search".to_owned())
    );
    let index = Arc::new(Index::default());
    assert_eq!(
        sought(Method::Post, Searched::from(Arc::clone(&index))),
        (
            409,
            "refused: only a call that only reads may search".to_owned()
        )
    );
    assert!(index.0.lock().unwrap().is_empty(), "nothing was asked");
}
