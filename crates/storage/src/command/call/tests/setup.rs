//! Setting an app up once, as the shard that holds its first key installs it.

use oleaph_codec::Reader;

use super::apps::{command, install, shop, version};
use super::{apply, called, interpreting};
use crate::Editions;
use crate::across::Deadline;
use crate::command::Command;
use crate::command::body::Digest;
use crate::command::call::Call;
use crate::command::install::{AppName, Config, Install, Lineup, Listed, Revision, Start};
use crate::command::kept::modules;
use crate::command::script::graphing::Bare;
use crate::command::txn::WriteBatch;
use crate::group;
use crate::outcome::{Abort, Outcome};
use crate::span::{End, Span, Spans};
use crate::state::{KvState, Sure as _};
use crate::version::Version;

/// An app whose setup writes `n` and whose calls read it.
const APP: &str = "setup set n first\nget n";

/// The setup of an app that starts at `body`, by the install `number`, which
/// is the revision too.
fn starting(body: &str, number: u64) -> Install {
    let digest = Digest::component(body.as_bytes());
    modules::keep(digest, body.as_bytes().into());
    Install::Setup {
        revision: Revision::new(number),
        app: shop(),
        editions: Editions::new(digest).at(Start::Starting(number)),
    }
}

/// A call of the shop on all of its keys.
fn call() -> Call {
    Call::app(shop(), b"p".to_vec(), Vec::new(), Vec::new())
}

/// The shop alone, at `editions` since `changes` changes.
fn listing(changes: u64, editions: Editions) -> Install {
    let apps = [(shop(), Listed::Recorded(editions))].into();
    Install::Versions(Lineup::new(Revision::new(changes), apps))
}

fn committed(version: u64) -> Outcome {
    Outcome::Committed(Version::new(version))
}

/// Whether the shop has its mark in `state`.
fn is_marked(state: &KvState) -> bool {
    state
        .latest()
        .get(&group::setup_of(shop().as_str()))
        .sure()
        .is_some()
}

/// How far the shop came in `state`.
fn start(state: &KvState) -> Option<Start> {
    let mut apps = state.apps();
    apps.find(|(app, _)| **app == shop())
        .map(|(_, editions)| editions.start())
}

//= docs/apps.md#set-an-app-up-once
//# It runs when a space installs the app for the first time, before the first
//# call.
//= docs/apps.md#set-an-app-up-once
//# The setup runs once. A new version does not run it again, nor does the same
//# app when it is uninstalled and installed again, as its data stays.
#[test]
fn a_setup_runs_once_before_any_call() {
    interpreting();
    let mut state = KvState::default();
    assert_eq!(install(&mut state, 1, version(APP)), committed(1));
    assert_eq!(apply(&mut state, 2, call()), called(1, "first"));
    assert!(is_marked(&state));

    let next = "setup set n second\nset n changed\nget n";
    assert_eq!(install(&mut state, 3, version(next)), committed(3));
    let _removed = install(&mut state, 4, Install::Removal(shop()));
    assert_eq!(install(&mut state, 5, version(APP)), committed(5));
    assert_eq!(
        apply(&mut state, 6, call()),
        called(5, "first"),
        "it was set up before, and its keys stayed"
    );
}

//= docs/apps.md#set-an-app-up-once
//# When it fails, the app is not installed, and nothing that it wrote is kept.
#[test]
fn a_setup_that_fails_leaves_nothing() {
    interpreting();
    let mut state = KvState::default();
    let fails = "setup set n first\nsetup nonsense";
    let failed = Outcome::Aborted(Abort::Unstarted(b"failed".to_vec()));
    assert_eq!(install(&mut state, 1, version(fails)), failed);
    assert_eq!(start(&state), None, "nor the app");
    assert!(state.is_empty().sure());
    assert_eq!(install(&mut state, 2, version(APP)), committed(2));
    assert_eq!(apply(&mut state, 3, call()), called(2, "first"));
}

#[test]
fn an_app_without_a_setup_is_never_set_up_later() {
    interpreting();
    let mut state = KvState::default();
    assert_eq!(install(&mut state, 1, version("get n")), committed(1));
    assert!(is_marked(&state));
    assert_eq!(install(&mut state, 2, version(APP)), committed(2));
    assert_eq!(apply(&mut state, 3, call()), called(2, ""));
}

#[test]
fn a_setup_is_told_its_config() {
    interpreting();
    let mut state = KvState::default();
    let config = |text: &[u8]| Install::Config {
        app: shop(),
        config: Config::new(text).unwrap(),
    };
    let told = |shard: &KvState| shard.configs().count();
    assert_eq!(install(&mut state, 1, config(b"JPY")), committed(1));
    let does = "setup config n\nget n";
    assert_eq!(install(&mut state, 2, version(does)), committed(2));
    assert_eq!(apply(&mut state, 3, call()), called(2, "JPY"));
    assert_eq!(told(&state), 1);

    let mut head = Vec::new();
    state.encode(&mut head).unwrap();
    let read = KvState::decode(&mut Reader::new(&head)).unwrap();
    let kept: Vec<_> = read
        .configs()
        .map(|(_, keeps)| String::from_utf8_lossy(keeps.bytes()).into_owned())
        .collect();
    assert_eq!(kept, ["JPY"]);

    let _none = install(&mut state, 4, config(b""));
    assert_eq!(told(&state), 0);
    let _again = install(&mut state, 5, config(b"JPY"));
    let _removed = install(&mut state, 6, Install::Removal(shop()));
    assert_eq!(told(&state), 0, "it goes with the app");
}

/// Applies `install` at `version` on a shard of the keys `held` alone.
fn on(state: &mut KvState, held: &Spans, version: u64, install: Install) -> Outcome {
    let mut graph = Bare::new(held.clone());
    let stamp = (Version::new(version), Deadline::ZERO);
    let applied = state.apply_beside(stamp, Command::Install(install), &mut graph, |_| {});
    applied.sure()
}

/// The keys up to `at`, and those from it on.
fn sides(at: &[u8]) -> [Spans; 2] {
    let left = Span::new(Vec::new(), End::Before(at.to_vec())).unwrap();
    let right = Span::new(at.to_vec(), End::Unbounded).unwrap();
    [left, right].map(Spans::from)
}

#[test]
fn an_app_that_starts_takes_calls_where_it_is_set_up() {
    interpreting();
    let [first, other] = sides(b"app/shop0");
    let mut holder = KvState::default();
    let mut waits = KvState::default();
    assert_eq!(on(&mut waits, &other, 1, starting(APP, 7)), committed(1));
    assert_eq!(start(&waits), Some(Start::Starting(7)));
    assert!(!is_marked(&waits));
    assert_eq!(
        apply(&mut waits, 2, call()),
        Outcome::Aborted(Abort::Starting)
    );
    assert_eq!(on(&mut holder, &first, 1, starting(APP, 7)), committed(1));
    assert_eq!(start(&holder), Some(Start::Running));
    assert_eq!(apply(&mut holder, 2, call()), called(1, "first"));

    // The meta shard hears of it, and tells the others.
    let running = listing(8, Editions::new(Digest::component(APP.as_bytes())));
    assert_eq!(on(&mut waits, &other, 3, running), committed(3));
    assert_eq!(apply(&mut waits, 4, call()), called(3, ""));
}

#[test]
fn a_shard_that_got_the_mark_does_not_set_the_app_up_again() {
    interpreting();
    let mut state = KvState::default();
    assert_eq!(install(&mut state, 1, version(APP)), committed(1));
    assert_eq!(install(&mut state, 2, starting(APP, 8)), committed(2));
    assert_eq!(start(&state), Some(Start::Running));
    let clears = version("set n other");
    let _changed = install(&mut state, 3, clears);
    let _wrote = apply(&mut state, 4, call());
    assert_eq!(install(&mut state, 5, starting(APP, 9)), committed(5));
    assert_eq!(apply(&mut state, 6, call()), called(5, "other"));
}

#[test]
fn a_failed_start_keeps_the_version_before() {
    interpreting();
    let mut state = KvState::default();
    let before = listing(1, Editions::new(Digest::component(b"echo")));
    let _legacy = install(&mut state, 1, before);
    assert!(!is_marked(&state), "the meta shard says that it runs");
    let failed = install(&mut state, 2, starting("setup nonsense", 3));
    assert_eq!(
        failed,
        Outcome::Aborted(Abort::Unstarted(b"failed".to_vec()))
    );
    let kept: Vec<_> = state.apps().map(|(_, editions)| editions.live()).collect();
    assert_eq!(kept, [Digest::component(b"echo")]);
}

#[test]
fn records_older_than_the_shards_set_no_app_up() {
    interpreting();
    let mut state = KvState::default();
    let none = |changes| Install::Versions(Lineup::new(Revision::new(changes), [].into()));
    let _none = install(&mut state, 1, none(3));
    // The body may be gone since.
    assert_eq!(
        install(&mut state, 2, starting(APP, 2)),
        Outcome::Aborted(Abort::Uninstalled)
    );
    assert_eq!(start(&state), None);
    assert!(!is_marked(&state));
    assert_eq!(install(&mut state, 3, starting(APP, 4)), committed(3));
    assert_eq!(start(&state), Some(Start::Running));
    assert_eq!(state.revision(), Revision::new(3), "it may have others yet");
}

#[test]
fn only_the_shard_says_that_an_app_is_set_up() {
    interpreting();
    let mut state = KvState::default();
    let put = |key: Vec<u8>| Command::Kv(WriteBatch::new().put(key, "1"));
    let guarded = Outcome::Aborted(Abort::Guarded);
    assert_eq!(
        command(&mut state, 1, put(group::setup_of(shop().as_str()))),
        guarded
    );
    assert_eq!(
        command(&mut state, 2, put(b"app/a/b.".to_vec())),
        committed(2)
    );

    let _app = install(&mut state, 3, version("put app/cart. 1"));
    let grants = Install::Grants {
        app: shop(),
        grants: "write:app/".parse().unwrap(),
    };
    let _granted = install(&mut state, 4, grants);
    let writing = call().with_shared(vec![b"app/".to_vec()]);
    assert_eq!(
        apply(&mut state, 5, writing),
        Outcome::Aborted(Abort::Ungranted)
    );
}

#[test]
fn erasing_an_app_has_it_set_up_again() {
    interpreting();
    let mut state = KvState::default();
    let _app = install(&mut state, 1, version(APP));
    let _erased = install(&mut state, 2, Install::Erasure(shop()));
    assert!(state.is_empty().sure());
    let other: AppName = "shop-x".parse().unwrap();
    assert!(
        other.area() < group::setup_of(shop().as_str()),
        "no app lies between"
    );
    assert_eq!(install(&mut state, 3, version(APP)), committed(3));
    assert_eq!(apply(&mut state, 4, call()), called(3, "first"));
}

#[test]
fn a_setup_touches_no_key_that_is_on_another_shard() {
    interpreting();
    let [first, other] = sides(b"app/shop/m");
    let away = Abort::Unstarted(Abort::Ungraphed.to_string().into_bytes());
    for touches in [
        "setup put app/shop/n 1",
        "setup read app/shop/n",
        "setup leave app/shop/n 1",
    ] {
        let mut holder = KvState::default();
        let install = starting(touches, 7);
        assert_eq!(
            on(&mut holder, &first, 1, install.clone()),
            Outcome::Aborted(away.clone()),
            "{touches}"
        );
        assert_eq!(start(&holder), None);
        assert_eq!(on(&mut holder, &other, 2, install), committed(2));
    }
    let mut holder = KvState::default();
    let near = starting("setup put app/shop/a 1", 7);
    assert_eq!(on(&mut holder, &first, 1, near), committed(1));
    assert_eq!(start(&holder), Some(Start::Running));
}
