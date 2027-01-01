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

use oleaph_storage::{
    AppName, Call, Command, Deadline, Incoming, Install, Interpret as _, Interpreted, KvState,
    Language, Method, Outcome, Response, Sizes, Version, interpret_with,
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
        Self { state, version: 1 }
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
        self.version = self.version.saturating_add(1);
        let incoming = Incoming::new(method, target, Vec::new(), body.as_bytes().to_vec());
        let outcome = self
            .state
            .apply_at(
                Version::new(self.version),
                Deadline::from_millis(moment),
                Command::Call(Call::web(app(), &incoming).unwrap()),
            )
            .unwrap_or_else(|never| match never {});
        let Outcome::Called {
            reply: Interpreted::Replied(reply),
            burned,
            ..
        } = outcome
        else {
            panic!("{target}: no response: {outcome:?}");
        };
        let (status, _, said) = Response::try_from(reply.as_slice()).unwrap().into_parts();
        (status, String::from_utf8(said).unwrap(), burned)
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
                    (Method::Post, "/rooms/a", r#"{"by":"ann","text":"<hi>"}"#),
                    (Method::Get, "/rooms/a?page", ""),
                    (Method::Post, "/kept/k?word=a", ""),
                    (Method::Post, "/kept/k?word=b", ""),
                    (Method::Get, "/kept/k", ""),
                    (Method::Post, "/panic", ""),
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
