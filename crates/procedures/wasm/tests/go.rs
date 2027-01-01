//! Apps written in Go, in `tests/go-guest`, which `tests/go-guest/build.sh` builds:
//! one of the standard library alone, and one each routed by chi, echo and gin.
#![cfg(feature = "go-guest")]
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::missing_assert_message,
    reason = "test code: a failure should panic with context"
)]

use std::fmt::Write as _;
use std::num::NonZeroU32;
use std::sync::Arc;

use oleaph_logs::RequestId;
use oleaph_storage::{
    Allowance, AppName, Body, Call, Caller, Command, Deadline, Digest, Face, Header, Heard,
    Incoming, Install, Interpret as _, Interpreted, KvState, Language, Method, Noted, Outcalled,
    Outcome, Recipient, Request, Response, Said, Sizes, Span, Spans, Touches, Unanswered, Version,
    Wanted, interpret_with,
};
use oleaph_wasm::{Limits, Wasm};

/// The app of `tests/go-guest` in the directory `name`.
fn go_guest(name: &str) -> Vec<u8> {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests");
    std::fs::read(format!("{dir}/go-{name}.wasm")).unwrap()
}

/// Runs components with the memory a node gives them, `instances` at once.
fn wasm(instances: u32) -> Wasm {
    let memory = Limits::default().memory();
    Wasm::new(Limits::new(memory, NonZeroU32::new(instances).unwrap())).unwrap()
}

/// A shard that installed an app, and the version it is at.
struct Shard {
    state: KvState,
    version: u64,
    /// What the app published, on which channel.
    published: Vec<(String, Said)>,
}

impl Shard {
    /// One that installed the app `name`.
    fn of(name: &str) -> Self {
        let _given = interpret_with(Language::Wasm, Arc::new(wasm(4)));
        let mut state = KvState::default();
        let install = Install::App {
            app: app(),
            body: go_guest(name),
        };
        let version = Version::new(1);
        let installed = state
            .apply(version, Command::Install(install))
            .unwrap_or_else(|never| match never {});
        assert_eq!(installed, Outcome::Committed(version));
        Self {
            state,
            version: 1,
            published: Vec::new(),
        }
    }

    /// The status and body that `method` on `target` answers at `moment`.
    fn at(&mut self, moment: u64, asked: (Method, &str, &str)) -> (u16, String) {
        let (status, said, _) = self.burning(moment, asked);
        (status, said)
    }

    /// The same, and the fuel that the call burns.
    fn burning(
        &mut self,
        moment: u64,
        (method, target, body): (Method, &str, &str),
    ) -> (u16, String, u64) {
        let incoming = Incoming::new(method, target, Vec::new(), body.as_bytes().to_vec());
        let ((status, _, said), burned) = self.answers(moment, &incoming, Caller::Anonymous);
        (status, said, burned)
    }

    /// What the app answers `incoming` of `caller`, and the fuel that it burns.
    fn answers(
        &mut self,
        moment: u64,
        incoming: &Incoming,
        caller: Caller,
    ) -> ((u16, Vec<Header>, String), u64) {
        let call = Call::web(app(), incoming).unwrap().by(caller);
        let (reply, burned) = self.apply(moment, Command::Call(call));
        let Interpreted::Replied(reply) = reply else {
            panic!("no response: {reply:?}");
        };
        let (status, headers, said) = Response::try_from(reply.as_slice()).unwrap().into_parts();
        let said = String::from_utf8(said).unwrap();
        ((status, headers, said), burned)
    }

    /// What `command` has a procedure reply, and the fuel that it burns.
    fn apply(&mut self, moment: u64, command: Command) -> (Interpreted, u64) {
        self.version = self.version.saturating_add(1);
        let published = &mut self.published;
        let applied = self.state.apply_noting(
            Version::new(self.version),
            Deadline::from_millis(moment),
            command,
            |noted| {
                if let Noted::Published(_, message) = noted {
                    published.push((message.channel().to_owned(), message.said().clone()));
                }
            },
        );
        let outcome = applied.unwrap_or_else(|never| match never {});
        let Outcome::Called { reply, burned, .. } = outcome else {
            panic!("not called: {outcome:?}");
        };
        (reply, burned)
    }

    /// The procedure `name` as the app's space has it called.
    fn procedure(&mut self, name: &str, args: &[&str]) -> Interpreted {
        let args = args.iter().map(|arg| arg.as_bytes().to_vec()).collect();
        let call = Call::app(app(), name.as_bytes().to_vec(), Vec::new(), args);
        self.apply(1_000, Command::Call(call)).0
    }

    /// Does what the app has asked for, where that is due at `moment`: what comes of
    /// each. `server` answers the requests.
    fn settle(
        &mut self,
        moment: u64,
        server: impl Fn(&Request) -> Result<Response, Unanswered>,
    ) -> Vec<Interpreted> {
        let now = Deadline::from_millis(moment);
        let asked: Vec<_> = self
            .state
            .outbox()
            .map(|(id, sent)| (id, sent.clone()))
            .collect();
        let mut came = Vec::new();
        for (id, sent) in asked {
            let outcalled = match sent.outcall().sending(now) {
                Some(Recipient::Web(request)) => Outcalled::new(id, server(&request)),
                Some(Recipient::App(_)) => {
                    let delivered = Command::Call(Call::delivered(&sent).unwrap());
                    Outcalled::replied(id, Ok(self.apply(moment, delivered).0))
                }
                _ if sent.outcall().due().is_some_and(|due| due <= now) => Outcalled::fired(id),
                _ => continue,
            };
            came.push(self.apply(moment, Command::Outcalled(outcalled)).0);
        }
        came
    }

    /// The lines that the app has logged.
    fn logged(&mut self) -> String {
        self.get("/log").1
    }

    fn get(&mut self, target: &str) -> (u16, String) {
        self.at(1_000, (Method::Get, target, ""))
    }

    fn post(&mut self, target: &str, body: &str) -> (u16, String) {
        self.at(1_000, (Method::Post, target, body))
    }
}

fn app() -> AppName {
    "go".parse().unwrap()
}

fn answers(status: u16, said: &str) -> (u16, String) {
    (status, said.to_owned())
}

#[test]
fn every_call_begins_where_main_ended() {
    let mut shard = Shard::of("app");
    assert_eq!(shard.get("/"), answers(200, "visit 42"));
    assert_eq!(shard.get("/"), answers(200, "visit 42"));
}

#[test]
fn a_post_writes_the_apps_area_and_a_get_reads_it() {
    let mut shard = Shard::of("app");
    let hello = r#"{"by":"ann","text":"<hi>"}"#;
    assert_eq!(shard.post("/rooms/a", hello), answers(200, "1"));
    assert_eq!(shard.post("/rooms/a", hello), answers(200, "2"));
    assert_eq!(shard.post("/rooms/ab", hello), answers(200, "1"));
    assert_eq!(shard.post("/rooms/a", "{").0, 400);
    let held = r#"{"by":"ann","text":"\u003chi\u003e","at":"1970-01-01T00:00:01Z"}"#;
    let both = answers(200, &format!("[{held},{held}]\n"));
    assert_eq!(shard.get("/rooms/a"), both);
    let page = "<ul><li>&lt;hi&gt;</li><li>&lt;hi&gt;</li></ul>";
    assert_eq!(shard.get("/rooms/a?page"), answers(200, page));
    let count = shard.state.get(b"app/go/counts\x00\x01a\x00\x01");
    assert_eq!(
        count.unwrap_or_else(|never| match never {}).as_deref(),
        Some(b"2".as_slice()),
        "in the app's area, as oleaph-data lays the map out"
    );
}

#[test]
fn each_type_keeps_what_a_call_gives_it() {
    let mut shard = Shard::of("app");
    let first = answers(200, "2 true 1 0 b");
    assert_eq!(shard.post("/kept/k?word=b", ""), first);
    let again = answers(200, "1 false 2 2 b!");
    assert_eq!(shard.post("/kept/k?word=b", ""), again);
    assert_eq!(
        shard.post("/kept/k?word=a", ""),
        answers(200, "0 true 3 4 b")
    );
    let refused = answers(429, "too many\n");
    assert_eq!(shard.post("/kept/k?word=c", ""), refused);
    let kept = r#"[a b] a a 0 [2b 3b? 4a 5a?] 3 "b\x00\x00\x00\x00\x00\x00\x00b" [b2 a1]"#;
    assert_eq!(shard.get("/kept/k"), answers(200, kept));
    let (_, later) = shard.at(61_000, (Method::Get, "/kept/k", ""));
    assert!(later.starts_with("[a b] a  3 ["), "a minute on: {later}");
}

/// No server answers what is asked.
const fn nobody(_: &Request) -> Result<Response, Unanswered> {
    Err(Unanswered::Failed)
}

const fn done() -> Interpreted {
    Interpreted::Replied(Vec::new())
}

fn failed(why: &str) -> Interpreted {
    Interpreted::Failed(why.as_bytes().to_vec())
}

#[test]
fn a_task_runs_in_a_call_of_its_own_once_it_is_due() {
    let mut shard = Shard::of("app");
    assert_eq!(shard.post("/later?words=buy+milk", "").0, 200);
    assert_eq!(shard.post("/later?words=bad", "").0, 200);
    assert_eq!(shard.settle(60_999, nobody), [], "a minute after the call");
    let came = shard.settle(61_000, nobody);
    assert_eq!(came, [done(), failed("the procedure failed")]);
    assert_eq!(
        shard.logged(),
        "61000 [buy milk]\n",
        "the other wrote nothing"
    );
    let milk = ("log".to_owned(), Said::Text("buy milk".into()));
    assert_eq!(shard.published, [milk]);
    let forged = shard.procedure("task:remind", &["[]", "\t"]);
    assert_eq!(forged, failed("only the database calls this procedure"));
}

#[test]
fn a_job_runs_once_in_each_period() {
    let mut shard = Shard::of("app");
    let _started = shard.post("/sweep", "");
    assert_eq!(shard.settle(61_000, nobody), [done()], "the tick");
    assert_eq!(shard.settle(61_000, nobody), [done()], "the run it sets");
    assert_eq!(shard.logged(), "sweep 61000\n");
    assert_eq!(shard.settle(121_000, nobody).len(), 1, "the next tick");
}

#[test]
fn a_reply_takes_what_a_server_answers() {
    let mut shard = Shard::of("app");
    let server = |request: &Request| {
        assert_eq!(request.url(), "https://pay.example/charge?a=b");
        assert_eq!((request.method(), request.limit()), (Method::Put, 1_000));
        let is_order =
            |(name, value): &Header| name.eq_ignore_ascii_case("x-order") && value == b"7";
        assert!(request.headers().iter().any(is_order), "{request:?}");
        let headers = vec![("content-type".into(), b"text/plain".to_vec())];
        Ok(Response::new(402, headers, request.body().to_vec()))
    };
    let _sent = shard.post("/pay?order=o1", "");
    assert_eq!(shard.settle(1_000, server), [done()]);
    let _again = shard.post("/pay?order=o2", "");
    assert_eq!(shard.settle(1_000, |_| Err(Unanswered::TimedOut)), [done()]);
    let said = "o1 402 1200 text/plain\no2 oleaph: no answer came in time\n";
    assert_eq!(shard.logged(), said);
}

#[test]
fn procedures_are_called_by_name() {
    let mut shard = Shard::of("app");
    let replied = |said: &str| Interpreted::Replied(said.as_bytes().to_vec());
    assert_eq!(shard.procedure("double", &["4"]), replied("8"));
    assert_eq!(shard.procedure("double", &["4", "3"]), replied("32"));
    assert_eq!(
        shard.procedure("double", &["0"]),
        failed("nothing to double")
    );
    assert_eq!(
        shard.procedure("double", &[]),
        failed(r#"no argument "number""#)
    );
    assert_eq!(shard.procedure("none", &[]), failed("no such procedure"));
    assert_eq!(shard.procedure("note", &["hi"]), replied("noted hi"));
    assert_eq!(shard.procedure("note", &[""]), failed("an empty line"));
    assert_eq!(shard.logged(), "hi\n", "one that fails writes nothing");
    let _sent = shard.post("/double", "");
    assert_eq!(shard.settle(1_000, nobody), [done()]);
    assert_eq!(shard.logged(), "hi\ntwice 21 42 <nil>\n");
}

#[test]
fn an_app_says_the_cards_of_its_procedures() {
    let _given = interpret_with(Language::Wasm, Arc::new(wasm(1)));
    let bytes = go_guest("app");
    let body = Body::new(Digest::component(&bytes), &bytes, Allowance::DEFAULT);
    assert_eq!(oleaph_storage::face(Language::Wasm, body), Face::Handler);
    let cards = oleaph_storage::catalog(Language::Wasm, body).unwrap();
    let [double, note] = cards.as_slice() else {
        panic!("{cards:?}");
    };
    assert_eq!((double.name(), note.name()), ("double", "note"));
    let said = format!("{double:?}");
    assert!(said.contains("how often, once if left out"), "{said}");
}

#[test]
fn an_app_sees_who_calls_it() {
    let mut shard = Shard::of("app");
    let mut who = |caller| {
        let incoming = Incoming::new(Method::Get, "/who", Vec::new(), Vec::new());
        shard.answers(1_000, &incoming, caller).0.2
    };
    assert_eq!(who(Caller::Anonymous), "falsefalse");
    assert_eq!(who(Caller::Shard), "falsefalse");
    let bot = Caller::Daemon("bot".parse().unwrap());
    assert_eq!(who(bot), "falsebottrue");
    let someone = "un4fu-tqaaa-aaaab-qadjq-cai";
    let signed = Caller::Principal(someone.parse().unwrap());
    assert_eq!(who(signed), format!("{someone}truefalse"));
}

#[test]
fn an_app_answers_what_happens_on_a_websocket() {
    let mut shard = Shard::of("app");
    let mut room = |events: &str| {
        let headers = vec![
            (
                "content-type".into(),
                b"application/websocket-events".to_vec(),
            ),
            ("connection-id".into(), b"ann".to_vec()),
        ];
        let incoming = Incoming::new(Method::Post, "/room", headers, events.as_bytes().to_vec());
        let ((status, fields, said), _) = shard.answers(1_000, &incoming, Caller::Anonymous);
        assert_eq!(status, 200, "{said}");
        let grip = ("sec-websocket-extensions".into(), b"grip".to_vec());
        assert!(fields.contains(&grip), "{fields:?}");
        said
    };
    let subscribe = r#"c:{"type":"subscribe","channel":"log"}"#;
    let opened = format!("OPEN\r\nTEXT 26\r\n{subscribe}\r\nTEXT d\r\nm:welcome ann\r\n");
    assert_eq!(room("OPEN\r\n"), opened);
    assert_eq!(room("TEXT 2\r\nhi\r\n"), "");
    let hi = ("log".to_owned(), Said::Text("hi".into()));
    assert_eq!(shard.published, [hi]);
}

#[test]
fn a_page_is_kept_while_its_tags_hold() {
    let mut shard = Shard::of("app");
    let mut kept = |method| {
        let incoming = Incoming::new(method, "/page", Vec::new(), Vec::new());
        let ((_, fields, _), _) = shard.answers(1_000, &incoming, Caller::Anonymous);
        let kept = fields
            .into_iter()
            .find(|(name, _)| &**name == "oleaph-kept-while");
        kept.map_or_else(String::new, |(_, tags)| String::from_utf8(tags).unwrap())
    };
    let first = kept(Method::Get);
    assert_eq!(first, kept(Method::Get));
    let _changed = kept(Method::Post);
    let then = kept(Method::Get);
    assert!(
        then.starts_with(&format!("{first}=")),
        "{first}, then {then}"
    );
}

#[test]
fn a_call_that_fails_writes_nothing() {
    let mut shard = Shard::of("app");
    let failed = answers(500, "Internal Server Error\n");
    assert_eq!(shard.get("/written"), failed, "a GET may not write");
    assert_eq!(shard.post("/panic", ""), failed);
    let first = shard.post("/rooms/a", "{}");
    assert_eq!(first, answers(200, "1"), "neither has counted");
}

#[test]
fn chance_and_time_are_the_calls() {
    let mut shard = Shard::of("app");
    let first = shard.get("/chance");
    let later = shard.at(1_001, (Method::Get, "/chance", ""));
    assert_ne!(first, later, "each moment draws anew");
    let mut replica = Shard::of("app");
    assert_eq!(replica.get("/chance"), first, "every replica draws alike");
    let slept = shard.at(1_798_000_000_000, (Method::Get, "/sleep", ""));
    assert_eq!(slept, answers(200, "1798000000000 true"));
}

/// Orders, and what reading them has to get right: an escape, a map, a list in a
/// list and a member that is no field.
const ORDERS: &str = r#"[{"id":1,"item":"caf\u00e9","price":0.1,"notes":{"b":"<","a":"é"}},
    {"price":1e-3,"more":[{}],"parts":[{"id":-2}]}]"#;

#[test]
fn json_is_read_and_written_as_go_does() {
    let mut shard = Shard::of("app");
    let said = r#"[{"id":1,"item":"café","price":0.2,"notes":{"a":"é","b":"\u003c"},"parts":null},{"id":0,"item":"","price":0.002,"parts":[{"id":-2,"item":"","price":0,"parts":null}]}]"#;
    assert_eq!(
        shard.at(1, (Method::Post, "/orders", ORDERS)),
        answers(200, &format!("{said}\n"))
    );
    let wrong = "json: cannot unmarshal string into Go struct field .0.id of type int64\n";
    assert_eq!(
        shard.at(2, (Method::Post, "/orders", r#"[{"id":"1"}]"#)),
        answers(400, wrong)
    );
}

/// The standard library alone burns more than twice as much.
#[test]
fn a_megabyte_of_json_leaves_most_of_a_calls_fuel() {
    let orders = vec![r#"{"id":1234567,"item":"a cup of coffee","price":12.5,"parts":[]}"#; 16_000];
    let body = format!("[{}]", orders.join(","));
    let asked = (Method::Post, "/orders", body.as_str());
    let (status, said, burned) = Shard::of("app").burning(1, asked);
    assert_eq!((status, said.len()), (200, body.len() - 16_000 * 2 + 1));
    assert!(burned < 450_000_000, "it burned {burned}");
}

/// What a member of a BFT space has to come to as every other does, whatever its
/// processor: one that burned more fuel, say, would hold another state than they.
///
/// Leaves it in `go-answers.txt` of Cargo's directory for tests, for CI to
/// compare with that of another processor.
#[test]
fn every_run_answers_alike_and_burns_as_much() {
    let run = || {
        let mut said = String::new();
        for (name, asked) in [
            (
                "app",
                &[
                    (Method::Get, "/chance", ""),
                    (Method::Get, "/work", ""),
                    (Method::Post, "/orders", ORDERS),
                    (Method::Post, "/rooms/a", r#"{"by":"ann","text":"<hi>"}"#),
                    (Method::Get, "/rooms/a?page", ""),
                    (Method::Post, "/kept/k?word=a", ""),
                    (Method::Post, "/kept/k?word=b", ""),
                    (Method::Get, "/kept/k", ""),
                    (Method::Post, "/panic", ""),
                    (Method::Post, "/later?words=a+b", ""),
                    (Method::Post, "/pay?order=o", ""),
                    (Method::Post, "/page", ""),
                    (Method::Get, "/page", ""),
                ][..],
            ),
            ("chi", &[(Method::Get, "/users/42", "")]),
            ("echo", &[(Method::Get, "/users/42", "")]),
            ("gin", &[(Method::Get, "/users/42", "")]),
        ] {
            let mut shard = Shard::of(name);
            for (moment, &call) in (1_000..).zip(asked) {
                let (status, body, burned) = shard.burning(moment, call);
                writeln!(said, "{name} {} {status} {burned} {body}", call.1).unwrap();
            }
        }
        said
    };
    let first = run();
    assert_eq!(first, run());
    let kept = concat!(env!("CARGO_TARGET_TMPDIR"), "/go-answers.txt");
    std::fs::write(kept, first).unwrap();
}

#[test]
fn routers_written_for_net_http_route_an_app() {
    for name in ["chi", "echo", "gin"] {
        let mut shard = Shard::of(name);
        assert_eq!(shard.get("/users/42"), answers(200, &format!("{name} 42")));
        assert_eq!(shard.get("/nowhere").0, 404, "{name}");
    }
}

#[test]
fn go_apps_share_the_code_of_the_standard_library() {
    let dir = tempfile::tempdir().unwrap();
    let wasm = wasm(1);
    wasm.keep_compiled_in(dir.path());
    let names = ["app", "chi", "echo", "gin"];
    for name in names {
        assert_eq!(wasm.admit(&go_guest(name), &Sizes::DEFAULT), Ok(()));
    }
    let kept: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap())
        .map(|entry| {
            (
                entry.file_name().into_string().unwrap(),
                entry.metadata().unwrap().len(),
            )
        })
        .collect();
    let (codes, own): (Vec<_>, Vec<_>) = kept
        .iter()
        .partition(|(name, _)| name.starts_with("oleaph-code-h"));
    assert_eq!(codes.len(), 1, "one library's code for all: {kept:?}");
    assert_eq!(own.len(), names.len(), "each app's own part: {kept:?}");
}

/// What a driver saw as it made a call until it wanted no more.
#[derive(Debug, Default)]
struct Driven {
    /// Each request that was sent, as `(name, method, url, body)`.
    sent: Vec<(String, Method, String, String)>,
    /// How often the app ran.
    ran: u32,
    burned: u64,
}

impl Shard {
    /// Makes `asked` at `moment`, sending what it wants to `server`, each round of which
    /// takes 250 ms, and doing `meanwhile` while that answers.
    fn driven(
        &mut self,
        moment: u64,
        asked: (Method, &str, &str),
        server: impl Fn(&Request) -> Result<Response, Unanswered>,
        mut meanwhile: impl FnMut(&mut Self),
    ) -> ((u16, String), Driven) {
        let incoming = Incoming::new(asked.0, asked.1, Vec::new(), asked.2.as_bytes().to_vec());
        let number = RequestId::hashed(
            blake3::hash(format!("{asked:?}").as_bytes()).as_bytes()[..16]
                .try_into()
                .unwrap(),
        );
        let call = Call::web(app(), &incoming).unwrap().numbered(number);
        let mut heard = Heard::since(Deadline::from_millis(moment));
        let mut now = moment;
        let mut driven = Driven::default();
        loop {
            let call = call.clone().hearing(heard.clone());
            let draws = call.draws(Deadline::from_millis(now)).unwrap();
            let (reply, burned) = self.apply(now, Command::Call(call));
            driven.ran += 1;
            driven.burned += burned;
            let wanted = match reply {
                Interpreted::Failed(why) => {
                    Wanted::of(&why).unwrap_or_else(|| panic!("{}", String::from_utf8_lossy(&why)))
                }
                Interpreted::Replied(reply) => {
                    let response = Response::try_from(reply.as_slice()).unwrap();
                    let (status, _, said) = response.into_parts();
                    return ((status, String::from_utf8(said).unwrap()), driven);
                }
                other => panic!("{other:?}"),
            };
            assert!(driven.ran < 20, "it goes on asking: {:?}", driven.sent);
            now += 250;
            for (want, request) in wanted.into_requests() {
                let body = String::from_utf8(request.body().to_vec()).unwrap();
                let name = want.name(draws);
                let sent = (name, request.method(), request.url().to_owned(), body);
                driven.sent.push(sent);
                heard.hear(want, Deadline::from_millis(now), server(&request));
            }
            meanwhile(self);
        }
    }
}

#[expect(clippy::unnecessary_wraps, reason = "what a server answers")]
fn echo(request: &Request) -> Result<Response, Unanswered> {
    let path = request.url().strip_prefix("http://s").unwrap();
    let said = path.strip_prefix("/after/").map_or_else(
        || path.to_owned(),
        |n| (n.parse::<u32>().unwrap() + 1).to_string(),
    );
    Ok(Response::new(200, Vec::new(), said.into_bytes()))
}

#[test]
fn a_get_is_answered_in_the_call() {
    let mut shard = Shard::of("fetch");
    let (said, driven) = shard.driven(1_000, (Method::Get, "/one?at=http://s", ""), echo, |_| {});
    assert_eq!(said, answers(200, "200 /hello?b=2&a=%2F1 <nil> 250"));
    assert_eq!((driven.ran, driven.sent.len()), (2, 1));
    println!("one: {driven:?}");
    let (said, driven) = shard.driven(1_000, (Method::Get, "/none", ""), echo, |_| {});
    println!("none: {said:?} {driven:?}");
    let refused = |_: &Request| Err(Unanswered::Forbidden);
    let (said, _) = shard.driven(
        1_000,
        (Method::Get, "/one?at=http://s", ""),
        refused,
        |_| {},
    );
    println!("refused: {said:?}");
}

#[test]
fn requests_made_at_once_are_sent_at_once_and_a_chain_one_by_one() {
    let mut shard = Shard::of("fetch");
    let (said, driven) = shard.driven(1_000, (Method::Get, "/all?at=http://s", ""), echo, |_| {});
    assert_eq!(
        said,
        answers(200, "[200 /n/0 200 /n/1 200 /n/2 200 /n/3 200 /n/4]")
    );
    println!("all: {driven:?}");
    assert_eq!((driven.ran, driven.sent.len()), (2, 5));
    let (said, driven) = shard.driven(1_000, (Method::Get, "/chain?at=http://s", ""), echo, |_| {});
    assert_eq!(said, answers(200, "200 3"));
    println!("chain: {driven:?}");
    assert_eq!((driven.ran, driven.sent.len()), (4, 3));
}

#[test]
fn a_payment_is_asked_for_once_and_writes_apply_once_it_is_answered() {
    let mut shard = Shard::of("fetch");
    let reserve = (Method::Post, "/reserve/a1?by=ann&at=http://s", "");
    let (said, driven) = shard.driven(1_000, reserve, echo, |shard| {
        assert_eq!(shard.get("/seats/a1"), answers(200, "by "), "nothing yet");
    });
    assert_eq!(said, answers(200, "yours"));
    assert_eq!((driven.ran, driven.sent.len()), (2, 1));
    assert_eq!(shard.get("/seats/a1"), answers(200, "by ann"));
    let (said, driven) = shard.driven(1_000, reserve, echo, |_| {});
    assert_eq!(said, answers(409, "taken by ann\n"));
    assert!(driven.sent.is_empty());
    let none = |_: &Request| Err(Unanswered::TimedOut);
    let reserve = (Method::Post, "/reserve/b1?by=ann&at=http://s", "");
    let ((status, said), _) = shard.driven(1_000, reserve, none, |_| {});
    assert_eq!(status, 502, "{said}");
    println!("timed out: {said}");
}

#[test]
fn without_a_hold_two_pay_for_one_seat() {
    let mut shard = Shard::of("fetch");
    let reserve = (Method::Post, "/reserve/a1?by=ann&at=http://s", "");
    let mut bob = None;
    let (said, driven) = shard.driven(1_000, reserve, echo, |shard| {
        let reserve = (Method::Post, "/reserve/a1?by=bob&at=http://s", "");
        bob = Some(shard.driven(1_100, reserve, echo, |_| {}));
    });
    println!("ann {said:?} {driven:?}\nbob {bob:?}");
    assert_eq!(said, answers(409, "taken by bob\n"), "though ann has paid");
    assert_eq!(driven.sent.len(), 1);
}

/// A buyer's call, as a driver has it.
struct Buyer {
    call: Call,
    heard: Heard,
    /// What it keeps from others while a payment is under way.
    held: Option<Touches>,
    said: Option<(u16, String)>,
}

/// What `buyers` come to who each want one of `seats`, all at once, paying in 0.2 to 1.8 s: how many
/// payments were made, how many hold a seat, how many calls wrote what they had not claimed, and when the
/// last had its answer.
fn bought(
    route: &str,
    (buyers, seats): (usize, usize),
    holds: Option<fn(Touches) -> Touches>,
) -> (usize, usize, usize, u64) {
    let mut shard = Shard::of("fetch");
    let mut all: Vec<Buyer> = (0..buyers)
        .map(|n| {
            let target = format!("/{route}/s{}?by=p{n}&at=http://s", n % seats);
            let incoming = Incoming::new(Method::Post, &target, Vec::new(), Vec::new());
            let number = RequestId::hashed([u8::try_from(n).unwrap(); 16]);
            Buyer {
                call: Call::web(app(), &incoming).unwrap().numbered(number),
                heard: Heard::since(Deadline::from_millis(1_000)),
                held: None,
                said: None,
            }
        })
        .collect();
    let mut turns: std::collections::BTreeSet<_> = (0..buyers).map(|n| (1_000_u64, n)).collect();
    let (mut paid, mut unclaimed, mut last) = (std::collections::BTreeSet::new(), 0, 0);
    while let Some((now, n)) = turns.pop_first() {
        let moment = Deadline::from_millis(now);
        let call = all[n].call.clone().hearing(all[n].heard.clone());
        let trials = shard.state.trials(moment);
        let print = trials
            .try_call(
                &call,
                &Spans::from(Span::new("", oleaph_storage::End::Unbounded).unwrap()),
            )
            .unwrap()
            .touches();
        let waits = all[n].held.is_none()
            && all.iter().any(|other| {
                other
                    .held
                    .as_ref()
                    .is_some_and(|held| held.holds_back(&print))
            });
        if waits {
            let _new = turns.insert((now + 20, n));
            continue;
        }
        let draws = call.draws(moment).unwrap();
        let (reply, _) = shard.apply(now, Command::Call(call));
        match reply {
            Interpreted::Replied(reply) => {
                let (status, _, said) = Response::try_from(reply.as_slice()).unwrap().into_parts();
                let buyer = &mut all[n];
                if let Some(held) = buyer.held.take() {
                    unclaimed += usize::from(print.unclaimed(&held).next().is_some());
                }
                buyer.said = Some((status, String::from_utf8(said).unwrap()));
                last = now;
            }
            Interpreted::Failed(why) => {
                let took = 200 + (u64::try_from(n).unwrap() * 7_919) % 1_600;
                for (want, _) in Wanted::of(&why).unwrap().into_requests() {
                    let _new = paid.insert(want.name(draws));
                    let answer = Ok(Response::new(200, Vec::new(), Vec::new()));
                    all[n]
                        .heard
                        .hear(want, Deadline::from_millis(now + took), answer);
                }
                all[n].held = holds.map(|holds| holds(print));
                let _new = turns.insert((now + took, n));
            }
            other => panic!("{other:?}"),
        }
    }
    let won = all
        .iter()
        .filter(|buyer| buyer.said == Some(answers(200, "yours")))
        .count();
    (paid.len(), won, unclaimed, last - 1_000)
}

#[test]
fn who_claims_first_pays_once() {
    for route in ["reserve", "claim"] {
        let keep: fn(Touches) -> Touches = |print| print;
        let all: fn(Touches) -> Touches = Touches::exclusive;
        for (name, holds) in [("none", None), ("writes", Some(keep)), ("all", Some(all))] {
            let came = bought(route, (24, 6), holds);
            println!("{route} holds {name}: paid, won, unclaimed, ms = {came:?}");
        }
        let apart = bought(route, (24, 24), Some(all));
        println!("{route}, a seat each, holds all: {apart:?}");
        let apart = bought(route, (24, 24), Some(keep));
        println!("{route}, a seat each, holds writes: {apart:?}");
    }
    let (paid, won, _, _) = bought("claim", (24, 6), Some(|print| print));
    assert_eq!((paid, won), (6, 6));
}

#[test]
fn a_js_app_fetches_too() {
    let mut shard = Shard::of("jsfetch");
    for asked in ["/one?at=http://s", "/all?at=http://s"] {
        let (said, driven) = shard.driven(1_000, (Method::Get, asked, ""), echo, |_| {});
        println!("{said:?} {driven:?}");
    }
    let refused = |_: &Request| Err(Unanswered::Forbidden);
    let (said, _) = shard.driven(
        1_000,
        (Method::Get, "/refused?at=http://s", ""),
        refused,
        |_| {},
    );
    println!("{said:?}");
    let claim = (Method::Post, "/claim/a1?by=ann&at=http://s", "");
    for _ in 0..2 {
        let (said, driven) = shard.driven(1_000, claim, echo, |_| {});
        println!("{said:?} {driven:?}");
    }
}
