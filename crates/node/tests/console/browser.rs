//! The console a node serves to browsers.

use std::process::{Command, Output};

use oleaph_crypto::{KeyPurpose, NodeSecret};
use serde_json::{Value, json};

use super::apps::{GUEST, WEB_GUEST, built, committee_with, edition_of, on_ledger, unchanged};
use super::jobs::{GitLab, within};
use super::postgres::certified;
use super::{Console, OLEAPH, apps, principal_of};

/// The host the browser of the tests opens the console at.
const HOST: &str = "localhost:7500";

/// Runs node 1 in `dir`, with its console, and an entry for HTTP: where
/// the two are, the latter as the origins it answers at.
fn opened(options: &[&str], dir: &std::path::Path) -> (Console, String, String) {
    let mut args = vec!["--id", "1", "--listen", "127.0.0.1:0"];
    args.extend(["--console", "127.0.0.1:0", "--http", "127.0.0.1:0"]);
    args.push("--found");
    args.extend(options);
    let console = Console::start(&args, dir);
    let told = |before: &str| {
        let line = console.read(1);
        let addr = line.strip_prefix(before);
        addr.unwrap_or_else(|| panic!("{line:?}")).to_owned()
    };
    let web = told("calling apps over HTTP at ");
    let addr = told("the console at http://");
    (console, addr, web)
}

/// What `oleaph console` says of the node in `dir`.
fn invite(dir: &std::path::Path) -> Output {
    let mut command = Command::new(OLEAPH);
    command.arg("console").arg(dir).output().unwrap()
}

/// The status and the body of what `addr` answers to a request signed by
/// the key of `seed`.
fn signed(addr: &str, seed: u8, (method, path): (&str, &str), body: &str) -> (String, String) {
    let (signer, _, expiry) = apps::signer_of(seed);
    let headers = signer
        .headers(
            (&method.parse().unwrap(), HOST, path),
            body.as_bytes(),
            expiry,
        )
        .unwrap();
    let headers: Vec<String> = headers
        .iter()
        .map(|(name, value)| format!("{name}: {}", value.to_str().unwrap()))
        .collect();
    let host = format!("{HOST}\r\n{}", headers.join("\r\n"));
    let said = apps::http_to(addr, &host, (method, path), body);
    let (head, told) = said.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap();
    (status.to_owned(), told.to_owned())
}

/// The seed of the operator's key.
const OPERATOR: u8 = 7;

/// Has the operator's browser open a link to the console of the node in
/// `dir`, which is at `addr`.
fn sign_in(addr: &str, dir: &std::path::Path) {
    let made = invite(dir);
    assert!(made.status.success(), "{made:?}");
    let made = String::from_utf8(made.stdout).unwrap();
    let port = addr.rsplit_once(':').unwrap().1;
    let link = format!("http://localhost:{port}/#invite=");
    let secret = made.lines().next().unwrap().strip_prefix(&link);
    let secret = secret.unwrap_or_else(|| panic!("a link: {made}"));
    let (status, told) = signed(addr, OPERATOR, ("POST", "/api/operators"), secret);
    assert_eq!(status, "200", "{told}");
}

/// What the node at `addr` tells the operator it sees.
fn overview(addr: &str) -> Value {
    let (status, told) = signed(addr, OPERATOR, ("GET", "/api/overview"), "");
    assert_eq!(status, "200", "{told}");
    serde_json::from_str(&told).unwrap()
}

/// The bytes the node at `addr` tells the operator that it measured last of
/// the space `default`: none before the first time.
fn measured(addr: &str) -> u64 {
    let (status, told) = signed(addr, OPERATOR, ("GET", "/api/history/0"), "");
    assert_eq!(status, "200", "{told}");
    let track: Value = serde_json::from_str(&told).unwrap();
    let last = track.get("bytes").and_then(Value::as_array);
    let last = last.and_then(|bytes| bytes.last());
    last.and_then(Value::as_u64).unwrap_or(0)
}

/// The least that the key and the value the test puts take, in bytes.
const WRITTEN: u64 = 2;

#[test]
fn an_operator_s_browser_sees_the_node() {
    let dir = tempfile::tempdir().unwrap();
    let refused = invite(dir.path());
    assert!(!refused.status.success(), "no node serves it: {refused:?}");
    let (mut console, addr, web) = opened(&[], dir.path());
    super::until_ok(
        &mut |line, lines| console.ask(line, lines),
        "put a 1",
        "it leads",
    );
    let page = apps::http(&addr, "GET", "/", "");
    assert!(page.starts_with("HTTP/1.1 200 "), "{page}");

    let (status, _) = signed(&addr, 8, ("GET", "/api/overview"), "");
    assert_eq!(status, "403");

    sign_in(&addr, dir.path());
    let seen = overview(&addr);
    assert_eq!(seen["node"]["id"], "1");
    assert!(seen["asOf"].as_u64() >= seen["started"].as_u64());
    assert!(seen["room"]["total"].as_u64() > seen["room"]["free"].as_u64());
    let web = web.strip_prefix("http://").unwrap();
    assert_eq!(seen["node"]["doors"], json!({ "http": web }), "{seen}");
    let peer = seen["node"]["peer"].as_str().unwrap();
    assert!(peer.starts_with("127.0.0.1:"), "{peer}");
    let shards = seen["shards"].as_array().unwrap();
    assert!(!shards.is_empty(), "{seen}");
    for shard in shards {
        let replica = &shard["replica"];
        assert_eq!(replica["assurance"], "cft", "{shard}");
        assert_eq!(replica["role"], "leader", "{shard}");
        assert_eq!(replica["leader"], "1", "{shard}");
        assert!(replica["applied"].as_u64() > Some(0), "{shard}");
        assert!(replica["load"]["writes"].is_u64(), "{shard}");
        assert_eq!(shard["members"][0]["id"], "1", "{shard}");
        assert_eq!(shard["members"][0]["votes"], "voter", "{shard}");
    }
    assert_eq!(seen["cluster"]["spaces"][0]["name"], "default");
    assert_eq!(seen["cluster"]["spaces"][0]["assurance"], "cft");

    assert!(
        console.rounds_until("beat", |_| measured(&addr) >= WRITTEN),
        "the node measures itself every ten seconds"
    );
    let bytes = measured(&addr);
    let held = shards.iter().find(|shard| shard["id"] == "1").unwrap();
    let held = held["replica"]["bytes"].as_u64().unwrap();
    assert!(bytes <= held, "none of the meta shard's: {bytes} of {held}");
}

//= docs/browser.md#who-can-sign-in
//# An operator reads the state of the whole cluster and the logs of its apps
#[test]
fn an_operator_s_browser_reads_what_apps_logged() {
    let dir = tempfile::tempdir().unwrap();
    let (mut console, addr, web) = opened(&[], dir.path());
    sign_in(&addr, dir.path());
    let install = format!("install default site {WEB_GUEST}");
    let installed = "ok: default's shards install it";
    drop(super::ask_for(&mut console, &install, 1, installed));
    let web = web.strip_prefix("http://").unwrap();
    let hello = (web, "GET", "/default/site/");
    drop(apps::http_until(&mut console, hello, "HTTP/1.1 200 "));
    let failed = apps::http(web, "GET", "/default/site/panic", "");
    assert!(failed.starts_with("HTTP/1.1 500 "), "{failed}");

    let logs = |query: &str| {
        let path = format!("/api/logs/0?{query}");
        signed(&addr, OPERATOR, ("GET", &path), "")
    };
    let read = |query: &str| -> Value {
        let (status, told) = logs(query);
        assert_eq!(status, "200", "{told}");
        serde_json::from_str(&told).unwrap()
    };
    let seen = read("level=error&app=site");
    assert_eq!(seen["apps"], json!(["site"]), "{seen}");
    assert_eq!(seen["missing"], json!([]), "{seen}");
    // The first request may have come before the node knew that the app has
    // pages, and so have called a procedure.
    let calls = seen["calls"].as_array().unwrap();
    let mut failures = calls.iter().filter(|call| call["trigger"] == "http");
    let call = failures.next().unwrap();
    assert_eq!(failures.next(), None, "one failed: {seen}");
    assert_eq!(call["asked"], "/panic", "{call}");
    assert_eq!(call["nodes"], json!(["1"]), "{call}");
    let number = call["request"].as_str().unwrap();
    let header = format!("oleaph-request: {number}\r\n");
    assert!(failed.contains(&header), "{number}: {failed}");
    let printed = call["lines"].as_array().unwrap();
    assert!(!printed.is_empty(), "{call}");

    let other = read("app=other");
    assert_eq!(other["apps"], json!(["site"]), "what it has logs of");
    assert_eq!(other["calls"], json!([]), "{other}");
    assert_eq!(logs("loud=1").0, "400");
    let stranger = signed(&addr, 8, ("GET", "/api/logs/0"), "");
    assert_eq!(stranger.0, "403");
}

#[test]
fn a_console_tells_how_the_other_nodes_fare() {
    let dirs = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let nodes: Vec<_> = (1..)
        .zip(&dirs)
        .map(|(id, dir)| (id, dir, super::own_addr(), super::key_of(dir.path())))
        .collect();
    let start = |me: u64, more: &[&str]| {
        let mut args = vec!["--id".to_owned(), me.to_string()];
        for (id, _, addr, key) in &nodes {
            args.extend(if *id == me {
                ["--listen".to_owned(), addr.clone()]
            } else {
                ["--peer".to_owned(), format!("{id}={addr},{key}")]
            });
        }
        let args: Vec<&str> = args
            .iter()
            .map(String::as_str)
            .chain(more.to_vec())
            .collect();
        let (_, dir, ..) = nodes.iter().find(|(id, ..)| *id == me).unwrap();
        Console::start(&args, dir.path())
    };
    let (second, third) = (start(2, &[]), start(3, &[]));
    let mut first = start(1, &["--found", "--console", "127.0.0.1:0"]);
    let addr = first.read(1);
    let addr = addr.strip_prefix("the console at http://").unwrap();
    let (_, dir, ..) = nodes.first().unwrap();
    sign_in(addr, dir.path());

    let other = |id: &str| {
        let seen = overview(addr);
        let others = seen["others"].as_array().unwrap();
        others.iter().find(|node| node["id"] == id).cloned()
    };
    // Each says what it holds, once it holds it.
    for id in ["2", "3"] {
        assert!(
            first.rounds_until("beat", |_| {
                let shards = other(id).and_then(|node| node["fare"]["shards"].as_array().cloned());
                shards.is_some_and(|shards| !shards.is_empty())
            }),
            "node {id}: {:?}",
            other(id)
        );
        assert_eq!(other(id).unwrap()["standing"], "answering");
    }
    // The leader tells who lacks how much of what it committed.
    let caught_up = |seen: &Value| {
        let shards = seen["shards"].as_array().unwrap();
        let led = shards
            .iter()
            .filter(|shard| shard["replica"]["role"] == "leader");
        let seats: Vec<Value> = led
            .flat_map(|shard| shard["members"].as_array().unwrap().clone())
            .collect();
        !seats.is_empty() && seats.iter().all(|seat| seat["behind"] == 0)
    };
    assert!(
        first.rounds_until("beat", |_| caught_up(&overview(addr))),
        "{}",
        overview(addr)
    );

    drop(third.quit());
    assert!(
        first.rounds_until("beat", |_| other("3").unwrap()["standing"] == "silent"),
        "{:?}",
        other("3")
    );
    let gone = other("3").unwrap();
    assert!(gone["last"].is_u64(), "{gone}");
    assert!(gone["fare"]["version"].is_string(), "as it was: {gone}");
    assert_eq!(other("2").unwrap()["standing"], "answering");
    drop(second.quit());
    drop(first.quit());
}

//= docs/browser.md#who-can-sign-in
//# The page therefore opens on any node that runs, even when the others are
//# gone.
#[test]
fn a_console_opens_while_no_shard_has_a_leader() {
    let dir = tempfile::tempdir().unwrap();
    // The other voter never runs, so that no majority elects a leader.
    let transport = NodeSecret::from_seed([2; 32]).public_key(KeyPurpose::Transport);
    let peer = format!("2=127.0.0.1:9,{transport}");
    let (_console, addr, _) = opened(&["--peer", &peer], dir.path());
    sign_in(&addr, dir.path());
    let seen = overview(&addr);
    let shards = seen["shards"].as_array().unwrap();
    assert!(!shards.is_empty(), "{seen}");
    for shard in shards {
        assert_eq!(shard["replica"]["leader"], Value::Null, "{shard}");
        assert_eq!(shard["members"].as_array().unwrap().len(), 2, "{shard}");
    }
}

#[test]
fn a_console_tells_the_entry_for_http_that_is_over_tls() {
    let dir = tempfile::tempdir().unwrap();
    let _trusting = certified(dir.path());
    let [chain, key] = ["cert.pem", "key.pem"].map(|name| dir.path().join(name));
    let mut options = vec!["--https", "127.0.0.1:0"];
    options.extend(["--https-cert", chain.to_str().unwrap()]);
    options.extend(["--https-key", key.to_str().unwrap()]);
    let node = dir.path().join("node");
    let (_console, addr, web) = opened(&options, &node);
    sign_in(&addr, &node);
    let edge = web.strip_prefix("https://").unwrap();
    let edge = edge.split(',').next().unwrap();
    let doors = &overview(&addr)["node"]["doors"];
    assert_eq!(doors, &json!({ "https": edge }));
}

/// The apps of the space `default` that the node at `addr` tells the operator
/// of.
fn told_apps(addr: &str) -> Value {
    let (status, told) = signed(addr, OPERATOR, ("GET", "/api/apps/0"), "");
    assert_eq!(status, "200", "{told}");
    serde_json::from_str(&told).unwrap()
}

#[test]
fn an_operator_sees_the_apps_of_a_committee_as_its_member_has_them() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let keys = (afar.path(), afar.path());
    let options = ["--console", "127.0.0.1:0"];
    let (console, _, charter) = committee_with(&options, dir.path(), keys);
    let opened = console.read(1);
    let addr = opened.strip_prefix("the console at http://").unwrap();
    sign_in(addr, dir.path());
    let shown = || {
        let (status, told) = signed(addr, OPERATOR, ("GET", "/api/apps/7"), "");
        assert_eq!(status, "200", "{told}");
        serde_json::from_str::<Value>(&told).unwrap()
    };
    assert_eq!(shown(), json!({}));

    let ours = ("apps", afar.path(), charter.as_str());
    let jobs = "publishers add shop github https://token.actions.githubusercontent.com 1 2 \
                deploy.yml candidate branch:main";
    let publish: Vec<&str> = jobs.split_whitespace().collect();
    let first = unchanged(dir.path());
    for change in [
        publish.as_slice(),
        &["install", "shop", &first],
        &["try", "shop", WEB_GUEST],
    ] {
        let (done, said) = on_ledger(ours, change);
        assert!(done, "{said}");
    }
    let all = shown();
    let seen = &all["shop"];
    let [live, tried] = [first.as_str(), WEB_GUEST].map(|file| json!(edition_of(file).to_string()));
    assert_eq!((&seen["live"], &seen["tried"]), (&live, &json!([&tried])));
    let registered = &seen["publishers"][0];
    assert_eq!(registered["may"], "candidate", "{registered}");
    assert_eq!(registered["repository"], "1", "{registered}");
    let told: Vec<_> = seen["history"].as_array().unwrap().iter().collect();
    assert_eq!(told.len(), 2, "{told:?}");
    for (change, what, version) in [(told[0], "tried", tried), (told[1], "live", live)] {
        assert_eq!(
            (&change["change"], &change["version"]),
            (&json!(what), &version)
        );
        let by = json!({ "kind": "controller", "principal": principal_of(afar.path()) });
        assert_eq!(change["by"], by);
    }
    assert!(console.quit().is_empty(), "nothing more");
}

/// Writes `files`, which linking a repository leaves to commit, into `project`.
fn commit(project: &std::path::Path, files: &Value) {
    for file in files.as_array().unwrap() {
        let said = |name: &str| file[name].as_str().unwrap();
        let path = project.join(said("path"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, said("text")).unwrap();
    }
}

//= docs/browser.md#what-it-shows
//# Each has the version that is live, those kept to try or to go back to, its
//# [publishers](apps.md#let-a-ci-service-publish-an-app), and its history
//= docs/browser.md#link-a-repository
//# The page then shows the files to add to the repository.
//= docs/browser.md#link-a-repository
//# A private repository needs an access token that may read it.
#[test]
fn an_operator_links_a_repository_and_sees_what_it_deploys() {
    let (dir, its) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let _trusting = certified(its.path());
    let gitlab = GitLab::run(its.path());
    let vouching = its.path().join("cert.pem");
    let options = ["--http-publish-ca", vouching.to_str().unwrap()];
    let (mut console, addr, web) = opened(&options, dir.path());
    super::until_ok(
        &mut |line, lines| console.ask(line, lines),
        "put a 1",
        "it leads",
    );
    sign_in(&addr, dir.path());
    assert_eq!(told_apps(&addr), json!({}));
    let none = signed(&addr, OPERATOR, ("GET", "/api/apps/9"), "");
    assert_eq!(none.0, "404", "{none:?}");

    let link = |app: &str, repository: &str| {
        let asked = json!({
            "space": "default", "app": app, "node": &web, "bucket": "pages",
            "repository": format!("{}/{repository}", gitlab.url()), "token": "secret",
        });
        let asked = asked.to_string();
        let (status, told) = signed(&addr, OPERATOR, ("POST", "/api/links"), &asked);
        let told: Value = serde_json::from_str(&told).unwrap();
        (status, told)
    };
    let (undone, told) = link("site", "my-group/other");
    assert_eq!(undone, "422");
    let why = told["error"].as_str().unwrap();
    assert!(why.contains("no such repository"), "{why}");
    assert_eq!(told_apps(&addr), json!({}), "nobody was added");

    let (status, linked) = link("site", "my-group/my-project");
    assert_eq!(status, "200", "{linked}");
    let files = linked["files"].as_array().unwrap().iter();
    let places: Vec<_> = files.map(|file| (&file["path"], &file["place"])).collect();
    let expected = [
        (json!("oleaph.toml"), json!("added")),
        (json!(".gitlab/oleaph-site.yml"), json!("new")),
        (json!(".gitlab-ci.yml"), json!("added")),
    ];
    assert_eq!(
        places,
        expected.each_ref().map(|(path, place)| (path, place))
    );
    assert_eq!(
        link("site", "my-group/my-project").1,
        linked,
        "it is linked already"
    );
    assert_eq!(link("hidden", "my-group/hidden").0, "200", "by the token");

    let site = &told_apps(&addr)["site"];
    assert_eq!(site["live"], Value::Null);
    let known = json!({
        "service": "gitlab", "issuer": gitlab.url(), "repository": "20",
        "workflow": ".gitlab-ci.yml", "bucket": "pages",
    });
    let publisher = |id: &str, may: &str, code: Value| {
        let mut whole = known.clone();
        whole["id"] = linked["publishers"][id].clone();
        whole["may"] = json!(may);
        whole["code"] = code;
        whole
    };
    let branch = publisher("branch", "live", json!({"kind": "branch", "name": "main"}));
    let pulls = publisher("pulls", "pull", Value::Null);
    let publishers = site["publishers"].as_array().unwrap();
    assert_eq!(publishers.len(), 2, "{site}");
    assert!(publishers.contains(&branch), "{site}");
    assert!(publishers.contains(&pulls), "{site}");

    let project = tempfile::tempdir().unwrap();
    commit(project.path(), &linked["files"]);
    let _script = built(&project.path().join("dist/oleaph"), GUEST, "// one");
    let deploy = |rest: &[&str], token: &str| {
        let (done, said) = within(project.path(), &[&["deploy", "site"], rest].concat(), token);
        assert!(done, "{said}");
        said
    };
    let audience = deploy(&["--audience"], "");
    let token = gitlab.token(audience.trim(), ("push", "refs/heads/main"));
    let _said = deploy(&[], &token);

    let after = &told_apps(&addr)["site"];
    let changed = &after["history"][0];
    assert!(after["live"].is_string(), "{after}");
    assert_eq!(changed["version"], after["live"], "{after}");
    assert_eq!(changed["change"], "live");
    assert!(changed["at"].as_u64() > Some(1_577_836_800_000), "{after}");
    let by = json!({
        "kind": "publisher", "id": linked["publishers"]["branch"],
        "service": "gitlab", "issuer": gitlab.url(), "repository": "20",
        "name": "my-group/my-project", "code": {"kind": "branch", "name": "main"},
        "commit": "714a629c0b401fdce83e847fc9589983fc6f46bc", "run": "574",
    });
    assert_eq!(changed["by"], by);
}

//= docs/browser.md#who-can-sign-in
//# An operator can move a new version of an app on to more people, or take it
//# back.
#[test]
fn an_operator_steers_a_version_on_its_way() {
    let dir = tempfile::tempdir().unwrap();
    let (mut console, addr, web) = opened(&[], dir.path());
    let said = &mut |line: &str, lines| console.ask(line, lines);
    super::until_ok(said, "put a 1", "it leads");
    let first = unchanged(dir.path());
    let version = |app: &str| edition_of(app).to_string();
    let (old, new) = (version(&first), version(WEB_GUEST));
    let live = format!("install default site {first}");
    drop(super::ask_for(&mut console, &live, 1, "ok: "));
    let web = web.strip_prefix("http://").unwrap();
    let echo = (web, "GET", "/default/site/echo?arg=a");
    drop(apps::http_until(&mut console, echo, "HTTP/1.1 200 "));
    let tried = format!("try default site {WEB_GUEST}");
    drop(super::ask_for(&mut console, &tried, 1, "ok: "));
    sign_in(&addr, dir.path());
    let site = || told_apps(&addr)["site"].clone();
    assert_eq!(site()["rollout"], Value::Null);

    let begins = format!("rollout default site begin {new} 5% 1h, 50% 2h");
    drop(super::ask_for(&mut console, &begins, 3, "ok: 5% of"));
    let way = &site()["rollout"];
    let turn = way["turn"].clone();
    assert!(way["over"].as_u64() > Some(1_577_836_800_000), "{way}");
    let expected = json!({
        "turn": turn, "version": new, "at": 0, "over": way["over"],
        "steps": [{"share": 500, "lasts": 3600}, {"share": 5000, "lasts": 7200}],
        "failed": {"new": 0, "old": 0, "shadow": 0}, "others": "asBefore",
    });
    assert_eq!(*way, expected);

    let steer = |word: Value| {
        let asked = json!({"space": "default", "app": "site", "turn": turn, "word": word});
        let asked = asked.to_string();
        let (status, told) = signed(&addr, OPERATOR, ("POST", "/api/rollouts"), &asked);
        let told: Value = serde_json::from_str(&told).unwrap();
        (status, told)
    };
    let (status, next) = steer(json!({"next": 0}));
    assert_eq!((status.as_str(), &next["at"]), ("200", &json!(1)), "{next}");
    let (twice, why) = steer(json!({"next": 0}));
    assert_eq!(twice, "422", "it is there already: {why}");
    assert_eq!(steer(json!("hold")).1["over"], Value::Null);
    assert!(steer(json!("resume")).1["over"].is_u64());
    assert_eq!(steer(json!("abort")), ("200".to_owned(), Value::Null));

    let after = site();
    assert_eq!(
        (&after["live"], &after["rollout"]),
        (&json!(old), &json!(null))
    );
    let history = after["history"].as_array().unwrap().iter();
    let changes: Vec<_> = history.map(|change| change["change"].clone()).collect();
    let told = ["stopped", "resumed", "held", "50%", "5%", "tried", "live"];
    assert_eq!(changes, told.map(Value::from));
}

/// Waits until the node of `console` takes writes.
fn leads(console: &mut Console) {
    super::until_ok(
        &mut |line, lines| console.ask(line, lines),
        "put a 1",
        "it leads",
    );
}

/// What the node at `addr` answers to what [`asked`] asks it.
fn found(addr: &str, language: &str, query: &str, parameters: &Value) -> Value {
    let (status, told) = asked(addr, language, query, parameters);
    assert_eq!(status, "200", "{query}: {told}");
    told
}

/// The status and the answer of the node at `addr` to the operator, who asks
/// the graph of the space `default` `query` in `language`.
fn asked(addr: &str, language: &str, query: &str, parameters: &Value) -> (String, Value) {
    let question = json!({
        "space": "default", "language": language, "query": query, "parameters": parameters,
    });
    let asked = ("POST", "/api/queries");
    let (status, told) = signed(addr, OPERATOR, asked, &question.to_string());
    (status, serde_json::from_str(&told).unwrap())
}

/// The labels that the node at `addr` tells the operator of.
fn labels(addr: &str) -> Value {
    let (status, told) = signed(addr, OPERATOR, ("GET", "/api/labels/0"), "");
    assert_eq!(status, "200", "{told}");
    serde_json::from_str(&told).unwrap()
}

//= docs/browser.md#who-can-sign-in
//# An operator sees of a graph only what its space grants them, or everybody.
#[test]
fn an_operator_sees_of_a_graph_what_the_space_grants_them() {
    let dir = tempfile::tempdir().unwrap();
    let (mut console, addr, _) = opened(&[], dir.path());
    let made = "INSERT (:Person {name: 'Ada'})-[:KNOWS {since: 1833}]->(:Person {name: 'Charles'})";
    leads(&mut console);
    drop(super::ask_for(
        &mut console,
        &format!("gql default {made}"),
        1,
        "ok",
    ));
    sign_in(&addr, dir.path());
    let names = "MATCH (p:Person) RETURN p.name AS name ORDER BY name";
    let seen = || found(&addr, "gql", names, &json!({}))["rows"].clone();
    assert_eq!(
        labels(&addr),
        json!({ "sees": "nothing", "nodes": [], "edges": [] })
    );
    assert_eq!(seen(), json!([]), "nobody granted them anything");

    let (_, who, _) = apps::signer_of(OPERATOR);
    for may in ["MATCH", "READ"] {
        for of in ["NODES", "EDGES"] {
            let what = format!("GRANT {may} ON GRAPH CURRENT_GRAPH {of} *");
            let line = format!("gql default {what} TO PRINCIPAL '{who}'");
            drop(super::ask_for(&mut console, &line, 1, "ok"));
        }
    }
    let all = json!({ "sees": "something", "nodes": ["Person"], "edges": ["KNOWS"] });
    assert_eq!(labels(&addr), all);
    assert_eq!(seen(), json!([["Ada"], ["Charles"]]));

    // An edge comes with its ends, and one is asked for by the id of a node.
    let whole = "MATCH (n:Person {name: $name})-[e:KNOWS]->(m) RETURN n, e, m";
    let told = found(&addr, "gql", whole, &json!({ "name": "Ada" }));
    assert_eq!(told["rest"], "none");
    let [n, e, m] = [0, 1, 2].map(|at| &told["rows"][0][at]);
    assert_eq!(n["properties"]["name"], "Ada", "{told}");
    assert_eq!((&e["from"], &e["to"]), (&n["id"], &m["id"]), "{told}");
    let next = "MATCH (n)-[e:KNOWS]-(m) WHERE ELEMENT_ID(n) = $id RETURN m.name";
    let joined = found(&addr, "gql", next, &json!({ "id": m["id"] }));
    assert_eq!(joined["rows"], json!([["Ada"]]));
    let table = "SELECT name FROM \"Person\" ORDER BY name DESC LIMIT 1";
    let rows = found(&addr, "sql", table, &json!({}));
    assert_eq!(rows["rows"], json!([["Charles"]]));

    let many = found(&addr, "gql", "FOR i IN RANGE(1, 1001) RETURN i", &json!({}));
    assert_eq!(many["rows"].as_array().unwrap().len(), 1000);
    assert_eq!(many["rest"], "some");
    let full = found(&addr, "gql", "FOR i IN RANGE(1, 1000) RETURN i", &json!({}));
    assert_eq!(full["rows"].as_array().unwrap().len(), 1000);
    assert_eq!(full["rest"], "none");

    // It is for looking alone.
    let write = "INSERT (:Person {name: 'Eve'})";
    assert_eq!(asked(&addr, "gql", write, &json!({})).0, "422");
    assert_eq!(seen(), json!([["Ada"], ["Charles"]]));
    let (status, why) = asked(&addr, "gql", "MATCH (", &json!({}));
    assert_eq!(status, "422");
    assert!(why["error"].as_str().unwrap().contains("parse"), "{why}");
}

#[test]
fn an_operator_sees_all_of_a_graph_that_everybody_may_ask() {
    let dir = tempfile::tempdir().unwrap();
    let (mut console, addr, _) = opened(&["--http-gql", "default"], dir.path());
    leads(&mut console);
    let made = "gql default INSERT (:Person {name: 'Ada'})";
    drop(super::ask_for(&mut console, made, 1, "ok"));
    sign_in(&addr, dir.path());
    let all = json!({ "sees": "something", "nodes": ["Person"], "edges": [] });
    assert_eq!(labels(&addr), all);
    let told = found(&addr, "gql", "MATCH (p) RETURN p.name", &json!({}));
    assert_eq!(told["rows"], json!([["Ada"]]));
}
