use std::ops::Bound::{Excluded, Included, Unbounded};
use std::sync::{Arc, Mutex, PoisonError};

use oleaph_codec::{Order, Reader};
use oleaph_data::{Format, Formats, marked, unmarked};
use oleaph_graph::{Change, Found, GraphRead, Vgp};
use oleaph_levels::Level;
use oleaph_logs::RequestId;
use oleaph_turns::Whose;
use proptest::prelude::*;

use super::{
    Body, Calling, Declared, Interpret, Kept, Ran, Readiness, Reading, Touches, Unadmitted,
    Unregistered, admit, catalog, interpret_with, register,
};
use crate::Access;
use crate::across::{Deadline, Stamp};
use crate::command::Command;
use crate::command::ahead::run_apart;
use crate::command::app::AppName;
use crate::command::body::{Card, Digest};
use crate::command::call::{Call, Callee, Duty, Language};
use crate::command::install::{Allowance, Sizes};
use crate::command::outcall::awaited::{Want, Wanted};
use crate::command::outcall::inbound::Incoming;
use crate::command::outcall::mail::Mail;
use crate::command::outcall::message::Message;
use crate::command::outcall::{Method, Outcall, Recipient, Request, Response};
use crate::command::script::asked::{Asked, Published, Said};
use crate::command::script::graphing::Graphless;
use crate::command::script::library::{Library, Registered, Writes};
use crate::command::script::scout::Scout;
use crate::command::script::seek::tests::{echo, tea};
use crate::command::script::worked::{Recalled, Working};
use crate::command::script::{Holding as _, Lives, Op, Session, When};
use crate::command::txn::{KeyRange, ReadSet, WriteBatch};
use crate::group::{self, Slot};
use crate::outcome::{Abort, Answer, Interpreted, Outcome};
use crate::span::{End, Limit, Prefix, Span, Spans, Window};
use crate::state::KvState;
use crate::version::Version;

/// The bodies Lines were asked to prepare, in order.
static PREPARED: Mutex<Vec<Digest>> = Mutex::new(Vec::new());

/// Whether Lines were asked to prepare the body of `digest`.
fn prepared(digest: Digest) -> bool {
    PREPARED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .contains(&digest)
}

/// A script language of lines: `set NAME VALUE`, `get NAME`, `fail` and
/// `stray`, each on a name's key `group::key(NAME, b"")`. `later` ends a
/// call with one argument at most, which sets a timer for the first
/// moment: the same lines run on as its handler, given more. `after PREFIX`
/// sets one too, whose handler declares the prefix, and `tell PREFIX` sends
/// the app a message, whose reply goes to such a handler; `say TEXT`
/// publishes on `room`, `node` adds a vertex to the partition 1, and `beside
/// KEY` reads a key beside the graph; `pay URL`
/// awaits what the server there answers; `leave KEY VALUE` writes a key without a
/// look at what it holds. A line `setup LINE` is one of the setup
/// of a body, and of nothing else: `config NAME`
/// writes what the setup is told. So is `once N LINE` one of the change `N`,
/// and `formats LINE` tells of the formats of the app's data.
struct Lines;

/// The values of every key of the area of the app `call` asks, one after
/// another; none once the session refuses them.
fn everything(call: &Call, session: &mut Calling<'_, '_>) -> Vec<u8> {
    let area = call.area().unwrap_or_default();
    let past = End::past_prefix(&area);
    let entries = session.entries(Included(&area), past.bound());
    let entries = entries.unwrap_or_default().into_iter();
    entries.flat_map(|(_, value)| value).collect()
}

/// Whether `words` are of a line that asks for something, which `session`
/// then does.
fn asked(call: &Call, session: &mut Calling<'_, '_>, words: &[&[u8]]) -> bool {
    let (to, prefix) = match words {
        [b"node"] => {
            let vgp = Vgp::new(1);
            let labels = Vec::new();
            return session
                .change_graph(Change::AddNode { vgp, labels })
                .is_ok();
        }
        [b"beside", key] => return session.read_beside(&[key.to_vec()]).is_ok(),
        [b"leave", key, value] => {
            session.write(WriteBatch::new().put(key.to_vec(), value.to_vec()));
            return true;
        }
        [b"say", text] => {
            let text = String::from_utf8_lossy(text).into_owned();
            session.publish(Published::new("room", Said::Text(text.into())));
            return true;
        }
        [b"after", prefix] => (Recipient::Later(Deadline::ZERO), prefix),
        [b"fetch", prefix] => {
            let request = Request::new(Method::Get, "https://web.test/", 1);
            (Recipient::Web(request), prefix)
        }
        [b"mail", prefix] => {
            let request = Request::new(Method::Post, "/asked", 1);
            let mail = Mail::new("bot".parse().unwrap(), request);
            (Recipient::Daemon(mail), prefix)
        }
        [b"tell", prefix] => {
            let app = call.app_name().unwrap().clone();
            let message = Message::new(app, b"told", Vec::new(), Vec::new());
            (Recipient::App(message), prefix)
        }
        _ => return false,
    };
    session.call_out(Outcall::to(to, b"rang").with_prefixes(vec![prefix.to_vec()]));
    true
}

/// Whether `line` of `body` says what fuel to burn, or has what its random
/// values are made of written at a key, as `session` then does.
fn spent(body: &Body<'_>, session: &mut Calling<'_, '_>, line: &[u8]) -> bool {
    if let Some(fuel) = line.strip_prefix(b"burn ") {
        let fuel = String::from_utf8_lossy(fuel);
        session.ran(fuel.parse().unwrap_or(0), oleaph_logs::Lines::NONE);
        return true;
    }
    let Some(key) = line.strip_prefix(b"chance ") else {
        return false;
    };
    let chance = format!("{:?}", body.chance());
    session.write(WriteBatch::new().put(key, chance));
    true
}

/// The body of what the server at `url` answered `call`, or why it
/// fails without.
fn paid(call: &Call, session: &mut Calling<'_, '_>, url: &[u8]) -> Interpreted {
    let request = Request::new(Method::Post, &String::from_utf8_lossy(url), 9);
    let want = Want::of(&request, 0).unwrap();
    if let Some((_, answer)) = call.answers().and_then(|answers| answers.to(want)) {
        return Interpreted::Replied(answer.clone().unwrap().into_parts().2);
    }
    Interpreted::Failed(session.want(Wanted::new(vec![(want, request)])))
}

/// What `line` of a body has `call` do, if it is one of that call's: one of
/// the setup, of a change or of any other call.
fn due<'line>(line: &'line [u8], call: &Call) -> Option<&'line [u8]> {
    let own = |of: &[u8]| line.strip_prefix(of);
    match call.duty() {
        Some(Duty::Setup) => own(b"setup "),
        Some(Duty::Change) => own(&[b"once ", call.args().concat().as_slice(), b" "].concat()),
        Some(Duty::Rewriting | Duty::Result) => None,
        None => {
            let is_own = [b"setup ".as_slice(), b"once ", b"formats "];
            (!is_own.iter().any(|of| line.starts_with(of))).then_some(line)
        }
    }
}

/// Has the values that `call` gives end in a `+` for each format that they are
/// taken through, up to the one `writing`: `bad` cannot be, and `stuck` stays
/// as it is.
fn rewritten(call: &Call, writing: Format, session: &mut Calling<'_, '_>) -> Interpreted {
    let given = u64::try_from(call.args().len()).unwrap();
    session.ran(given.saturating_mul(1000), oleaph_logs::Lines::NONE);
    let entries = call.rewrites().zip(call.args().iter().skip(1).step_by(2));
    for (key, value) in entries {
        let (format, value) = unmarked(value).unwrap();
        if value == b"bad" {
            return Interpreted::Failed(b"not to be read".to_vec());
        }
        if value == b"stuck" {
            continue;
        }
        let steps = writing.get().saturating_sub(format.get());
        let steps = usize::try_from(steps).unwrap();
        let value = [value, b"+".repeat(steps).as_slice()].concat();
        let put = Op::Put {
            key,
            value: marked(writing, value),
            when: When::Always,
            lives: Lives::AsBefore,
        };
        if !matches!(session.run(&put), Ok(Ok(_))) {
            return Interpreted::Failed(b"refused".to_vec());
        }
    }
    Interpreted::Replied(Vec::new())
}

impl Interpret for Lines {
    fn interpret(&self, body: Body<'_>, call: &Call, session: &mut Calling<'_, '_>) -> Interpreted {
        let mut reply = Vec::new();
        for line in body.bytes().split(|&byte| byte == b'\n') {
            let Some(line) = due(line, call) else {
                continue;
            };
            if line == b"echo" {
                reply.extend(call.keys().iter().chain(call.args()).flatten());
                continue;
            }
            if let Some(question) = line.strip_prefix(b"recall ") {
                let found = session.recall(question).map(|recalled| match recalled {
                    Recalled::Kept(result) => result.to_vec(),
                    Recalled::Begun | Recalled::First(_) | Recalled::Nowhere => b"none".to_vec(),
                });
                reply.extend(found.unwrap_or_default());
                continue;
            }
            // Where the body it runs lies.
            if line == b"where" {
                reply.extend(format!("{:p}", body.bytes()).into_bytes());
                continue;
            }
            // What it is given to run with.
            if line == b"given" {
                reply.extend(format!("{} {:?}", body.fuel(), body.awaited()).into_bytes());
                continue;
            }
            // What it is to be told of, and does the rest once it is.
            let awaited = match line {
                b"later" => Some(Recipient::Later(Deadline::ZERO)),
                b"mail" => {
                    let request = Request::new(Method::Get, "/", 4);
                    Some(Recipient::Daemon(Mail::new(
                        "bot".parse().unwrap(),
                        request,
                    )))
                }
                _ => None,
            };
            if awaited.is_some() && call.args().len() > 1 {
                continue;
            }
            if let Some(to) = awaited {
                session.call_out(Outcall::to(to, b"rang"));
                break;
            }
            // Every key of the app's area.
            if line == b"all" {
                reply.extend(everything(call, session));
                continue;
            }
            if spent(&body, session, line) {
                continue;
            }
            let words: Vec<&[u8]> = line.split(|&byte| byte == b' ').collect();
            if let [b"pay", url] = words.as_slice() {
                match paid(call, session, url) {
                    Interpreted::Replied(paid) => reply.extend(paid),
                    unsent @ Interpreted::Failed(_) => return unsent,
                }
                continue;
            }
            if asked(call, session, &words) {
                continue;
            }
            // A call of an app names its keys from the app's area.
            let named =
                |name: &[u8]| [call.area().unwrap_or_default(), group::key(name, b"")].concat();
            let op = match words.as_slice() {
                [b"set", name, value] => Op::Put {
                    key: named(name),
                    value: value.to_vec(),
                    when: When::Always,
                    lives: Lives::AsBefore,
                },
                [b"config", name] => Op::Put {
                    key: named(name),
                    value: call.args().concat(),
                    when: When::Always,
                    lives: Lives::AsBefore,
                },
                [b"get", name] => Op::Get { key: named(name) },
                // A key as it is, outside an app's area.
                [b"put", key, value] => Op::Put {
                    key: key.to_vec(),
                    value: value.to_vec(),
                    when: When::Always,
                    lives: Lives::AsBefore,
                },
                [b"read", key] => Op::Get { key: key.to_vec() },
                [b"stray"] => Op::Get {
                    key: b"plain".to_vec(),
                },
                _ => return Interpreted::Failed(b"failed".to_vec()),
            };
            let reads = matches!(op, Op::Get { .. });
            match session.run(&op) {
                Ok(Ok(Answer::Value(Some(value)))) if reads => reply.extend(value),
                Ok(Ok(_)) => {}
                Ok(Err(_)) | Err(_) => return Interpreted::Failed(b"refused".to_vec()),
            }
        }
        Interpreted::Replied(reply)
    }

    fn own(
        &self,
        duty: Duty,
        body: Body<'_>,
        call: &Call,
        session: &mut Calling<'_, '_>,
    ) -> Option<Interpreted> {
        if duty == Duty::Rewriting {
            return Some(rewritten(call, body.writing(), session));
        }
        let mut lines = body.bytes().split(|&byte| byte == b'\n');
        lines
            .any(|line| due(line, call).is_some())
            .then(|| self.interpret(body, call, session))
    }

    /// The lines `formats LINE`, each as [`Formats`] has it.
    fn formats(&self, body: Body<'_>) -> Result<Formats, String> {
        let text = String::from_utf8_lossy(body.bytes());
        let lines = text
            .lines()
            .filter_map(|line| line.strip_prefix("formats "));
        let lines: Vec<_> = lines.collect();
        if lines.is_empty() {
            return Ok(Formats::default());
        }
        let formats = lines.join("\n").parse();
        formats.map_err(|bad: oleaph_data::BadFormats| bad.to_string())
    }

    /// The lines `card NAME`, each of a procedure that reads no keys.
    fn catalog(&self, body: Body<'_>) -> Result<Vec<Card>, String> {
        let text = String::from_utf8_lossy(body.bytes());
        let names = text.lines().filter_map(|line| line.strip_prefix("card "));
        let card = |name: &str| Card::new(name.into(), String::new(), Access::Read, Vec::new());
        Ok(names.map(card).collect())
    }

    fn register(&self, _code: &[u8]) -> Result<Library, String> {
        Err("ERR no libraries".to_owned())
    }

    fn prepare(&self, digest: Digest, _body: Arc<[u8]>) -> Readiness {
        PREPARED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(digest);
        Readiness::Ready
    }

    fn readiness(&self, digest: Digest) -> Option<Readiness> {
        prepared(digest).then_some(Readiness::Ready)
    }

    /// Answers with the request's headers, and its target and body as
    /// the body: `fail` gives no response, and `lines` runs the request's
    /// body as lines and answers with what they replied.
    fn visit(
        &self,
        body: Body<'_>,
        call: &Call,
        incoming: Incoming,
        session: &mut Calling<'_, '_>,
    ) -> Result<Response, Vec<u8>> {
        let (_, target, headers, sent) = incoming.into_parts();
        match body.bytes() {
            b"fail" => {
                let mut lines = oleaph_logs::Lines::NONE;
                lines.push(oleaph_logs::Level::Info, "asked");
                lines.push(oleaph_logs::Level::Error, "about to fail");
                session.ran(0, lines);
                return Err(b"failed".to_vec());
            }
            b"lines" => {
                // The path is the status to answer, if it is one.
                let status = target.trim_start_matches('/').parse().unwrap_or(200);
                let lines = Body::new(body.digest(), &sent, Allowance::DEFAULT);
                return match self.interpret(lines, call, session) {
                    Interpreted::Replied(reply) => Ok(Response::new(status, Vec::new(), reply)),
                    Interpreted::Failed(failure) => Err(failure),
                };
            }
            _ => {}
        }
        Ok(Response::new(
            200,
            headers,
            [target.as_bytes(), &sent].concat(),
        ))
    }
}

/// Lines interpret scripts and Wasm procedures alike, in every test of
/// this process: `tests/uninterpreted.rs` runs calls with none.
fn interpreting() {
    for language in [Language::Lua, Language::Wasm] {
        let _given = interpret_with(language, Arc::new(Lines));
    }
}

fn digest(byte: u8) -> Digest {
    Digest::new([byte; 20])
}

fn call(keys: &[&str], body: Option<&str>) -> Call {
    let keys = keys.iter().map(|key| key.as_bytes().to_vec()).collect();
    let call = Call::new(digest(7), keys, vec![b"arg".to_vec()]);
    match body {
        Some(body) => call.with_body(body.as_bytes().to_vec()),
        None => call,
    }
}

/// `outcome` but for the fuel it burned, which is tested apart.
fn unmetered(mut outcome: Outcome) -> Outcome {
    if let Outcome::Called { burned, .. } = &mut outcome {
        *burned = 0;
    }
    outcome
}

fn apply(state: &mut KvState, version: u64, call: Call) -> Outcome {
    let outcome = state.apply(Version::new(version), Command::Call(call));
    unmetered(outcome.unwrap_or_else(|never| match never {}))
}

fn called(at: u64, reply: &str) -> Outcome {
    Outcome::Called {
        at: Stamp::new(Version::new(at), Deadline::ZERO),
        reply: Interpreted::Replied(reply.as_bytes().to_vec()),
        burned: 0,
    }
}

fn failed(at: u64, reply: &str) -> Outcome {
    Outcome::Called {
        at: Stamp::new(Version::new(at), Deadline::ZERO),
        reply: Interpreted::Failed(reply.as_bytes().to_vec()),
        burned: 0,
    }
}

#[test]
fn a_call_keeps_its_body_and_later_calls_need_none() {
    interpreting();
    let mut state = KvState::default();
    assert_eq!(
        apply(&mut state, 1, call(&["k"], None)),
        Outcome::Aborted(Abort::Unscripted),
        "no body yet"
    );
    assert_eq!(
        apply(&mut state, 2, call(&["k"], Some("set k 1\nget k"))),
        called(2, "1")
    );
    assert_eq!(apply(&mut state, 3, call(&["k"], None)), called(3, "1"));
}

//= docs/protection.md#memory-for-requests
//# A shard keeps the newest of each slot, up to 1 MiB.
#[test]
fn a_slot_keeps_its_newest_bodies() {
    interpreting();
    let mut state = KvState::default();
    let named = |of: u8| Call::new(digest(of), vec![b"k".to_vec()], Vec::new());
    let elsewhere = Call::new(digest(1), vec![b"other".to_vec()], Vec::new());
    let body = format!("recall {}", "x".repeat(400_000)).into_bytes();
    let sent = |call: &Call| call.clone().with_body(body.clone());
    let gone = "the shard holds no script of that digest";
    let calls = [
        (sent(&elsewhere), "none"),
        (sent(&named(1)), "none"),
        (sent(&named(2)), "none"),
        // It is there already, and stays the oldest.
        (sent(&named(1)), "none"),
        (named(1), "none"),
        (sent(&named(3)), "none"),
        (named(1), gone),
        (named(2), "none"),
        (named(3), "none"),
        (elsewhere, "none"),
        (sent(&named(1)), "none"),
        (named(1), "none"),
        (named(2), gone),
    ];
    for (at, (call, came)) in (1..).zip(calls) {
        let outcome = match apply(&mut state, at, call) {
            Outcome::Called { reply, .. } => match reply {
                Interpreted::Replied(reply) => String::from_utf8(reply).unwrap(),
                Interpreted::Failed(_) => "failed".to_owned(),
            },
            Outcome::Aborted(why) => why.to_string(),
            Outcome::Committed(_)
            | Outcome::Prepared { .. }
            | Outcome::Decided(_)
            | Outcome::Ran { .. }
            | Outcome::Graphed { .. }
            | Outcome::Pledged { .. } => "no call".to_owned(),
        };
        assert_eq!(outcome, came, "call {at}");
    }
}

#[test]
fn a_failed_call_writes_its_body_and_nothing_else() {
    interpreting();
    let mut state = KvState::default();
    let failing = call(&["k"], Some("set k 1\nnonsense"));
    assert_eq!(apply(&mut state, 1, failing), failed(1, "failed"));
    assert_eq!(
        apply(&mut state, 2, call(&["k"], None)),
        failed(1, "failed"),
        "the body stayed"
    );
    let reading =
        Call::new(digest(8), vec![b"k".to_vec()], Vec::new()).with_body(b"get k".to_vec());
    assert_eq!(
        apply(&mut state, 3, reading),
        called(3, ""),
        "k was never set"
    );
}

#[test]
fn an_interpreter_tells_of_the_procedures_of_a_body() {
    interpreting();
    let lines = b"card pay\necho\ncard ship".as_slice();
    let body = Body::new(Digest::component(lines), lines, Allowance::DEFAULT);
    let cards = catalog(Language::Wasm, body).unwrap();
    let names: Vec<_> = cards.iter().map(Card::name).collect();
    assert_eq!(names, ["pay", "ship"]);
}

#[test]
fn a_call_touches_only_the_names_it_declares() {
    interpreting();
    let mut state = KvState::default();
    assert_eq!(
        apply(&mut state, 1, call(&["k"], Some("set other 1"))),
        Outcome::Aborted(Abort::Undeclared(group::key(b"other", b""))),
        "a write"
    );
    assert_eq!(
        apply(&mut state, 2, call(&["k"], Some("stray"))),
        Outcome::Aborted(Abort::Undeclared(b"plain".to_vec())),
        "a read"
    );
    assert_eq!(
        apply(&mut state, 3, call(&["k"], Some("leave plain 1"))),
        Outcome::Aborted(Abort::Undeclared(b"plain".to_vec())),
        "a write that reads nothing first"
    );
}

#[test]
fn a_call_runs_in_its_first_names_slot_or_its_digests() {
    let named = call(&["{user}.a", "{user}.b"], None);
    assert_eq!(named.slot(), Slot::of(b"user"));
    assert_eq!(group::slot(&named.body_key()), Some(Slot::of(b"user")));
    let nameless = call(&[], None);
    assert_eq!(nameless.slot(), Slot::of(digest(7).hex().as_bytes()));
    assert_eq!(digest(0xAB).hex(), "ab".repeat(20));
}

#[test]
fn a_call_reaches_and_fits_the_keys_of_its_names() {
    let call = call(&["a", "b"], None);
    let reach = call.reach().unwrap();
    assert!(reach.first() <= group::prefix(b"a").as_slice());
    assert!(reach.last() >= Some(group::end(b"b").as_slice()));
    assert!(call.declares(&group::key(b"a", b"x")));
    assert!(!call.declares(&group::key(b"c", b"x")));
    assert!(call.fits(&Spans::from(Span::FULL)));
    let narrow = Span::new(group::prefix(b"a"), End::Before(group::end(b"a"))).unwrap();
    assert!(
        !call.fits(&Spans::from(&narrow)),
        "b and the body lie outside"
    );
    assert_eq!(Call::new(digest(1), Vec::new(), Vec::new()).reach(), None);
}

#[test]
fn a_call_carries_the_number_of_its_request() {
    let shop = || {
        Call::app(
            "shop".parse().unwrap(),
            "buy".into(),
            Vec::new(),
            Vec::new(),
        )
    };
    let number = RequestId::hashed([3; 16]);
    let now = Deadline::from_millis(5);
    for numbered in [shop(), call(&["a"], None)].map(|call| call.numbered(number)) {
        assert_eq!(numbered.request(), Some(number));
        assert_eq!(numbered.number(now), number);
        let mut out = Vec::new();
        numbered.encode(&mut out).unwrap();
        assert_eq!(Call::decode(&mut Reader::new(&out)).unwrap(), numbered);
    }

    assert_eq!(shop().request(), None);
    let made = shop().number(now);
    assert_eq!(made, shop().number(now), "every replica makes the same");
    assert_ne!(made, shop().number(Deadline::from_millis(6)));
}

fn bytes() -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec(any::<u8>(), 0..8)
}

proptest! {
    #[test]
    fn calls_round_trip(
        bytes_of: [u8; 20],
        keys in prop::collection::vec(bytes(), 0..4),
        args in prop::collection::vec(bytes(), 0..4),
        body in prop::option::of(bytes()),
        function in prop::option::of((bytes(), any::<bool>())),
        read_only: bool,
    ) {
        let call = match function {
            Some((name, false)) => Call::function(Digest::new(bytes_of), name, keys, args),
            Some((name, true)) => Call::procedure(Digest::new(bytes_of), name, keys, args),
            None => Call::new(Digest::new(bytes_of), keys, args),
        };
        let call = call.with_access(if read_only { Access::Read } else { Access::Write });
        let call = match body {
            Some(body) => call.with_body(body),
            None => call,
        };
        let encoded = Command::Call(call.clone()).encode().unwrap();
        prop_assert_eq!(Command::decode(Level::FIRST, encoded.payload()).unwrap(), Command::Call(call.clone()));
        let mut out = Vec::new();
        call.encode(&mut out).unwrap();
        let mut reader = Reader::new(&out);
        prop_assert_eq!(Call::decode(&mut reader).unwrap(), call);
        prop_assert!(reader.finish().is_ok());
    }

    #[test]
    fn libraries_round_trip(
        name in bytes(),
        code in bytes(),
        functions in prop::collection::vec((bytes(), any::<bool>()), 0..4),
        copies in 0_usize..3,
    ) {
        let functions = functions
            .into_iter()
            .map(|(function, never)| {
                Registered::new(function, if never { Writes::Never } else { Writes::May })
            })
            .collect();
        let libraries = vec![Library::new(name, code, functions); copies];
        let out = Library::encode_all(&libraries).unwrap();
        prop_assert_eq!(Library::decode_all(&out).unwrap(), libraries);
        let mut longer = out.clone();
        longer.push(0);
        prop_assert!(Library::decode_all(&longer).is_err());
        if let Some((_, cut)) = out.split_last().filter(|_| out.len() > 4) {
            prop_assert!(Library::decode_all(cut).is_err());
        }
    }
}

#[test]
fn a_library_finds_its_functions_by_name() {
    let library = Library::new(
        b"lib".to_vec(),
        b"code".to_vec(),
        vec![
            Registered::new(b"one".to_vec(), Writes::May),
            Registered::new(b"two".to_vec(), Writes::Never),
        ],
    );
    assert_eq!(library.name(), b"lib");
    assert_eq!(library.code(), b"code");
    assert_eq!(
        library.function(b"two").map(Registered::writes),
        Some(Writes::Never)
    );
    assert_eq!(library.function(b"three"), None);
    let names: Vec<&[u8]> = library.functions().iter().map(Registered::name).collect();
    assert_eq!(names, [b"one".as_slice(), b"two"]);
}

#[test]
fn a_call_of_a_function_names_it() {
    let call = Call::function(digest(3), b"f".to_vec(), vec![b"k".to_vec()], Vec::new());
    assert_eq!(call.callee(), &Callee::Function(b"f".as_slice().into()));
    assert_eq!(call.slot(), Slot::of(b"k"));
    assert_eq!(
        Call::new(digest(3), Vec::new(), Vec::new()).callee(),
        &Callee::Script
    );
    assert_eq!(call.callee().language(), Language::Lua, "a library is Lua");
    assert_eq!(call.procedure_name(), None, "no procedure");
    assert_eq!(call.function_name(), Some(b"f".as_slice()), "the function");
    assert_eq!(
        Call::new(digest(3), Vec::new(), Vec::new()).function_name(),
        None,
        "a script calls none"
    );
}

#[test]
fn a_process_with_lines_registers_no_library() {
    interpreting();
    assert_eq!(
        register(b"code"),
        Err(Unregistered::Refused("ERR no libraries".to_owned()))
    );
}

#[test]
fn a_script_is_given_its_names_and_arguments() {
    interpreting();
    let mut state = KvState::default();
    assert_eq!(
        apply(&mut state, 1, call(&["k", "m"], Some("echo"))),
        called(1, "kmarg")
    );
}

type Living = std::collections::BTreeMap<Vec<u8>, (Vec<u8>, crate::lifetime::Lifetime)>;

fn living() -> Living {
    [
        (b"a".as_slice(), b"x".as_slice()),
        (b"a", b"y"),
        (b"b", b"z"),
    ]
    .iter()
    .map(|(name, rest)| {
        (
            group::key(name, rest),
            (b"v".to_vec(), crate::lifetime::Lifetime::Lasting),
        )
    })
    .collect()
}

#[test]
fn a_call_reads_only_within_the_keys_of_a_name_it_declares() {
    use std::ops::Bound::{Excluded, Included, Unbounded};

    use crate::command::script::Holding as _;

    let declaring = call(&["a"], None);
    let mut held = living();
    let mut keys = Declared::new(&declaring, None, (&mut held, Reading::default()));
    let (first, past) = (group::prefix(b"a"), group::end(b"a"));
    let x = group::key(b"a", b"x");
    assert_eq!(
        keys.held(&x).unwrap().map(|(value, _)| value),
        Some(b"v".to_vec())
    );
    assert_eq!(
        keys.keys_between(Included(&first), Excluded(&past))
            .unwrap(),
        vec![x.clone(), group::key(b"a", b"y")]
    );
    assert_eq!(
        keys.keys_between(Excluded(&x), Included(&x)).unwrap(),
        Vec::<Vec<u8>>::new()
    );
    assert_eq!(
        keys.count_between(Included(&first), Excluded(&past))
            .unwrap(),
        2
    );
    assert_eq!(
        keys.nth_between(Included(&first), Excluded(&past), 1)
            .unwrap(),
        Some(group::key(b"a", b"y"))
    );
    assert_eq!(
        keys.some_between(Included(&first), Excluded(&past), 1, 1)
            .unwrap(),
        [group::key(b"a", b"y")]
    );
    let within = (Included(first.as_slice()), Excluded(past.as_slice()));
    assert_eq!(
        keys.first_between(Order::Descending, within, 1).unwrap(),
        [group::key(b"a", b"y")]
    );
    // The session let the call at these, which it does not declare.
    let z = group::key(b"b", b"z");
    let beside = keys
        .beside(&[z.clone(), group::key(b"b", b"none")])
        .unwrap();
    let [Some((value, _lasting)), None] = beside.as_slice() else {
        panic!("{beside:?}")
    };
    assert_eq!(value, b"v");
    let span = Span::new(group::prefix(b"b"), End::Before(group::end(b"b"))).unwrap();
    let window = Window::new(span, Order::Ascending, Limit::entries(1));
    let windows = keys.windows(&[window], 1).unwrap();
    assert_eq!(windows, Some(vec![vec![(z, b"v".to_vec())]]));
    let (ok, strayed, _read) = keys.into_parts();
    assert!(ok.is_none() && strayed.is_none(), "nothing strayed");

    let (below, under) = (group::prefix(b"b"), group::end(b"b"));
    for (start, end) in [
        (Included(first.as_slice()), Included(past.as_slice())),
        (Included(first.as_slice()), Unbounded),
        (Unbounded, Excluded(past.as_slice())),
        (Included(below.as_slice()), Excluded(under.as_slice())),
    ] {
        let mut outside = Declared::new(&declaring, None, (&mut held, Reading::default()));
        assert!(
            outside.keys_between(start, end).is_err(),
            "{start:?}..{end:?}"
        );
        assert!(outside.count_between(start, end).is_err());
        assert!(outside.nth_between(start, end, 0).is_err());
        assert!(outside.some_between(start, end, 0, 1).is_err());
        let ahead = outside.first_between(Order::Ascending, (start, end), 1);
        assert!(ahead.is_err());
        assert!(outside.into_parts().1.is_some(), "strayed");
    }
    let mut past_it = Declared::new(&declaring, None, (&mut held, Reading::default()));
    assert!(
        past_it.held(&past).is_err(),
        "the first key past the name's"
    );
    assert_eq!(past_it.into_parts().1, Some(past.clone()));
    assert!(!declaring.declares(&past));
    assert!(declaring.declares(&first));
}

#[test]
fn a_call_reads_its_names_and_its_body_and_fits_where_they_lie() {
    let declaring = call(&["a", "b"], None);
    let slot = Slot::of(b"a");
    let reads = declaring.reads();
    assert!(reads.keys().contains(&declaring.body_key()), "its body");
    let list = declaring.bodies_key();
    assert!(!reads.keys().contains(&list));
    let body = declaring.body_key();
    assert!(
        body.starts_with(&list) && body != list,
        "right before the bodies"
    );
    assert!(list.starts_with(&slot.start()), "in the slot");
    let carrying = declaring.clone().with_body(b"get a".to_vec());
    assert!(carrying.reads().keys().contains(&list), "what it lets go");
    assert_eq!(reads.ranges().len(), 2, "each name");
    assert!(
        reads
            .ranges()
            .iter()
            .any(|range| range.contains(&group::key(b"b", b"x")))
    );
    let with_body = Span::new(slot.start(), End::Before(group::end(b"a"))).unwrap();
    assert!(with_body.contains(&declaring.body_key()));
    assert!(!declaring.fits(&Spans::from(&with_body)), "b lies outside");
    assert!(call(&["a"], None).fits(&Spans::from(&with_body)));
}

/// The digest of the body every procedure of these tests carries, or
/// would.
fn component() -> Digest {
    Digest::component(b"echo")
}

fn procedure(body: Option<&str>) -> Call {
    let call = Call::procedure(
        body.map_or_else(component, |body| Digest::component(body.as_bytes())),
        b"p".to_vec(),
        vec![b"k".to_vec()],
        vec![b"arg".to_vec()],
    );
    match body {
        Some(body) => call.with_body(body.as_bytes().to_vec()),
        None => call,
    }
}

#[test]
fn a_procedure_keeps_its_body_beside_the_keys() {
    interpreting();
    let call = procedure(Some("echo"));
    assert_eq!(call.callee(), &Callee::Wasm(b"p".as_slice().into()));
    assert_eq!(call.function_name(), None, "a procedure is no function");
    assert_eq!(
        call.callee().language(),
        Language::Wasm,
        "a component is Wasm"
    );
    let mut state = KvState::default();
    assert_eq!(
        apply(&mut state, 1, procedure(None)),
        Outcome::Aborted(Abort::Unscripted),
        "no body yet"
    );
    assert_eq!(apply(&mut state, 2, call), called(0, "karg"));
    assert_eq!(
        state.procedure(component()).as_deref(),
        Some(b"echo".as_slice())
    );
    assert!(
        state.is_empty().unwrap_or_else(|never| match never {}),
        "no key holds it"
    );
    assert_eq!(
        apply(&mut state, 3, procedure(None)),
        called(0, "karg"),
        "the kept body runs"
    );
}

#[test]
fn a_run_tells_the_body_it_keeps() {
    interpreting();
    let kept = |call: Call| {
        let state = KvState::default();
        let with = state.resolve(&call, state.now()).unwrap().unwrap();
        let ran = with.run(&call, Deadline::ZERO, &mut &state);
        let ran = ran.unwrap_or_else(|never| match never {}).unwrap();
        ran.keeps().map(<[u8]>::to_vec)
    };
    assert_eq!(kept(procedure(Some("echo"))), Some(b"echo".to_vec()));
    assert_eq!(
        kept(call(&["k"], Some("echo"))),
        None,
        "a script's is a key"
    );
}

#[test]
fn a_procedure_that_fails_or_strays_keeps_its_body_only_when_it_failed() {
    interpreting();
    let mut failed = KvState::default();
    let _failed = apply(&mut failed, 1, procedure(Some("fail")));
    assert_eq!(
        failed.procedure(Digest::component(b"fail")).as_deref(),
        Some(b"fail".as_slice())
    );
    let mut strayed = KvState::default();
    assert_eq!(
        apply(&mut strayed, 1, procedure(Some("stray"))),
        Outcome::Aborted(Abort::Undeclared(b"plain".to_vec()))
    );
    assert_eq!(
        strayed.procedure(Digest::component(b"stray")).as_deref(),
        None,
        "an aborted call keeps nothing"
    );
}

#[test]
fn kept_bodies_outlive_encoding_reopening_and_splits() {
    interpreting();
    let mut state = KvState::default();
    let _ran = apply(&mut state, 1, procedure(Some("echo")));
    let mut out = Vec::new();
    state
        .encode(&mut out)
        .unwrap_or_else(|error| panic!("{error}"));
    let decoded = KvState::decode(&mut Reader::new(&out)).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        decoded.procedure(component()).as_deref(),
        Some(b"echo".as_slice())
    );
    let mut head = Vec::new();
    state
        .encode_head(&mut head)
        .unwrap_or_else(|error| panic!("{error}"));
    let reopened = KvState::reopen(&mut Reader::new(&head), crate::state::Memory::default())
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        reopened.procedure(component()).as_deref(),
        Some(b"echo".as_slice())
    );
    let right = state
        .split_off(b"m", crate::state::Memory::default())
        .unwrap_or_else(|never| match never {});
    for half in [&state, &right] {
        assert_eq!(
            half.procedure(component()).as_deref(),
            Some(b"echo".as_slice()),
            "both halves"
        );
    }
}

#[test]
fn a_procedure_whose_body_is_not_of_its_digest_runs_and_keeps_nothing() {
    interpreting();
    // A digest no other test keeps a body of: the bodies of installed
    // apps are kept once for the whole process.
    let claimed = Digest::component(b"a body no test keeps");
    let lying = Call::procedure(claimed, b"p".to_vec(), vec![b"k".to_vec()], Vec::new())
        .with_body(b"set k v".to_vec());
    let mut state = KvState::default();
    assert_eq!(
        apply(&mut state, 1, lying),
        Outcome::Aborted(Abort::Misdigested)
    );
    assert_eq!(state.procedure(claimed).as_deref(), None);
    assert!(
        state.is_empty().unwrap_or_else(|never| match never {}),
        "nothing ran"
    );
}

#[test]
fn a_procedure_declares_the_keys_under_its_prefixes() {
    let call = |prefixes: &[&[u8]]| {
        Call::procedure(
            component(),
            b"p".to_vec(),
            prefixes.iter().map(|prefix| prefix.to_vec()).collect(),
            Vec::new(),
        )
    };
    let two = call(&[b"user:", b"item:"]);
    assert!(two.declares(b"user:7") && two.declares(b"item:"));
    assert!(!two.declares(b"user") && !two.declares(b"other"));
    let spans: Vec<Span> = two.spans().collect();
    let named = [("user:", "user;"), ("item:", "item;")];
    let named = named.map(|(start, end)| Span::new(start, End::Before(end.into())).unwrap());
    assert_eq!(spans, named, "the same keys");
    let reach = two.reach().unwrap();
    assert_eq!(
        (reach.first(), reach.last()),
        (b"item:".as_slice(), Some(b"user;".as_slice()))
    );
    assert_eq!(two.home(), b"item:".to_vec(), "the first key it may touch");
    assert!(two.declares_between(Included(b"user:a"), Excluded(b"user;")));
    assert!(!two.declares_between(Included(b"item:a"), Excluded(b"user:")));
    assert!(two.fits(&Spans::from(Span::FULL)), "no body among the keys");
    let left = Span::new(Vec::new(), End::Before(b"m".to_vec())).unwrap();
    assert!(!two.fits(&Spans::from(&left)), "user: lies past m");
    let whole = call(&[b""]);
    assert_eq!(whole.reach().unwrap().last(), None, "past every key");
    assert!(whole.declares(&[0xFF; 3]));
    assert!(whole.declares_between(Included(b"a"), Unbounded));
    assert!(whole.fits(&Spans::from(Span::FULL)) && !whole.fits(&Spans::from(&left)));
    let high = call(&[&[0xFF, 0xFF]]);
    assert!(high.declares(&[0xFF, 0xFF, 0]) && !high.declares(&[0xFF, 0xFE]));
    assert_eq!(call(&[]).home(), Vec::<u8>::new(), "the first shard's");
}

/// Up to three short names or prefixes, of few bytes: some begin others.
fn near() -> impl Strategy<Value = Vec<Vec<u8>>> {
    let byte = prop::sample::select(vec![0, b'/', b'a', 0xFF]);
    prop::collection::vec(prop::collection::vec(byte, 0..3), 0..3)
}

proptest! {
    /// A call may touch just the keys its spans hold, whatever it runs.
    #[test]
    fn a_call_declares_the_keys_of_its_spans(
        (declared, shared, tails) in (near(), near(), near()),
    ) {
        let app: AppName = "a".parse().unwrap();
        let other: AppName = "aa".parse().unwrap();
        let calls = [
            Call::new(component(), declared.clone(), Vec::new()),
            Call::procedure(component(), b"p".to_vec(), declared.clone(), Vec::new()),
            Call::app(app.clone(), b"p".to_vec(), declared.clone(), Vec::new())
                .with_shared(shared.clone()),
        ];
        let named = declared.iter().map(|name| group::prefix(name));
        let heads: Vec<_> = named
            .chain([app.area(), other.area(), Vec::new()])
            .chain(shared)
            .collect();
        let bodies = declared.iter().chain(&tails).chain([const { &Vec::new() }]);
        for (head, body) in heads.iter().flat_map(|head| bodies.clone().map(move |body| (head, body))) {
            let key = [head.as_slice(), body].concat();
            for call in &calls {
                let spanned = call
                    .spans()
                    .any(|span| span.holds(Included(&key), Included(&key)));
                prop_assert_eq!(call.declares(&key), spanned, "{:?} of {:?}", key, call);
            }
        }
    }
}

#[test]
fn a_transaction_that_holds_a_procedures_keys_holds_it_back() {
    let reads = procedure(None).reads();
    let read = |key: &[u8]| {
        reads.keys().contains(key) || reads.ranges().iter().any(|range| range.contains(key))
    };
    assert!(read(b"k") && read(b"kz"));
    assert!(!read(b"j"), "nothing but its keys");
    assert!(
        !read(&procedure(None).body_key()),
        "its body is beside the keys"
    );
}

mod ahead;
mod apps;
mod area;
mod awaiting;
mod beside;
mod mails;
mod rewriting;
mod rollout;
mod setup;
mod tried;
mod web;

#[test]
fn a_body_of_up_to_its_spaces_size_is_admitted() {
    interpreting();
    let most = 64 << 20;
    let sizes = Sizes::DEFAULT;
    assert_eq!(
        admit(Language::Wasm, &vec![0; most], &sizes),
        Ok(()),
        "the most"
    );
    let past = admit(Language::Wasm, &vec![0; most + 1], &sizes);
    assert!(
        matches!(past, Err(Unadmitted::Exceeds(_))),
        "a byte past it: {past:?}"
    );
    let small: Sizes = "body 4 code 4 functions 4 globals 4".parse().unwrap();
    assert_eq!(admit(Language::Wasm, &[0; 4], &small), Ok(()));
    assert!(admit(Language::Wasm, &[0; 5], &small).is_err());
}

#[test]
fn why_a_body_is_unadmitted_round_trips() {
    let small: Sizes = "body 1 code 1 functions 1 globals 1".parse().unwrap();
    let exceeds = small
        .admit(crate::command::install::Measure::Code(2))
        .unwrap_err();
    for unadmitted in [
        Unadmitted::Exceeds(exceeds),
        Unadmitted::Uninterpreted,
        Unadmitted::Unfit("the body is not Wasm".to_owned()),
    ] {
        let mut out = Vec::new();
        unadmitted.encode(&mut out).unwrap();
        assert_eq!(Unadmitted::decode(&mut Reader::new(&out)), Ok(unadmitted));
    }
    assert!(Unadmitted::decode(&mut Reader::new(&[3])).is_err());
    assert!(Unadmitted::decode(&mut Reader::new(&[2, 1, 0, 0, 0, 0xFF])).is_err());
}

/// What a call runs with says what it may do in the graph: not the same as
/// one that may do nothing there.
#[test]
fn what_a_call_runs_with_reaches_the_graph_as_it_is_told() {
    let none = Kept::new(None, Allowance::DEFAULT);
    let reads = none.clone().reaching(Some(Access::Read));
    let writes = none.clone().reaching(Some(Access::Write));
    assert_ne!(none, reads);
    assert_ne!(reads, writes);
    assert_eq!(writes.reaching(None), none);
}

#[test]
fn a_call_that_only_reads_searches_the_index_it_runs_with() {
    let kept = Kept::new(None, Allowance::DEFAULT).searching(echo());
    let found = |access| {
        let (state, mut graph) = (KvState::default(), Graphless);
        let mut holding = &state;
        let session = Session::new(Deadline::from_millis(1), &mut holding);
        kept.open(session, &mut graph, access).seek(&tea(1))
    };
    assert!(found(Access::Read).is_some());
    assert_eq!(found(Access::Write), None);
}

/// Keeps what comes to it.
#[derive(Debug, Default)]
struct Results(Mutex<Vec<Ended>>);

/// The question, the result and the fuel it took.
type Ended = (Vec<u8>, Option<(Arc<[u8]>, u64)>);

impl Working for Results {
    fn recall(&self, question: &[u8]) -> Recalled {
        let results = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let mut of = results.iter().filter(|(of, _)| of == question);
        let found =
            of.find_map(|(_, worked)| worked.as_ref().map(|(result, _)| Arc::clone(result)));
        drop(results);
        found.map_or(Recalled::Begun, Recalled::Kept)
    }

    fn end(&self, question: &[u8], worked: Option<(Arc<[u8]>, u64)>) {
        let mut results = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        results.push((question.to_vec(), worked));
    }
}

#[test]
fn a_call_that_only_reads_keeps_results_where_it_runs() {
    let results = Arc::new(Results::default());
    let none = Kept::new(None, Allowance::DEFAULT);
    let kept = none.clone().keeping(Arc::clone(&results).into());
    assert_ne!(kept, none);
    assert_eq!(kept, none.clone().keeping(Arc::clone(&results).into()));
    let another = none.keeping(Arc::new(Results::default()).into());
    assert!(kept.is(&kept.clone()) && !kept.is(&another), "elsewhere");
    let indexed = kept.clone().searching(echo());
    assert!(!kept.is(&indexed), "with an index");

    let (state, result) = (KvState::default(), || Arc::from(b"3".as_slice()));
    let works = |access| {
        let (mut graph, mut holding) = (Graphless, &state);
        let session = Session::new(Deadline::from_millis(1), &mut holding);
        let mut session = kept.open(session, &mut graph, access);
        let Ok(recalled) = session.recall(b"sum");
        if recalled == Recalled::Begun {
            session.write(WriteBatch::new().put("before", "0123456789"));
            assert_eq!(session.recall(b"part"), Ok(Recalled::Begun));
            session.write(WriteBatch::new().put("within", "01234"));
            session.end_work(b"part", None);
            session.end_work(b"sum", Some((result(), 7)));
        }
        (recalled, session.toll())
    };
    assert_eq!(works(Access::Write), (Recalled::Nowhere, 0));
    assert_eq!(works(Access::Read), (Recalled::Begun, 0), "told apart");
    assert_eq!(works(Access::Read), (Recalled::Kept(result()), 0));
    let left = results.0.lock().unwrap().split_off(0);
    let [part, (sum, Some((of, burned)))] = left.as_slice() else {
        panic!("two ended: {left:?}");
    };
    assert_eq!(part, &(b"part".to_vec(), None));
    assert_eq!((sum.as_slice(), of), (b"sum".as_slice(), &result()));
    assert_eq!(*burned, 7 + 10, "with what it moved, but for its part");
}

#[test]
fn results_are_of_a_version_of_an_app_and_of_what_it_may_read() {
    let app = |prefixes: &[&str]| {
        let shared = prefixes.iter().map(|prefix| prefix.as_bytes().to_vec());
        Call::app("shop".parse().unwrap(), Vec::new(), Vec::new(), Vec::new())
            .with_shared(shared.collect())
    };
    let of = |version| Kept::installed(None, Allowance::DEFAULT, digest(version));
    let owner = |kept: &Kept, call: &Call| kept.worker(call).unwrap();
    let own = owner(&of(1), &app(&[]));
    assert_eq!(owner(&of(1), &app(&[])), own);
    let others = [
        owner(&of(2), &app(&[])),
        owner(&of(1).reaching(Some(Access::Read)), &app(&[])),
        owner(&of(1), &app(&["ab", "c"])),
        owner(&of(1), &app(&["a", "bc"])),
        owner(&of(1), &app(&[]).within(Prefix::new(b"1"))),
        owner(&of(1), &app(&[]).within(Prefix::new(b"2"))),
    ];
    for (nth, other) in others.iter().enumerate() {
        assert_ne!(*other, own);
        assert!(!others.iter().skip(nth + 1).any(|later| later == other));
    }
    let none = Kept::new(None, Allowance::DEFAULT);
    assert_eq!(none.worker(&app(&[])), None, "of no version");
    assert_eq!(of(1).worker(&procedure(None)), None, "of no app");
}

/// A transaction that holds what it read beside the graph holds it back.
#[test]
fn what_a_call_read_beside_the_graph_is_among_its_reads() {
    let span = KeyRange::new(Included(b"d"), Excluded(b"e"));
    let ran = Ran {
        reply: Interpreted::Replied(Vec::new()),
        writes: WriteBatch::new(),
        keeps: None,
        stopped: None,
        asked: Asked::default(),
        burned: 0,
        read: ReadSet::new([b"b".to_vec(), b"c".to_vec()].into(), vec![span.clone()]),
        logged: super::Logged::default(),
        touches: Touches::default(),
        wanted: None,
    };
    let declared = call(&["a"], None).reads();
    let mut reads = declared.clone();
    ran.add_reads(&mut reads);
    let found: Vec<_> = reads.keys().difference(declared.keys()).collect();
    assert_eq!(found, [b"b", b"c"]);
    assert_eq!(reads.ranges(), [declared.ranges(), &[span]].concat());
}

/// A session tells what stretches beside the graph a call may read, whatever
/// the call declares.
#[test]
fn a_call_reads_stretches_that_it_does_not_declare() {
    let mut state = KvState::default();
    let batch = WriteBatch::new().put("d", "1").put("e", "2").put("f", "3");
    let written = state.apply(Version::new(1), Command::Kv(batch));
    assert_eq!(written, Ok(Outcome::Committed(Version::new(1))));
    let call = call(&["a"], None);
    let mut holding = &state;
    let mut declared = Declared::new(&call, None, (&mut holding, Reading::default()));
    let span = Span::new("d", End::Before(b"f".to_vec())).unwrap();
    let entry = |key: &str, value: &str| (key.into(), value.into());
    let found = vec![entry("d", "1"), entry("e", "2")];
    let windows = [Window::from(span)];
    assert_eq!(declared.windows(&windows, 2), Ok(Some(vec![found])));
    assert_eq!(declared.windows(&windows, 1), Ok(None), "too many");
}

/// Run away from its shards, a call that fails leaves the graph as it was.
#[test]
fn a_call_away_that_fails_changes_no_graph() {
    interpreting();
    let call = Call::app("shop".parse().unwrap(), Vec::new(), Vec::new(), Vec::new());
    let changes = |lines: &str| {
        let body = Some(Arc::from(lines.as_bytes()));
        let kept =
            Kept::installed(body, Allowance::DEFAULT, digest(7)).reaching(Some(Access::Write));
        let near = &mut |read: &GraphRead| {
            let has_room = matches!(read, GraphRead::Room(_));
            let empty = has_room.then_some(Ok(Found::Room { next: 0, bytes: 0 }));
            empty.ok_or(Abort::Ungraphed)
        };
        let ran = run_apart(&call, Deadline::ZERO, (&mut Scout::default(), near), &kept);
        let (ran, intents) = ran.unwrap().unwrap();
        (ran.is_done(), intents.additions().count())
    };
    assert_eq!(changes("node"), (true, 1));
    assert_eq!(changes("node\nnonsense"), (false, 0));
}

/// A call that only reads burns more than one that writes where its caller
/// alone waits for it.
#[test]
fn what_a_call_is_given_goes_by_its_access_and_by_who_waits_for_it() {
    interpreting();
    let given = |access: Access, awaited: fn(Kept, Access) -> Kept| {
        let shop = "shop".parse().unwrap();
        let call = Call::app(shop, Vec::new(), Vec::new(), Vec::new()).with_access(access);
        let body = Some(Arc::from(b"given".as_slice()));
        let kept = Kept::installed(body, Allowance::DEFAULT, digest(7));
        let kept = awaited(kept, access);
        let running = kept.running().unwrap();
        assert_eq!(
            (running.digest(), running.bytes()),
            (digest(7), b"given".as_slice())
        );
        let near = &mut |_: &GraphRead| Err(Abort::Ungraphed);
        let ran = run_apart(&call, Deadline::ZERO, (&mut Scout::default(), near), &kept);
        let (reply, ..) = ran.unwrap().unwrap().0.into_parts();
        let Interpreted::Replied(reply) = reply else {
            panic!("{reply:?}")
        };
        String::from_utf8(reply).unwrap()
    };
    let by_shard = |kept, _| kept;
    let by_caller = |kept: Kept, _| kept.aside(Whose::of("shop"));
    let answering = |kept: Kept, access| kept.answering(access, Whose::of("shop"));
    assert_eq!(given(Access::Read, by_shard), "1000000000 ByShard");
    let whose = format!("{:?}", super::Awaited::ByCaller(Whose::of("shop")));
    assert_eq!(
        given(Access::Read, by_caller),
        format!("1000000000 {whose}")
    );
    assert_eq!(
        given(Access::Read, answering),
        format!("5000000000 {whose}")
    );
    assert_eq!(
        given(Access::Write, answering),
        format!("1000000000 {whose}")
    );
}
