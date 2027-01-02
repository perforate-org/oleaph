//! Apps written in JS: `tests/js-guest/app.ts`, a Hono handler and the
//! procedures that take what it sends, built by `tests/js-guest/build.sh`,
//! and `tests/js-node/app.ts`, an Express app written as for Node, built by
//! `tests/js-node/build.sh`.
#![cfg(feature = "js-guest")]
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::missing_assert_message,
    clippy::shadow_unrelated,
    reason = "test code: a failure should panic with context"
)]

use std::num::NonZeroU32;
use std::sync::Arc;

use base64::Engine as _;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use oleaph_data::{Path, Standard};
use oleaph_gql::{Granting, Permit, Right, Selected, Whom};
use oleaph_grants::Grants;
use oleaph_objects::{Secret, VoucherId};
use oleaph_shard::{Applied, Shard, ShardState};
use oleaph_storage::{
    Abort, Access, Allowance, AppName, Body, CDN_CACHE_CONTROL, Call, Caller, Chance, Command,
    Config, Deadline, Digest, Face, Fetched, Header, Hit, Incoming, Install, Interpreted,
    KEPT_WHILE, KEPT_WHILE_READ, Kept, KvState, Language, Level, LogEntry, Method, Noted,
    OutcallId, Outcalled, Outcome, Place, Request, Response, Said, Scribe, Searched, Seek, Seeking,
    Sure as _, UNSENT, Unanswered, Version, WriteBatch, group,
};
use oleaph_wasm::{Limits, Wasm};

use rounds::{Served, served};

#[path = "rounds/served.rs"]
mod rounds;

/// The app `tests/js-guest/build.sh` built.
fn js_guest() -> Vec<u8> {
    std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/js-guest.wasm")).unwrap()
}

/// The Express app `tests/js-node/build.sh` built.
fn js_node() -> Vec<u8> {
    std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/js-node.wasm")).unwrap()
}

/// Runs components with the memory a node gives them, `instances` at once.
fn wasm(instances: u32) -> Wasm {
    let memory = Limits::default().memory();
    Wasm::new(Limits::new(memory, NonZeroU32::new(instances).unwrap())).unwrap()
}

fn interpreting() {
    let wasm = wasm(4);
    let _given = oleaph_storage::interpret_with(Language::Wasm, Arc::new(wasm));
}

fn js() -> AppName {
    "js".parse().unwrap()
}

/// A shard that installed the JS app as `js`.
fn installed() -> KvState {
    installed_as(js_guest())
}

/// A shard that installed `body` as `js`.
fn installed_as(body: Vec<u8>) -> KvState {
    let mut state = KvState::default();
    install(&mut state, 1, body);
    state
}

/// Installs `body` as `js` at `version`.
fn install(state: &mut KvState, version: u64, body: Vec<u8>) {
    interpreting();
    let install = Install::App { app: js(), body };
    applied(state, version, Command::Install(install));
}

/// Applies `command` at `version`, and has it commit.
fn applied(state: &mut KvState, version: u64, command: Command) {
    let version = Version::new(version);
    let outcome = state
        .apply(version, command)
        .unwrap_or_else(|never| match never {});
    assert_eq!(outcome, Outcome::Committed(version));
}

#[test]
fn an_app_sets_itself_up_with_its_config() {
    interpreting();
    let install = |config: &[u8]| {
        let mut state = KvState::default();
        let config = Install::Config {
            app: js(),
            config: Config::new(config).unwrap(),
        };
        let _told = state
            .apply(Version::new(1), Command::Install(config))
            .sure();
        let body = js_guest();
        let install = Command::Install(Install::App { app: js(), body });
        let ended = state.apply(Version::new(2), install).sure();
        (ended, state)
    };
    let (ended, mut state) = install(br#"{"count":41}"#);
    assert_eq!(ended, Outcome::Committed(Version::new(2)));
    assert_eq!(get(&mut state, 3, "/count"), (200, "41".to_owned()));
    let (ended, state) = install(br#"{"count":-1}"#);
    let why = b"a count is not negative".to_vec();
    assert_eq!(ended, Outcome::Aborted(Abort::Unstarted(why)));
    assert_eq!(state.apps().count(), 0);
}

fn called(state: &mut KvState, (version, moment): (u64, u64), call: Call) -> Interpreted {
    let outcome = state
        .apply_at(
            Version::new(version),
            Deadline::from_millis(moment),
            Command::Call(call),
        )
        .unwrap_or_else(|never| match never {});
    let Outcome::Called { reply, .. } = outcome else {
        panic!("not called: {outcome:?}");
    };
    reply
}

/// The status and body `method` on `target` with `body` answers.
fn visit(
    state: &mut KvState,
    (version, moment): (u64, u64),
    (method, target, body): (Method, &str, &str),
) -> (u16, String) {
    let incoming = Incoming::new(method, target, Vec::new(), body.as_bytes().to_vec());
    let (status, _, body) = answered(state, (version, moment), &incoming);
    (status, body)
}

/// The status, header fields and body `incoming` is answered with.
fn answered(
    state: &mut KvState,
    (version, moment): (u64, u64),
    incoming: &Incoming,
) -> (u16, Vec<Header>, String) {
    let reply = called(state, (version, moment), Call::web(js(), incoming).unwrap());
    let Interpreted::Replied(bytes) = reply else {
        panic!(
            "no response: {}",
            match &reply {
                Interpreted::Failed(said) | Interpreted::Replied(said) =>
                    String::from_utf8_lossy(said).into_owned(),
                other => format!("{other:?}"),
            }
        );
    };
    let (status, fields, body) = Response::try_from(bytes.as_slice()).unwrap().into_parts();
    (status, fields, String::from_utf8_lossy(&body).into_owned())
}

/// The value of the field `name` among `fields`, as text.
fn field<'a>(fields: &'a [Header], name: &str) -> Option<&'a str> {
    fields
        .iter()
        .find(|(given, _)| given.eq_ignore_ascii_case(name))
        .map(|(_, value)| std::str::from_utf8(value).unwrap())
}

fn get(state: &mut KvState, version: u64, target: &str) -> (u16, String) {
    visit(state, (version, 1_000), (Method::Get, target, ""))
}

//= docs/apps.md#change-the-data-an-app-keeps
//# A call that reads one of them before that gets it from `up`.
#[test]
fn an_app_reads_the_format_from_before_and_writes_its_newest() {
    let mut state = KvState::default();
    let waits = oleaph_data::Map::<String, u64>::named("waits");
    let key = [js().area(), waits.key(&"ann".to_owned())].concat();
    // Only the app writes its area once it is installed.
    let before = WriteBatch::new().put(key.clone(), b"3".to_vec());
    applied(&mut state, 1, Command::Kv(before));
    install(&mut state, 2, js_guest());
    for (version, said) in [(3, "3000 6000"), (4, "6000 12000")] {
        let told = visit(&mut state, (version, 1_000), (Method::Post, "/waits", ""));
        assert_eq!(told, (200, said.to_owned()));
    }
    let told = visit(&mut state, (5, 1_000), (Method::Post, "/waits/more", ""));
    assert_eq!(told, (409, "Refused: refused: not-an-integer".to_owned()));
    let held = state.get(&key).unwrap_or_else(|never| match never {});
    assert_eq!(held.as_deref(), Some(b"\xC1\x0212000".as_slice()));
}

/// A volume of 16 MiB is the largest that an app changes: that takes no more than
/// what each call has of memory and fuel.
#[test]
fn an_app_changes_a_large_volume_and_what_its_own_types_keep() {
    let mut state = KvState::default();
    let dump = Path::named("dump").holding::<u32, Vec<u8>>(Standard::Volume);
    let guests = Path::named("guests").kind("tally").name("of");
    let guests = guests.holding::<String, u64>(Standard::Map);
    let of_app = |key: &[u8]| [js().area().as_slice(), key].concat();
    let pages = 4096_u32;
    let extent = [&[1], pages.to_le_bytes().as_slice(), &[0; 4]].concat();
    let before = WriteBatch::new()
        .put(of_app(dump.prefix()), extent)
        .put(of_app(&guests.key(&"ann".to_owned())), b"3".to_vec());
    let before = (0..pages).fold(before, |batch, page| {
        batch.put(of_app(&dump.key(&page)), vec![7; 4096])
    });
    applied(&mut state, 1, Command::Kv(before));
    install(&mut state, 2, js_guest());
    let mut changed =
        |version, method| visit(&mut state, (version, 1_000), (method, "/changed", ""));
    assert_eq!(changed(3, Method::Get), (200, "8,7,8,7 6".to_owned()));
    assert_eq!(changed(4, Method::Post), (200, "8,1,8,7 6".to_owned()));
    assert_eq!(changed(5, Method::Get), (200, "8,1,8,7 6".to_owned()));
}

#[test]
fn a_hono_app_answers_its_routes() {
    let mut state = installed();
    assert_eq!(get(&mut state, 2, "/"), (200, "hello".to_owned()));
    assert_eq!(
        get(&mut state, 3, "/users/42?q=x"),
        (200, r#"{"id":"42","q":"x"}"#.to_owned())
    );
    assert_eq!(get(&mut state, 4, "/nowhere").0, 404);
    let echoed = visit(&mut state, (5, 1_000), (Method::Post, "/echo", "posted"));
    assert_eq!(echoed, (200, "posted".to_owned()));
}

#[test]
fn a_hono_app_answers_with_a_stream_whole() {
    let mut state = installed();
    let streamed = get(&mut state, 2, "/stream");
    assert_eq!(streamed, (200, "one two three".to_owned()));
}

#[test]
fn a_js_app_says_numbers_and_dates_in_its_languages() {
    let mut state = installed();
    for (version, target, said) in [
        (2, "/said", "¥1,980 January 1, 1970 1,234.5"),
        (3, "/said?in=ja-JP", "￥1,980 1970年1月1日 1,234.5"),
        (4, "/said?in=fr", "¥1,980 January 1, 1970 1,234.5"),
    ] {
        assert_eq!(get(&mut state, version, target), (200, said.to_owned()));
    }
}

#[test]
fn a_js_app_has_what_its_engine_lacks_of_the_web() {
    let mut state = installed();
    let standard = r#"[true,false,"set",true,"imported"]"#;
    assert_eq!(get(&mut state, 2, "/standard").1, standard);
}

#[test]
fn a_js_app_asks_the_host_in_its_calls_and_not_while_it_is_built() {
    let mut state = installed();
    let built = r#"[0,true,"crypto.randomUUID","get","query",36]"#;
    assert_eq!(get(&mut state, 2, "/built").1, built);
    let mut state = installed_as(js_node());
    let hello = get(&mut state, 2, "/files").1;
    assert_eq!(get(&mut state, 3, "/built").1, hello);
}

#[test]
fn an_app_answers_head_as_get_without_the_body() {
    for app in [js_guest(), js_node()] {
        let mut state = installed_as(app);
        let get = Incoming::new(Method::Get, "/", Vec::new(), Vec::new());
        let (_, got, _) = answered(&mut state, (2, 1_000), &get);
        let head = Incoming::new(Method::Head, "/", Vec::new(), Vec::new());
        let (status, fields, body) = answered(&mut state, (3, 1_000), &head);
        assert_eq!((status, body.as_str()), (200, ""));
        assert!(field(&got, "content-type").is_some());
        assert_eq!(field(&fields, "content-type"), field(&got, "content-type"));
    }
}

#[test]
fn a_post_writes_the_apps_area_and_a_get_only_reads_it() {
    let mut state = installed();
    let post =
        |shard: &mut KvState, version| visit(shard, (version, 1_000), (Method::Post, "/count", ""));
    assert_eq!(post(&mut state, 2), (200, "1".to_owned()));
    assert_eq!(post(&mut state, 3), (200, "2".to_owned()));
    assert_eq!(get(&mut state, 4, "/count"), (200, "2".to_owned()));
    assert_eq!(
        state
            .get(b"app/js/counts\x00\x01count\x00\x01")
            .unwrap()
            .as_deref(),
        Some(b"2".as_slice()),
        "in the app's area, as oleaph-data lays the map out"
    );
    assert_eq!(
        get(&mut state, 5, "/add"),
        (403, "Refused: refused: read-only".to_owned()),
        "a GET may not write"
    );
}

#[test]
fn a_page_says_which_tags_it_is_kept_by_and_what_they_hold() {
    let mut state = installed();
    let says = |shard: &mut KvState, version, query: &str| {
        let incoming = Incoming::new(Method::Get, &format!("/kept{query}"), vec![], vec![]);
        let (status, fields, body) = answered(shard, (version, 1_000), &incoming);
        assert_eq!((status, body.as_str()), (200, "page"));
        [KEPT_WHILE, CDN_CACHE_CONTROL].map(|name| field(&fields, name).map(str::to_owned))
    };
    let item = b"oleaph.tags\x00\x01item:1\x00\x01".as_slice();
    let list = b"oleaph.tags\x00\x01\xe4\xb8\x80\xe8\xa6\xa7\x00\x01".as_slice();
    let encoded = |bytes: &[u8]| BASE64_URL_SAFE_NO_PAD.encode(bytes);
    let [item_said, list_said] = [item, list].map(encoded);
    let both = "?tag=item:1&tag=%E4%B8%80%E8%A6%A7&tag=item:1";
    assert_eq!(
        says(&mut state, 2, both),
        [Some(format!("{item_said}, {list_said}")), None],
        "each tag once, and none was changed"
    );
    let mut change = |version, now, tags: &str| {
        let change = (Method::Post, &*format!("/kept?{tags}"), "");
        let changed = visit(&mut state, (version, now), change);
        assert_eq!(changed, (200, "changed".to_owned()));
        let held = state.get(&[b"app/js/", item].concat()).unwrap().unwrap();
        str::from_utf8(&held).unwrap().parse::<i64>().unwrap()
    };
    let first = change(3, 1_000, "tag=item:1&tag=item:1");
    let second = change(4, 1_001, "tag=item:1&tag=item:1");
    let steps = [first, second - first];
    assert!(
        steps.iter().all(|step| (1..=1 << 20).contains(step)),
        "once each call: {steps:?}"
    );
    assert_ne!(first, second - first, "each time by another number");
    let number = encoded(second.to_string().as_bytes());
    assert_eq!(
        says(&mut state, 5, &format!("{both}&maxAge=60")),
        [
            Some(format!("{item_said}={number}, {list_said}")),
            Some("max-age=60".to_owned())
        ]
    );
    assert_eq!(
        says(&mut state, 6, "?maxAge=60&swr=30"),
        [
            None,
            Some("max-age=60, stale-while-revalidate=30".to_owned())
        ]
    );
    assert_eq!(says(&mut state, 7, "?swr=30"), [None, None]);
    let while_read = || Some(KEPT_WHILE_READ.to_owned());
    assert_eq!(says(&mut state, 8, ""), [while_read(), None]);
    assert_eq!(
        says(&mut state, 9, "?until=changed&tag=item:1&maxAge=60"),
        [while_read(), Some("max-age=60".to_owned())]
    );
}

//= docs/daemons.md#calling-an-app
//# The app sees which daemon called
#[test]
fn a_hono_app_reads_who_called_and_the_calls_moment() {
    let mut state = installed();
    assert_eq!(
        get(&mut state, 2, "/caller"),
        (200, r#"{"kind":"anonymous"}"#.to_owned())
    );
    let bot = Caller::Daemon("bot".parse().unwrap());
    for (caller, said) in [
        (Caller::Shard, r#"{"kind":"shard"}"#),
        (bot, r#"{"kind":"daemon","daemon":"bot"}"#),
    ] {
        let incoming = Incoming::new(Method::Get, "/caller", Vec::new(), Vec::new());
        let call = Call::web(js(), &incoming).unwrap().by(caller);
        let Interpreted::Replied(bytes) = called(&mut state, (3, 1_000), call) else {
            panic!("no response");
        };
        let (_, _, body) = Response::try_from(bytes.as_slice()).unwrap().into_parts();
        assert_eq!(body, said.as_bytes());
    }
    assert_eq!(
        visit(&mut state, (4, 1_234_567), (Method::Get, "/now", "")),
        (200, "1234567 1234567".to_owned()),
        "Date.now and the host's clock read the moment"
    );
}

#[test]
fn a_hono_app_draws_what_nobody_knows_ahead_from_crypto_alone() {
    let drawn = |chance, path| {
        let mut state = ShardState::new(Shard::first(), installed());
        let get = Incoming::new(Method::Get, path, Vec::new(), Vec::new());
        let at = (Version::new(2), Deadline::ZERO);
        let command = (Command::Call(Call::web(js(), &get).unwrap()), chance);
        let Ok(Applied::Data(outcome)) = state.apply_drawing(at, command, |_| {}) else {
            panic!("the shard holds the app");
        };
        outcome
    };
    let [first, second] = [[1; 32], [2; 32]].map(Chance::Drawn);
    assert_eq!(drawn(first, "/drawn"), drawn(first, "/drawn"));
    assert_ne!(drawn(first, "/drawn"), drawn(second, "/drawn"));
    let without = drawn(Chance::Missing, "/drawn");
    assert_eq!(without, Outcome::Aborted(Abort::Undrawn));
    let random = drawn(Chance::Missing, "/random");
    assert_eq!(
        random,
        drawn(first, "/random"),
        "Math.random waits for none"
    );
    assert!(matches!(random, Outcome::Called { .. }), "{random:?}");
}

#[test]
fn a_hono_apps_randomness_is_the_same_on_every_replica() {
    let random = |moment| {
        let mut state = installed();
        visit(&mut state, (2, moment), (Method::Get, "/random", ""))
    };
    assert_eq!(random(1_000), random(1_000));
    assert_ne!(random(1_000), random(2_000));
}

#[test]
fn a_hono_app_sets_a_timer_whose_firing_its_procedure_takes() {
    let mut state = installed();
    assert_eq!(
        visit(&mut state, (2, 1_000), (Method::Post, "/later", "5000")),
        (200, "set".to_owned())
    );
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
    assert_eq!(reply, Interpreted::Replied(b"later 10".to_vec()));
    assert_eq!(get(&mut state, 4, "/count"), (200, "10".to_owned()));
}

#[test]
fn a_range_reads_the_first_entries_from_either_end() {
    let mut state = installed();
    let mut list = |version, path| visit(&mut state, (version, 1_000), (Method::Post, path, ""));
    assert_eq!(list(2, "/list"), (200, "ann bob".to_owned()));
    assert_eq!(list(3, "/list?reverse"), (200, "cat bob".to_owned()));
}

//= docs/app-data.md#map
//# A map is sorted by its keys, so it also gives its two ends and clears a
//# part of itself
#[test]
fn a_map_gives_its_ends_and_deletes_a_range() {
    let mut state = installed();
    let mut post = |version, path| visit(&mut state, (version, 1_000), (Method::Post, path, ""));
    let _listed = (post(2, "/list"), post(3, "/count"));
    let ends = r#"[["ann","count"],["ann","count"],[1,1],[]]"#;
    assert_eq!(post(4, "/ends"), (200, ends.to_owned()));
}

//= docs/app-data.md#many-entries-at-once-in-javascript
//# `getMany` and `putMany` do in one step what `get` and `put` would do once
//# for each entry.
#[test]
fn many_entries_are_put_and_got_at_once() {
    let mut state = installed();
    let mut ask = |at, method, path| visit(&mut state, at, (method, path, ""));
    let said = |said: &str| (200, said.to_owned());
    let put = ask((2, 1_000), Method::Post, "/many?lives=50");
    assert_eq!(put, said(r#"["3","undefined","1"]"#));
    let expired = ask((3, 1_050), Method::Get, "/many");
    assert_eq!(expired, said(r#"["undefined","2"]"#));
}

//= docs/app-data.md#set
//# each post has a set of its own
#[test]
fn a_set_and_a_cell_are_apart_for_each_key() {
    let mut state = installed();
    let mut ask = |version, method, path| visit(&mut state, (version, 1_000), (method, path, ""));
    let said = |said: &str| (200, said.to_owned());
    let bob = "/like/p1/bob";
    assert_eq!(
        ask(2, Method::Post, bob),
        said(r#"[true,true,["bob"],"1"]"#)
    );
    let ann = ask(3, Method::Post, "/like/p1/ann");
    assert_eq!(ann, said(r#"[true,true,["ann","bob"],"2"]"#));
    let again = ask(4, Method::Post, bob);
    assert_eq!(again, said(r#"[false,true,["ann","bob"],"3"]"#));
    let other = ask(5, Method::Post, "/like/p2/bob");
    assert_eq!(other, said(r#"[true,true,["bob"],"1"]"#));
    assert_eq!(ask(6, Method::Delete, bob), said("[true]"));
    assert_eq!(ask(7, Method::Delete, bob), said("[false]"));
}

//= docs/app-data.md#volume
//# read and written at any byte
#[test]
fn a_volume_is_read_and_written_at_any_byte() {
    let mut state = installed();
    let mut post =
        |version, path, body| visit(&mut state, (version, 1_000), (Method::Post, path, body));
    let wrote = post(2, "/volume/4093/4095", "abcdef");
    assert_eq!(wrote, (200, "cdef\0\0".to_owned()));
    assert_eq!(post(3, "/volume/0/4094", "xy"), (200, "bc".to_owned()));
    let (_, said) = post(4, "/volume/8190/0", "xyz");
    assert!(said.starts_with("RangeError: 3 bytes from 8190"), "{said}");
}

#[test]
fn a_journal_and_a_queue_go_on_from_call_to_call() {
    let mut state = installed();
    let mut post =
        |version, path, body| visit(&mut state, (version, 1_000), (Method::Post, path, body));
    let said = |said: &str| (200, said.to_owned());
    assert_eq!(
        post(2, "/records/1", r#"["a","b","c"]"#),
        said(r#"[0,[[0,"a"],[1,"b"],[2,"c"]],["a"],2]"#)
    );
    assert_eq!(
        post(3, "/records/9", r#"["d","e"]"#),
        said(r#"[3,[[1,"b"],[2,"c"],[3,"d"],[4,"e"]],["b","c","d","e"],0]"#)
    );
}

#[test]
fn a_limit_turns_away_the_one_who_asks_too_often() {
    let mut state = installed();
    let mut post = |at, who| visit(&mut state, at, (Method::Post, who, ""));
    let yes = |left| (200, format!(r#"{{"ok":true,"left":{left}}}"#));
    let no = |after| (429, format!(r#"{{"ok":false,"retryAfter":{after}}}"#));
    assert_eq!(post((2, 1_000), "/limited/ann"), yes(1));
    assert_eq!(post((3, 1_400), "/limited/ann"), yes(0));
    assert_eq!(post((4, 1_500), "/limited/ann"), no(500));
    assert_eq!(post((5, 1_500), "/limited/bob"), yes(1), "nobody else is");
    assert_eq!(post((6, 1_999), "/limited/ann"), no(1));
    assert_eq!(post((7, 2_000), "/limited/ann"), yes(0), "in time");
}

#[test]
fn an_app_says_how_often_each_may_ask_it() {
    interpreting();
    let body = js_guest();
    let body = Body::new(Digest::component(&body), &body, Allowance::DEFAULT);
    let limits = oleaph_storage::limits(Language::Wasm, body).unwrap();
    let said = "100 60000 address POST /limited/:any\n";
    assert_eq!(limits.to_string(), said);
}

//= docs/app-data.md#values-that-expire
//# After that time the key holds nothing
#[test]
fn a_value_put_to_expire_lives_until_then() {
    let mut state = installed();
    let mut post = |at, body| visit(&mut state, at, (Method::Post, "/lend", body));
    assert_eq!(post((2, 1_000), "50"), (200, "0".to_owned()));
    assert_eq!(post((3, 1_049), ""), (200, "1".to_owned()), "it lives");
    assert_eq!(post((4, 1_050), ""), (200, "0".to_owned()), "and is gone");
    assert_eq!(post((5, 2_000), "0.5"), (200, "0".to_owned()));
    assert_eq!(post((6, 2_000), ""), (200, "1".to_owned()), "rounded up");
    for (version, wrong) in (7..).zip(["-1", "NaN", "Infinity"]) {
        let (_, said) = post((version, 3_000), wrong);
        assert!(said.starts_with("RangeError: expiresIn"), "{said}");
    }
}

/// An index that finds one note at the end of the keys it is asked for.
#[derive(Debug)]
struct Index;

impl Seeking for Index {
    fn seek(&self, seek: &Seek) -> Option<Vec<Hit>> {
        let key = [seek.span().start(), b"ann\0\x01"].concat();
        let text = format!("{} of {}", seek.query(), seek.most());
        Some(vec![Hit::new(key, 1, text, 9)])
    }
}

#[test]
fn a_hono_app_searches_where_the_node_keeps_an_index() {
    let state = installed();
    let body = js_guest();
    let digest = Digest::component(&body);
    let kept = Kept::installed(Some(body.into()), Allowance::DEFAULT, digest);
    let found = |index| {
        let incoming = Incoming::new(Method::Get, "/find/tea", Vec::new(), Vec::new());
        let call = Call::web(js(), &incoming).unwrap();
        let ran =
            kept.clone()
                .searching(index)
                .run(&call, Deadline::from_millis(1_000), &mut &state);
        let (reply, ..) = ran.unwrap().unwrap().into_parts();
        let Interpreted::Replied(bytes) = reply else {
            panic!("no response: {reply:?}");
        };
        let (status, _, body) = Response::try_from(bytes.as_slice()).unwrap().into_parts();
        (status, String::from_utf8_lossy(&body).into_owned())
    };
    assert_eq!(
        found(Searched::from(Arc::new(Index))),
        (
            200,
            r#"[{"key":"ann","passage":1,"text":"tea of 2","score":"9"}]"#.to_owned()
        )
    );
    assert_eq!(
        found(Searched::NONE),
        (409, "Refused: refused: unindexed".to_owned())
    );
}

/// What firing the timer `(set, index)` at `moment` replies, applied at `version`.
fn fire(
    state: &mut KvState,
    (version, moment): (u64, u64),
    (set, index): (u64, u32),
) -> Interpreted {
    let id = OutcallId::new(Version::new(set), index);
    let outcome = state
        .apply_at(
            Version::new(version),
            Deadline::from_millis(moment),
            Command::Outcalled(Outcalled::fired(id)),
        )
        .unwrap_or_else(|never| match never {});
    let Outcome::Called { reply, .. } = outcome else {
        panic!("not called: {outcome:?}");
    };
    reply
}

#[test]
fn a_job_runs_every_period_until_it_is_stopped() {
    let mut state = installed();
    let start = (Method::Post, "/jobs/tick/start", "");
    assert_eq!(
        visit(&mut state, (2, 1_000), start),
        (200, "true".to_owned())
    );
    assert_eq!(
        visit(&mut state, (3, 1_000), start),
        (200, "true".to_owned()),
        "started already: no second timer"
    );
    let set = |said: &str| Interpreted::Replied(said.as_bytes().to_vec());
    // The first tick, due a period on, sets the run (0) and the next tick (1).
    assert_eq!(fire(&mut state, (4, 2_000), (2, 0)), set("set"));
    assert_eq!(fire(&mut state, (5, 2_000), (4, 0)), set("ran"));
    assert_eq!(get(&mut state, 6, "/count"), (200, "2000".to_owned()));
    // A tick late by more than a period skips to the next moment due.
    assert_eq!(fire(&mut state, (7, 4_500), (4, 1)), set("set"));
    assert_eq!(fire(&mut state, (8, 4_500), (7, 0)), set("ran"));
    assert_eq!(get(&mut state, 9, "/count"), (200, "5000".to_owned()));
    let stop = (Method::Post, "/jobs/tick/stop", "");
    assert_eq!(
        visit(&mut state, (10, 4_600), stop),
        (200, "false".to_owned())
    );
    assert_eq!(fire(&mut state, (11, 5_000), (7, 1)), set("stopped"));
    // Started again, the old generation's timers stay stopped.
    assert_eq!(
        visit(&mut state, (12, 5_000), start),
        (200, "true".to_owned())
    );
    assert_eq!(fire(&mut state, (13, 6_000), (12, 0)), set("set"));
}

#[test]
fn a_job_that_fails_fails_its_run_alone() {
    let mut state = installed();
    let start = (Method::Post, "/jobs/fail/start", "");
    assert_eq!(
        visit(&mut state, (2, 1_000), start),
        (200, "true".to_owned())
    );
    let set = |said: &str| Interpreted::Replied(said.as_bytes().to_vec());
    assert_eq!(fire(&mut state, (3, 2_000), (2, 0)), set("set"));
    assert_eq!(
        fire(&mut state, (4, 2_000), (3, 0)),
        Interpreted::Failed(b"the job failed".to_vec())
    );
    assert_eq!(
        fire(&mut state, (5, 3_000), (3, 1)),
        set("set"),
        "the next tick comes"
    );
}

/// What the room answers `events` on the connection `id` with: the
/// extension it speaks and the events.
fn in_room(
    state: &mut KvState,
    version: u64,
    (id, events): (&str, &str),
) -> (Option<String>, String) {
    let headers = vec![
        (
            "content-type".into(),
            b"application/websocket-events".to_vec(),
        ),
        ("connection-id".into(), id.as_bytes().to_vec()),
    ];
    let incoming = Incoming::new(Method::Post, "/room", headers, events.as_bytes().to_vec());
    let (status, fields, body) = answered(state, (version, 1_000), &incoming);
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        field(&fields, "content-type"),
        Some("application/websocket-events")
    );
    (
        field(&fields, "sec-websocket-extensions").map(str::to_owned),
        body,
    )
}

#[test]
fn a_js_app_answers_websocket_events_with_grip() {
    let mut state = installed();
    let subscribe = r#"c:{"type":"subscribe","channel":"room"}"#;
    let (grip, said) = in_room(&mut state, 2, ("a", "OPEN\r\n"));
    assert_eq!(grip.as_deref(), Some("grip"));
    assert_eq!(
        said,
        format!("OPEN\r\nTEXT 27\r\n{subscribe}\r\nTEXT 11\r\nm:welcome, 1 here\r\n")
    );
    let (_, said) = in_room(&mut state, 3, ("b", "OPEN\r\n"));
    assert!(said.ends_with("m:welcome, 2 here\r\n"), "{said}");
    let (_, said) = in_room(&mut state, 4, ("a", "TEXT 2\r\nhi\r\n"));
    let published = r#"c:{"type":"publish","channel":"room","content":"HI"}"#;
    assert_eq!(said, format!("TEXT 34\r\n{published}\r\n"));
    let (_, said) = in_room(&mut state, 5, ("b", "DISCONNECT\r\n"));
    assert_eq!(said, "");
    let (_, said) = in_room(&mut state, 6, ("c", "OPEN\r\n"));
    assert!(said.ends_with("m:welcome, 2 here\r\n"), "b left: {said}");
}

/// What `command`, applied at `version`, publishes: each message with its
/// channel.
fn published(state: &mut KvState, version: u64, command: Command) -> Vec<(String, Said)> {
    let mut told = Vec::new();
    let _outcome = state
        .apply_noting(
            Version::new(version),
            Deadline::from_millis(5_000),
            command,
            |noted| {
                if let Noted::Published(_, published) = noted {
                    told.push((published.channel().to_owned(), published.said().clone()));
                }
            },
        )
        .unwrap_or_else(|never| match never {});
    told
}

#[test]
fn a_js_app_publishes_from_its_handler_and_its_procedures() {
    let mut state = installed();
    let post = |target: &str, body: &str| {
        let incoming = Incoming::new(Method::Post, target, Vec::new(), body.into());
        Command::Call(Call::web(js(), &incoming).unwrap())
    };
    assert_eq!(
        published(&mut state, 2, post("/say", "hi")),
        [("room".to_owned(), Said::Text("hi".into()))]
    );
    assert_eq!(published(&mut state, 3, post("/later", "1")), []);
    let fired = Outcalled::fired(OutcallId::new(Version::new(3), 0));
    assert_eq!(
        published(&mut state, 4, Command::Outcalled(fired)),
        [("room".to_owned(), Said::Bytes(b"rang 10".as_slice().into()))],
        "a timer's procedure"
    );
    let (status, body) = get(&mut state, 5, "/say");
    assert_eq!(status, 403, "a query may not: {body}");
}

#[test]
fn a_procedure_that_throws_fails_with_what_it_threw() {
    let mut state = installed();
    let fail = Call::app(js(), b"fail".to_vec(), Vec::new(), Vec::new());
    assert_eq!(
        called(&mut state, (2, 1_000), fail),
        Interpreted::Failed(b"no".to_vec())
    );
    let none = Call::app(js(), b"none".to_vec(), Vec::new(), Vec::new());
    assert_eq!(
        called(&mut state, (3, 1_000), none),
        Interpreted::Failed(b"no such procedure".to_vec())
    );
}

/// Has the calls of this process leave what there is to be logged, and
/// keeps none of it.
#[derive(Debug)]
struct Forgetful;

impl Scribe for Forgetful {
    fn log(&self, _place: Place, _app: &AppName, _entry: LogEntry) {}
}

/// The engine counts too, and throws before it is stopped.
#[test]
fn a_js_function_that_goes_too_deep_throws() {
    let mut state = installed();
    let ways = [
        ("plain", 50_000),
        ("mapped", 20_000),
        ("sorted", 150),
        ("written", 150),
    ];
    for (at, (way, least)) in (2_u64..).zip(ways) {
        let (status, said) = get(&mut state, at, &format!("/deep/{way}"));
        let (deep, why) = said.split_once(' ').unwrap();
        assert_eq!((status, why), (200, "too much recursion"), "{way}");
        assert!(deep.parse::<u32>().unwrap() > least, "{way}: {deep}");
    }
}

#[test]
fn what_a_js_app_says_on_its_console_is_logged() {
    let scribe: Arc<dyn Scribe> = Arc::new(Forgetful);
    oleaph_storage::log_with(Arc::downgrade(&scribe)).unwrap();
    let mut state = installed();
    let mut told = Vec::new();
    let asked = Incoming::new(Method::Get, "/print", Vec::new(), Vec::new());
    let call = Command::Call(Call::web(js(), &asked).unwrap());
    let now = Deadline::from_millis(1_000);
    let _answered = state.apply_noting(Version::new(2), now, call, |noted| {
        if let Noted::Logged(_, entry) = noted {
            let lines = entry.lines().iter();
            told.extend(lines.map(|line| (line.level(), line.text().to_owned())));
        }
    });
    let said = [
        (Level::Info, "out {\"of\":1}"),
        (Level::Warn, "two"),
        (Level::Warn, "lines"),
        (Level::Error, "err"),
        (Level::Debug, "ann has 5"),
        (Level::Info, r#"{"user":{"id":5},"left":0}"#),
    ];
    assert_eq!(told, said.map(|(level, text)| (level, text.to_owned())));
}

#[test]
fn a_js_app_meets_the_web_as_one_and_says_its_cards() {
    interpreting();
    let bytes = js_guest();
    let body = Body::new(Digest::component(&bytes), &bytes, Allowance::DEFAULT);
    assert_eq!(oleaph_storage::face(Language::Wasm, body), Face::Handler);
    let cards = oleaph_storage::catalog(Language::Wasm, body).unwrap();
    let names: Vec<_> = cards.iter().map(oleaph_storage::Card::name).collect();
    assert_eq!(names, ["rang"]);
}

//= docs/apps.md#oleaph-apps
//# A call that writes runs on every replica alike, as part of applying the
//# write.
#[test]
fn each_call_burns_the_same_fuel() {
    let burned = || {
        let mut state = installed();
        let _said = get(&mut state, 2, "/users/1");
        state.usage().map(|(_, spent)| spent.fuel()).sum::<u64>()
    };
    let first = burned();
    assert!(first > 0);
    assert_eq!(first, burned(), "the same on every replica");
}

#[test]
fn js_apps_share_their_engines_code() {
    let dir = tempfile::tempdir().unwrap();
    let wasm = wasm(1);
    wasm.keep_compiled_in(dir.path());
    let one = js_guest();
    // Another app: the same, but for a note at its end.
    let mut other = one.clone();
    other.extend_from_slice(&[0, 5, 4]);
    other.extend_from_slice(b"note");
    let sizes = oleaph_storage::Sizes::DEFAULT;
    assert_eq!(
        oleaph_storage::Interpret::admit(&wasm, &one, &sizes),
        Ok(())
    );
    assert_eq!(
        oleaph_storage::Interpret::admit(&wasm, &other, &sizes),
        Ok(())
    );
    let kept: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    let codes = kept
        .iter()
        .filter(|name| name.starts_with("oleaph-code-h"))
        .count();
    assert_eq!(codes, 1, "one engine's code for both: {kept:?}");
    assert_eq!(
        kept.len(),
        4,
        "each app's own part, and the engine for GQL both carry: {kept:?}"
    );
}

#[test]
fn an_express_app_answers_as_on_node() {
    let mut state = installed_as(js_node());
    assert_eq!(
        get(&mut state, 2, "/"),
        (200, "hello from express".to_owned())
    );
    assert_eq!(
        get(&mut state, 3, "/users/42?q=x"),
        (200, r#"{"id":"42","q":"x"}"#.to_owned())
    );
    let (missing, said) = get(&mut state, 4, "/nowhere");
    assert_eq!(missing, 404);
    assert!(
        said.contains("Cannot GET /nowhere"),
        "Express says so: {said}"
    );
    let json = vec![("content-type".into(), b"application/json".to_vec())];
    let posted = Incoming::new(Method::Post, "/echo", json, br#"{"a":1}"#.to_vec());
    let (status, fields, body) = answered(&mut state, (5, 1_000), &posted);
    assert_eq!((status, body.as_str()), (201, r#"{"got":{"a":1}}"#));
    assert_eq!(
        field(&fields, "content-type"),
        Some("application/json; charset=utf-8")
    );
    assert_eq!(field(&fields, "content-length"), Some("15"));
}

#[test]
fn an_express_app_redirects_and_sets_cookies() {
    let mut state = installed_as(js_node());
    let away = Incoming::new(Method::Get, "/away", Vec::new(), Vec::new());
    let (status, fields, _) = answered(&mut state, (2, 1_000), &away);
    assert_eq!(status, 302);
    assert_eq!(field(&fields, "location"), Some("/"));
    assert_eq!(field(&fields, "set-cookie"), Some("seen=yes; Path=/"));
    assert_eq!(get(&mut state, 3, "/nothing"), (204, String::new()));
}

#[test]
fn a_native_addon_fails_to_load_and_its_package_falls_back() {
    let mut state = installed_as(js_node());
    assert_eq!(
        get(&mut state, 2, "/native"),
        (200, "ERR_OLEAPH_NATIVE_ADDON".to_owned())
    );
}

#[test]
fn an_express_app_writes_the_apps_area_and_a_get_only_reads_it() {
    let mut state = installed_as(js_node());
    let post =
        |shard: &mut KvState, version| visit(shard, (version, 1_000), (Method::Post, "/count", ""));
    assert_eq!(post(&mut state, 2), (200, "1".to_owned()));
    assert_eq!(post(&mut state, 3), (200, "2".to_owned()));
    assert_eq!(get(&mut state, 4, "/count"), (200, "2".to_owned()));
}

#[test]
fn an_express_app_serves_the_files_it_was_built_with() {
    let mut state = installed_as(js_node());
    let css = Incoming::new(Method::Get, "/static/css/site.css", Vec::new(), Vec::new());
    let (status, fields, body) = answered(&mut state, (2, 1_000), &css);
    assert_eq!((status, body.as_str()), (200, "body { color: teal; }\n"));
    assert_eq!(
        field(&fields, "content-type"),
        Some("text/css; charset=utf-8")
    );
    let tag = field(&fields, "etag").unwrap().to_owned();
    let again = vec![("if-none-match".into(), tag.into_bytes())];
    let fresh = Incoming::new(Method::Get, "/static/css/site.css", again, Vec::new());
    assert_eq!(answered(&mut state, (3, 1_000), &fresh).0, 304);
    let ranged = vec![("range".into(), b"bytes=0-4".to_vec())];
    let part = Incoming::new(Method::Get, "/static/hello.txt", ranged, Vec::new());
    let (status, _, body) = answered(&mut state, (4, 1_000), &part);
    assert_eq!((status, body.as_str()), (206, "hello"));
    assert_eq!(get(&mut state, 5, "/static/missing.txt").0, 404);
    assert_eq!(
        get(&mut state, 6, "/files"),
        (200, "hello from a file\n".to_owned())
    );
}

#[test]
fn an_express_app_writes_files_in_its_area_and_a_get_only_reads_them() {
    let mut state = installed_as(js_node());
    let json = || vec![("content-type".into(), b"application/json".to_vec())];
    let note = |name: &str, text: &str| {
        let target = format!("/notes/{name}");
        Incoming::new(
            Method::Post,
            &target,
            json(),
            format!(r#"{{"text":"{text}"}}"#).into_bytes(),
        )
    };
    assert_eq!(answered(&mut state, (2, 1_000), &note("a", "one")).0, 201);
    assert_eq!(answered(&mut state, (3, 1_000), &note("b", "two")).0, 201);
    assert_eq!(
        get(&mut state, 4, "/notes"),
        (200, r#"[["a.txt","one"],["b.txt","two"]]"#.to_owned())
    );
    let (refused, said) = get(&mut state, 5, "/notes/a/again");
    assert_eq!(refused, 500);
    assert!(said.contains("EROFS"), "a GET may not write: {said}");
    assert_eq!(
        get(&mut state, 6, "/notes"),
        (200, r#"[["a.txt","one"],["b.txt","two"]]"#.to_owned())
    );
}

#[test]
fn express_and_hono_apps_share_their_engines_code() {
    let dir = tempfile::tempdir().unwrap();
    let wasm = wasm(1);
    wasm.keep_compiled_in(dir.path());
    let sizes = oleaph_storage::Sizes::DEFAULT;
    for body in [js_guest(), js_node()] {
        assert_eq!(
            oleaph_storage::Interpret::admit(&wasm, &body, &sizes),
            Ok(())
        );
    }
    let kept: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    let codes = kept
        .iter()
        .filter(|name| name.starts_with("oleaph-code-h"))
        .count();
    assert_eq!(codes, 1, "one engine's code for both: {kept:?}");
}

/// What `command` comes to on `state`, a shard that keeps a graph.
fn done(state: &mut ShardState, version: u64, command: Command) -> Outcome {
    let applied = state.apply_noting(
        Version::new(version),
        Deadline::from_millis(1_000),
        command,
        |_| {},
    );
    let Applied::Data(outcome) = applied.sure() else {
        panic!("a command of the data")
    };
    outcome
}

/// What the JS app's procedure `ask` says of the query `text`, when it may do
/// `access`.
fn asked(state: &mut ShardState, version: u64, (access, text): (Access, &str)) -> Interpreted {
    let args = vec![text.as_bytes().to_vec(), b"ann".to_vec()];
    replied(
        state,
        version,
        access,
        Call::app(js(), "ask".into(), Vec::new(), args),
    )
}

/// What the JS app says to `call`, which may do `access`.
fn replied(state: &mut ShardState, version: u64, access: Access, call: Call) -> Interpreted {
    let call = call.with_access(access);
    let outcome = done(state, version, Command::Call(call));
    let Outcome::Called { reply, .. } = outcome else {
        panic!("not called: {outcome:?}");
    };
    reply
}

/// A shard whose JS app may change its graph.
fn granted() -> ShardState {
    granted_to("write-graph")
}

/// A shard whose JS app is granted `grants`.
fn granted_to(grants: &str) -> ShardState {
    interpreting();
    let mut state = ShardState::default();
    let grants = grants.parse().unwrap();
    for (version, install) in [
        (
            1,
            Install::App {
                app: js(),
                body: js_guest(),
            },
        ),
        (2, Install::Grants { app: js(), grants }),
    ] {
        let installed = done(&mut state, version, Command::Install(install));
        assert_eq!(installed, Outcome::Committed(Version::new(version)));
    }
    state
}

#[test]
fn a_js_app_changes_the_graph_by_its_names_without_a_query() {
    let mut state = granted();
    let mut tell = |version, access, procedure: &str| {
        let call = Call::app(js(), procedure.into(), Vec::new(), Vec::new());
        replied(&mut state, version, access, call)
    };
    let told = |said: &str| Interpreted::Replied(said.as_bytes().to_vec());
    let seen = concat!(
        r#"{"labels":["Keeper"],"follows":["Moss"],"followers":["ann"],"#,
        r#""edges":[["FOLLOWS",{"since":"2026n"}]],"degree":1,"#,
        r#""path":["ann","Moss"],"none":true,"back":["ann"],"#,
        r#""has":[true,false],"asked":[{"k":"ann","m":"Moss"}],"#,
        r#""merged":[true,"1n"],"removed":[1,true,false],"gone":[null,"ann"]}"#,
    );
    assert_eq!(tell(3, Access::Write, "graph"), told(seen));
    assert_eq!(
        tell(4, Access::Write, "failing"),
        told(r#"["node-not-found","invalid-argument","constraint-violation"]"#)
    );
    let Interpreted::Failed(why) = tell(5, Access::Read, "graph") else {
        panic!("a query changes nothing")
    };
    let why = String::from_utf8(why).unwrap();
    assert!(why.contains("may not write"), "{why}");
}

#[test]
fn a_js_app_finds_and_changes_a_part_of_the_graph_alone() {
    let mut state = granted();
    let call = Call::app(js(), "part".into(), Vec::new(), Vec::new());
    let wanted = concat!(
        r#"{"follows":["cid"],"blocks":false,"members":[{"members":"2n"}],"inner":true,"#,
        r#""refused":["constraint-violation","constraint-violation","node-not-found"],"#,
        r#""removed":[false,true],"left":1}"#,
    );
    let said = replied(&mut state, 3, Access::Write, call);
    assert_eq!(said, Interpreted::Replied(wanted.as_bytes().to_vec()));
}

#[test]
fn a_js_app_asks_sql_of_the_engine_it_carries() {
    let mut state = granted();
    let call = Call::app(js(), "tables".into(), Vec::new(), Vec::new());
    let wanted = concat!(
        r#"{"columns":["name","since"],"#,
        r#""rows":[{"name":"north","since":"2020n"},{"name":"south","since":"2020n"}],"#,
        r#""asked":[{"many":"2n"}],"refused":"invalid-argument"}"#,
    );
    let said = replied(&mut state, 3, Access::Write, call);
    assert_eq!(said, Interpreted::Replied(wanted.as_bytes().to_vec()));
}

#[test]
fn a_js_app_has_temporal_and_gives_it_to_a_query() {
    let mut state = granted();
    let call = Call::app(js(), "dated".into(), Vec::new(), Vec::new());
    let said = replied(&mut state, 3, Access::Read, call);
    let wanted = concat!(
        r#"[[{"day":"2027-02-28","zoned":"2026-12-25T09:30:00+09:00[+09:00]"}],"#,
        r#"["UTC",true],["RangeError","RangeError"]]"#
    );
    assert_eq!(said, Interpreted::Replied(wanted.as_bytes().to_vec()));
}

#[test]
fn a_js_app_asks_gql_of_the_engine_it_carries() {
    let mut state = granted();
    let text = "RETURN $name AS name, $at + 1 AS next, [1, null] AS some";
    let told = |said: &str| Interpreted::Replied(said.as_bytes().to_vec());
    let people = "MATCH (p:Person) RETURN p.name AS name";
    assert_eq!(
        asked(&mut state, 3, (Access::Read, text)),
        told(
            r#"{"columns":["name","next","some"],"rows":[{"name":"ann","next":"8n","some":["1n",null]}]}"#
        )
    );
    assert_eq!(
        asked(&mut state, 4, (Access::Read, people)),
        told(r#"{"columns":["name"],"rows":[]}"#),
        "an empty graph"
    );
    let insert = "INSERT (p:Person {name: $name}) RETURN p.name AS name";
    let Interpreted::Failed(why) = asked(&mut state, 5, (Access::Read, insert)) else {
        panic!("a query changes nothing")
    };
    let why = String::from_utf8(why).unwrap();
    assert!(why.contains("may not write"), "{why}");
    let ann = told(r#"{"columns":["name"],"rows":[{"name":"ann"}]}"#);
    assert_eq!(asked(&mut state, 6, (Access::Write, insert)), ann);
    assert_eq!(asked(&mut state, 7, (Access::Read, people)), ann);
}

#[test]
fn a_js_app_works_its_results_out_apart() {
    let mut state = granted();
    let call = Call::app(js(), "cached".into(), Vec::new(), Vec::new());
    let wanted = concat!(
        r#"{"fans":["another","bigint",["ann"]],"lists":[0,1],"caller":"who called","#,
        r#""times":["the time","something random","something random","the time"],"#,
        r#""writes":"read-only"}"#,
    );
    let said = replied(&mut state, 3, Access::Write, call);
    assert_eq!(said, Interpreted::Replied(wanted.as_bytes().to_vec()));
}

#[test]
fn a_js_app_asks_for_answers_that_may_be_kept() {
    let mut state = granted();
    let asked = |state: &mut ShardState, version, query: &str| {
        let args = vec![query.as_bytes().to_vec()];
        let call = Call::app(js(), "kept".into(), Vec::new(), args);
        replied(state, version, Access::Read, call)
    };
    let told = |said: &str| Interpreted::Replied(said.as_bytes().to_vec());
    let people = "MATCH (p:Person) RETURN COUNT(*) AS n";
    let none = told(r#"[[{"n":"0n"}],[{"n":"0n"}],[{"n":"0n"}]]"#);
    assert_eq!(asked(&mut state, 3, people), none);
    let insert = "INSERT (:Person {name: 'ann'})";
    assert_eq!(asked(&mut state, 4, insert), told(r#""rejected""#));
}

#[test]
fn a_js_app_keeps_objects_and_vouches_for_them() {
    let mut state = granted_to("write:objects/");
    let id = Secret::from_bytes(&[7; 16]).unwrap().id();
    let shared = vec![
        b"objects/_/pictures".to_vec(),
        b"objects/pictures/".to_vec(),
    ];
    let args = vec![id.as_bytes().to_vec()];
    let call = Call::app(js(), "objects".into(), Vec::new(), args).with_shared(shared);
    let Interpreted::Replied(said) = replied(&mut state, 3, Access::Write, call) else {
        panic!("no reply")
    };
    let said: serde_json::Value = serde_json::from_slice(&said).unwrap();
    let expected = serde_json::json!({
        "none": "no-such-bucket",
        "put": {
            "size": "5n", "contentType": "text/plain", "etag": 34,
            "metadata": {"by": "ann"}, "created": "1000n",
        },
        "head": "application/octet-stream",
        "get": "hello",
        "missing": [null, null],
        "again": "exists",
        "listed": [["a", "b"], ["b"], ["b"], ["a"]],
        "short": "unvouchable",
    });
    assert_eq!(said, expected);
    let opened = |key: &str| VoucherId::opening(&key.parse().unwrap());
    let revoked = VoucherId::from_bytes(&[0; 32]).unwrap();
    let recorded = [id, opened("a"), opened("b"), revoked].map(|id| {
        let key = format!("objects/pictures/g/{id}");
        state.kv().get(key.as_bytes()).unwrap().is_some()
    });
    assert_eq!(recorded, [true, true, false, false]);
}

#[test]
fn a_js_app_tells_its_caller_what_they_may_see() {
    let mut state = granted();
    let insert = "INSERT (:Person {name: $name}), (:Person {name: 'bob'})";
    let _inserted = asked(&mut state, 3, (Access::Write, insert));
    let seen = |state: &mut ShardState, version| {
        let text = "MATCH (p:Person WHERE p.name = $name) RETURN count(*) AS n";
        let args = vec![text.as_bytes().to_vec(), b"ann".to_vec()];
        let call = Call::app(js(), "seen".into(), Vec::new(), args);
        replied(state, version, Access::Read, call)
    };
    let told = |said: &str| Interpreted::Replied(said.as_bytes().to_vec());
    let all = told(r#"{"rows":[{"n":"1n"}],"count":[{"n":"2n"}]}"#);
    assert_eq!(seen(&mut state, 4), all, "nobody said who sees what");

    let people = Selected::Nodes("Person".parse().unwrap());
    let grant = Granting::Grant {
        to: Whom::Everyone,
        permits: vec![Permit::new(people, Right::See)],
    };
    let grants = Grants::default().after(&grant).unwrap();
    let kept = grants.encode().unwrap().unwrap();
    let batch = WriteBatch::new().put(group::grants(), kept);
    let _granted = done(&mut state, 5, Command::Kv(batch));
    let none = told(r#"{"rows":[{"n":"0n"}],"count":[{"n":"2n"}]}"#);
    assert_eq!(seen(&mut state, 6), none, "but not what they are called");
}

/// The app `tests/js-guest/fetch.ts`, which `tests/js-guest/build.sh` builds.
fn js_fetch() -> Vec<u8> {
    std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/js-fetch.wasm")).unwrap()
}

/// Answers the path it is asked for.
#[expect(clippy::unnecessary_wraps, reason = "what a server answers")]
fn echoed(request: &Request) -> Fetched {
    let path = request.url().strip_prefix("http://s").unwrap();
    Ok(Response::new(200, Vec::new(), path.as_bytes().to_vec()))
}

/// What `method` on `target` comes to, whose requests `server` answers.
fn fetched(
    (state, version): (&mut KvState, u64),
    (method, target): (Method, &str),
    server: impl Fn(&Request) -> Fetched,
) -> Served {
    let incoming = Incoming::new(method, target, Vec::new(), Vec::new());
    let call = Call::web(js(), &incoming).unwrap().told_apart([1; 16]);
    served((state, version), &call, server)
}

#[test]
fn an_app_calls_other_servers_with_fetch() {
    let mut state = installed_as(js_fetch());
    let one = (Method::Get, "/one?at=http://s");
    let came = fetched((&mut state, 2), one, echoed);
    assert_eq!(came.said(), (200, "200 /hello?b=2&a=%2F1 250".to_owned()));
    let there = |_: &Request| {
        let there = vec![("location".into(), b"http://s/there".to_vec())];
        Ok(Response::new(302, there, Vec::new()))
    };
    let moved = fetched((&mut state, 3), one, there);
    assert_eq!((moved.counts(), moved.said().0), (vec![1], 200));
    assert!(moved.said().1.starts_with("302 "), "{}", moved.said().1);
    let all = (Method::Get, "/all?at=http://s");
    let many = fetched((&mut state, 4), all, echoed);
    let said = r#"["/n/0","/n/1","/n/2","/n/3","/n/4"]"#;
    assert_eq!(
        (many.counts(), many.said()),
        (vec![5], (200, said.to_owned()))
    );
    let refused = (Method::Get, "/refused?at=http://s");
    let failed = fetched((&mut state, 5), refused, |_| Err(Unanswered::Forbidden));
    assert!(
        failed.said().1.starts_with("TypeError"),
        "{}",
        failed.said().1
    );
    let incoming = Incoming::new(Method::Get, one.1, Vec::new(), Vec::new());
    let unsent = Call::web(js(), &incoming).unwrap();
    let reply = called(&mut state, (6, 1_000), unsent);
    assert_eq!(reply, Interpreted::Failed(UNSENT.to_vec()));
}

#[test]
fn a_timer_fires_in_its_turn_among_the_answers() {
    let mut state = installed_as(js_fetch());
    for (version, most, said) in [
        (2, 200, "AbortError 200"),
        (3, 300, "answered 250"),
        (4, 600_000, "answered 250"),
    ] {
        let target = format!("/within?at=http://s&most={most}");
        let came = fetched((&mut state, version), (Method::Get, &target), echoed);
        assert_eq!(came.said(), (200, said.to_owned()));
    }
    let again = (Method::Get, "/again?at=http://s");
    let busy = |request: &Request| {
        let status = if request.url() == "http://s/3" {
            200
        } else {
            503
        };
        Ok(Response::new(status, Vec::new(), Vec::new()))
    };
    let came = fetched((&mut state, 5), again, busy);
    assert_eq!(
        (came.counts(), came.said()),
        (vec![1; 3], (200, "3 2250".to_owned()))
    );
}

#[test]
fn what_an_app_wrote_before_it_paid_is_there_once_it_has() {
    let mut state = installed_as(js_fetch());
    let claim = (Method::Post, "/claim/a1?by=ann&at=http://s");
    let declined = |_: &Request| Ok(Response::new(402, Vec::new(), Vec::new()));
    let unpaid = fetched((&mut state, 2), claim, declined);
    assert_eq!(unpaid.said(), (402, "not paid".to_owned()));
    let came = fetched((&mut state, 3), claim, echoed);
    assert_eq!(came.said(), (200, "yours".to_owned()));
    let [[paid]] = [came.rounds()[0].as_slice()] else {
        panic!("once: {:?}", came.rounds());
    };
    assert_eq!((paid.method(), paid.url()), (Method::Post, "http://s/pay"));
    let late = fetched((&mut state, 4), claim, echoed);
    assert_eq!((late.counts(), late.said().0), (vec![], 409));
}
