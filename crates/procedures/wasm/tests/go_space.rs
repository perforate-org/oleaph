//! An app written in Go that uses the rest of what a space has: `tests/go-guest/space`,
//! which `tests/go-guest/build.sh` builds.
#![cfg(feature = "go-guest")]
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::missing_assert_message,
    reason = "test code: a failure should panic with context"
)]

use std::num::NonZeroU32;
use std::sync::Arc;

use oleaph_data::{Format, Map};
use oleaph_gql::{Granting, Permit, Right, Selected, Whom};
use oleaph_grants::Grants;
use oleaph_objects::{Secret, VoucherId};
use oleaph_shard::{Applied, ShardState};
use oleaph_storage::{
    Abort, Access, Allowance, AppName, Body, Call, Command, Config, Deadline, Digest, Editions,
    Hit, Incoming, Install, Interpreted, Kept, KvState, Language, Lineup, Listed, Method, Outcome,
    Response, Revision, Searched, Seek, Seeking, Sure as _, Version, WriteBatch, Writing, group,
    keep_module,
};
use oleaph_wasm::{Limits, Wasm};
use serde_json::{Value, json};

fn space() -> Vec<u8> {
    std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/go-space.wasm")).unwrap()
}

fn app() -> AppName {
    "go".parse().unwrap()
}

fn interpreting() {
    let memory = Limits::default().memory();
    let wasm = Wasm::new(Limits::new(memory, NonZeroU32::new(4).unwrap())).unwrap();
    let _given = oleaph_storage::interpret_with(Language::Wasm, Arc::new(wasm));
}

/// A shard with a graph, which commits each command at the next version.
struct Shard {
    state: ShardState,
    version: u64,
}

impl Shard {
    /// One that installed the app and grants it `grants`.
    fn granting(grants: &str) -> Self {
        interpreting();
        let mut shard = Self {
            state: ShardState::default(),
            version: 0,
        };
        let installed = shard.installs(br#"{"title":"Tea"}"#);
        assert_eq!(installed, Outcome::Committed(Version::new(2)));
        let grants = grants.parse().unwrap();
        shard.commits(Command::Install(Install::Grants { app: app(), grants }));
        shard
    }

    /// What installing the app, whose setup is told `config`, comes to.
    fn installs(&mut self, config: &[u8]) -> Outcome {
        let config = Config::new(config).unwrap();
        self.commits(Command::Install(Install::Config { app: app(), config }));
        let install = Install::App {
            app: app(),
            body: space(),
        };
        self.done(Command::Install(install))
    }

    fn done(&mut self, command: Command) -> Outcome {
        self.version = self.version.saturating_add(1);
        let (version, moment) = (Version::new(self.version), Deadline::from_millis(1_000));
        let applied = self.state.apply_noting(version, moment, command, |_| {});
        let Applied::Data(outcome) = applied.sure() else {
            panic!("a command of the data")
        };
        outcome
    }

    fn commits(&mut self, command: Command) {
        let outcome = self.done(command);
        assert_eq!(outcome, Outcome::Committed(Version::new(self.version)));
    }

    fn replies(&mut self, call: Call) -> Interpreted {
        let outcome = self.done(Command::Call(call));
        let Outcome::Called { reply, .. } = outcome else {
            panic!("not called: {outcome:?}");
        };
        reply
    }

    /// The status, and the JSON that is said, of what `method` on `target` answers.
    fn asks(&mut self, method: Method, target: &str) -> (u16, Value) {
        let call = Call::web(
            app(),
            &Incoming::new(method, target, Vec::new(), Vec::new()),
        );
        answered(&self.replies(call.unwrap()))
    }
}

fn answered(reply: &Interpreted) -> (u16, Value) {
    let Interpreted::Replied(reply) = reply else {
        panic!("no response: {reply:?}");
    };
    let (status, _, said) = Response::try_from(reply.as_slice()).unwrap().into_parts();
    (status, serde_json::from_slice(&said).unwrap())
}

#[test]
fn an_app_asks_the_graph_in_gql_and_in_sql() {
    let mut shard = Shard::granting("write-graph");
    assert_eq!(
        shard.asks(Method::Post, "/people/ann"),
        (200, json!(["ann"]))
    );
    let (status, refused) = shard.asks(Method::Get, "/insert");
    assert_eq!(status, 409, "{refused}");
    assert!(
        refused.as_str().unwrap().contains("may not write"),
        "{refused}"
    );
    let ann = json!([{
        "Name": "ann", "Age": 41, "Balance": "12.5", "Born": "1985-05-06",
        "Seen": "1970-01-01T00:00:01Z", "Tags": ["a", "b"],
    }]);
    let both = json!({"gql": ann, "sql": ann});
    assert_eq!(shard.asks(Method::Get, "/people"), (200, both));
    assert_eq!(shard.asks(Method::Get, "/wrong"), (200, json!(true)));
}

#[test]
fn an_app_asks_the_graph_as_its_caller_sees_it() {
    let mut shard = Shard::granting("write-graph");
    let _inserted = shard.asks(Method::Post, "/people/ann");
    let all = (200, json!(["ann"]));
    assert_eq!(
        shard.asks(Method::Get, "/mine"),
        all,
        "nobody said who sees what"
    );
    let people = Selected::Nodes("Person".parse().unwrap());
    let grant = Granting::Grant {
        to: Whom::Everyone,
        permits: vec![Permit::new(people, Right::See)],
    };
    let grants = Grants::default().after(&grant).unwrap();
    let kept = grants.encode().unwrap().unwrap();
    shard.commits(Command::Kv(WriteBatch::new().put(group::grants(), kept)));
    let (_, seen) = shard.asks(Method::Get, "/mine");
    assert_eq!(seen, json!([null]), "but not what they are called");
}

#[test]
fn an_app_that_is_not_granted_the_graph_is_told_so() {
    let mut shard = Shard::granting("read-graph");
    let incoming = Incoming::new(Method::Post, "/people/ann", Vec::new(), Vec::new());
    let insert = Command::Call(Call::web(app(), &incoming).unwrap());
    assert_eq!(shard.done(insert), Outcome::Aborted(Abort::Ungranted));
    assert_eq!(
        shard.asks(Method::Get, "/people"),
        (200, json!({"gql": [], "sql": []}))
    );
}

#[test]
fn an_app_keeps_objects_and_vouches_for_them() {
    let mut shard = Shard::granting("write:objects/");
    let id = Secret::from_bytes(&[7; 16]).unwrap().id();
    let reached = vec![
        b"objects/_/pictures".to_vec(),
        b"objects/pictures/".to_vec(),
    ];
    let args = vec![id.as_bytes().to_vec()];
    let call = Call::app(app(), "objects".into(), Vec::new(), args)
        .with_shared(reached)
        .with_access(Access::Write);
    let reply = shard.replies(call);
    let Interpreted::Replied(said) = reply else {
        panic!("no reply: {reply:?}")
    };
    let expected = json!({
        "made": [true, false],
        "put": "5 text/plain 34 map[by:ann] 1000",
        "head": "application/octet-stream",
        "get": "hello",
        "none": [false, false],
        "listed": ["a", "c/d", "c/d"],
    });
    assert_eq!(serde_json::from_slice::<Value>(&said).unwrap(), expected);
    let opened = |key: &str| VoucherId::opening(&key.parse().unwrap());
    let revoked = VoucherId::from_bytes(&[0; 32]).unwrap();
    let recorded = [id, opened("a"), opened("b"), revoked].map(|id| {
        let key = format!("objects/pictures/g/{id}");
        shard.state.kv().get(key.as_bytes()).unwrap().is_some()
    });
    assert_eq!(recorded, [true, true, false, false]);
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
fn an_app_searches_where_the_node_keeps_an_index() {
    interpreting();
    let body = space();
    let digest = Digest::component(&body);
    let kept = Kept::installed(Some(body.into()), Allowance::DEFAULT, digest);
    let state = KvState::default();
    let incoming = Incoming::new(Method::Get, "/find/tea", Vec::new(), Vec::new());
    let call = Call::web(app(), &incoming).unwrap();
    let ran = kept.searching(Searched::from(Arc::new(Index))).run(
        &call,
        Deadline::from_millis(1_000),
        &mut &state,
    );
    let (reply, ..) = ran.unwrap().unwrap().into_parts();
    let hit = json!([{"Key": "ann", "Passage": 1, "Text": "tea of 2", "Score": 9}]);
    assert_eq!(answered(&reply), (200, hit));
}

#[test]
fn an_app_says_how_often_each_may_ask_it() {
    interpreting();
    let body = space();
    let body = Body::new(Digest::component(&body), &body, Allowance::DEFAULT);
    let limits = oleaph_storage::limits(Language::Wasm, body).unwrap();
    let said = "100 60000 address POST /people/:any\n20000000000fuel 86400000 caller /*\n";
    assert_eq!(limits.to_string(), said);
}

#[test]
fn an_app_is_set_up_by_what_its_installer_says() {
    let mut shard = Shard::granting("");
    assert_eq!(shard.asks(Method::Get, "/title"), (200, json!("Tea")));
    let mut other = Shard {
        state: ShardState::default(),
        version: 0,
    };
    let why = b"give it a title".to_vec();
    let refused = Outcome::Aborted(Abort::Unstarted(why));
    assert_eq!(other.installs(b""), refused);
}

/// `key` of a map, as the app's.
fn own(key: &[u8]) -> Vec<u8> {
    [b"app/go/", key].concat()
}

#[test]
fn an_apps_values_come_to_its_newest_format() {
    interpreting();
    let mut state = KvState::default();
    let mut commits = |version, command| {
        let ended = state.apply(Version::new(version), command).sure();
        assert_eq!(ended, Outcome::Committed(Version::new(version)));
    };
    let ann = own(&Map::<String, String>::named("users").key(&"ann".to_owned()));
    // From before the app is there, which alone writes there from then on.
    let old = br#"{"First":"Ann","Last":"Lee"}"#.to_vec();
    commits(1, Command::Kv(WriteBatch::new().put(ann.clone(), old)));
    let digest = Digest::component(&space());
    keep_module(digest, space().into());
    let runs = |writing| {
        let editions = Editions::new(digest).writes(writing);
        let apps = [(app(), Listed::Recorded(editions))].into();
        Command::Install(Install::Versions(Lineup::new(Revision::new(1), apps)))
    };
    commits(2, runs(Writing::FIRST));
    let newest = Writing::FIRST.stamped().switched(Format::new(4));
    commits(3, runs(newest));
    for version in 4..16 {
        let Some((_, left)) = state.rewritings().next() else {
            break;
        };
        assert!(left.stopped().is_none());
        let step = Command::Install(Install::Rewriting(app()));
        let ended = state.apply(Version::new(version), step).sure();
        assert_eq!(ended, Outcome::Committed(Version::new(version)));
    }
    assert!(state.rewritings().next().is_none(), "it ends");
    let kept = |key: &[u8]| state.get(key).sure().map(std::borrow::Cow::into_owned);
    let changed = b"\xC1\x03{\"Name\":\"Ann Lee\"}".to_vec();
    assert_eq!(kept(&ann), Some(changed));
    let visited = Map::<String, String>::named("byName").key(&"Ann Lee".to_owned());
    assert_eq!(kept(&own(&visited)), Some(b"ann".to_vec()));
    let coffee = Map::<String, u64>::named("stock").key(&"coffee".to_owned());
    assert_eq!(kept(&own(&coffee)), Some(b"100".to_vec()), "once");
}
