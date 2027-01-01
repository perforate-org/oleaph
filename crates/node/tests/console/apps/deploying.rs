//! What a build left, put in place with its files by `oleaph deploy`.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use sha2::{Digest as _, Sha256};

use super::migrations::unchanged;
use super::{
    GUEST, WEB_GUEST, committee_of_one, controlled_from, edition_of, http, http_until, on_ledger,
    peer_of,
};
use crate::objects::{SECRET, keeping, s3};
use crate::tenants::{free_door, hosting, lodge};
use crate::{Console, OLEAPH, ask_for, key_of, once};

/// Waits, through rounds of the node's `chore`, until the app under the path
/// `site.1` at `site.0` answers the path `asked.0` with `asked.1`.
pub(crate) fn answers(console: &mut Console, chore: &str, site: (&str, &str), asked: (&str, &str)) {
    let target = format!("{}/{}", site.1, asked.0);
    let mut shown = String::new();
    let answered = console.rounds_until(chore, |_| {
        shown = http(site.0, "GET", &target, "");
        shown.starts_with("HTTP/1.1 200 ") && shown.ends_with(&format!("\r\n\r\n{}", asked.1))
    });
    assert!(answered, "{target}: {shown}");
}

/// Writes [`WEB_GUEST`] to `to` with `new` over the first `old` in it, which
/// is as long: another version of it.
pub(crate) fn patched(old: &[u8], new: &[u8], to: &Path) {
    assert_eq!(old.len(), new.len(), "in its place");
    let mut app = std::fs::read(WEB_GUEST).unwrap();
    let at = app.windows(old.len()).position(|part| part == old).unwrap();
    let named = app.iter_mut().skip(at).zip(new);
    named.for_each(|(byte, other)| *byte = *other);
    std::fs::write(to, app).unwrap();
}

/// Leaves in `folder` what a build would: the app in the file `app`, and a
/// script of 4,000 lines which starts with `first`, for the bucket `pages`:
/// the script's name.
pub(crate) fn built(folder: &Path, app: &str, first: &str) -> String {
    let mut script = format!("{first}\n");
    for line in 0..4000_u32 {
        writeln!(
            script,
            "const n{line} = {};",
            line.wrapping_mul(7919) % 1013
        )
        .unwrap();
    }
    let digest = Sha256::digest(script.as_bytes());
    let mut name = String::new();
    for byte in digest {
        write!(name, "{byte:02x}").unwrap();
    }
    name.push_str(".js");
    let files = folder.join("files");
    if files.exists() {
        std::fs::remove_dir_all(&files).unwrap();
    }
    std::fs::create_dir_all(&files).unwrap();
    std::fs::write(files.join(&name), script).unwrap();
    let _size = std::fs::copy(app, folder.join("app.wasm")).unwrap();
    let said =
        format!(r#"{{"format": 1, "bucket": "pages", "families": {{"/page.*.js": ["{name}"]}}}}"#);
    std::fs::write(folder.join("app.json"), said).unwrap();
    name
}

/// Has `deploy` put versions of the app `site` that builds leave in place,
/// with the files of each: `runs` waits until the app answers the path it is
/// given with that, and `holds` tells whether the bucket has a key.
fn deploys(
    deploy: impl Fn(&[&str]) -> (bool, String),
    mut runs: impl FnMut(&str, &str),
    holds: impl Fn(&str) -> bool,
) {
    let folder = tempfile::tempdir().unwrap();
    let from = ["--from", folder.path().to_str().unwrap()];
    let preview = [from.as_slice(), &["--preview"]].concat();
    let shown = |told: (bool, String)| {
        assert!(told.0, "{}", told.1);
        told.1
    };
    let before = tempfile::tempdir().unwrap();
    let guest = unchanged(before.path());
    let (old, new) = (edition_of(&guest), edition_of(WEB_GUEST));
    let first = built(folder.path(), &guest, "// one");
    let (early, why) = deploy(&preview);
    assert!(!early && why.contains("site is not installed"), "{why}");
    let sent = shown(deploy(&from));
    assert!(
        sent.starts_with("files: 1 sent, 0 there already\nok: "),
        "{sent}"
    );
    assert!(
        sent.contains(&format!(" run version {old} of site ")),
        "{sent}"
    );
    assert!(holds(&first) && holds(&format!("{first}.br")), "{first}");
    runs("echo?arg=a", "a");
    let again = shown(deploy(&from));
    assert!(
        again.starts_with("files: 0 sent, 1 there already\n"),
        "{again}"
    );

    let second = built(folder.path(), WEB_GUEST, "// two");
    let tried = shown(deploy(&preview));
    let (hash, _) = first.split_once('.').unwrap();
    assert!(
        tried.starts_with(
            "files: 1 sent, 0 there already\ntold by what changed since older ones: 1\nok: "
        ),
        "{tried}"
    );
    assert!(
        tried.contains(&format!(" version {new} of site to try")),
        "{tried}"
    );
    assert!(holds(&format!("{second}.{hash}.dcz")), "{second}");
    runs("echo?arg=b", "b");
    drop(shown(deploy(&from)));
    runs("count", "0");
    assert!(holds(&first), "for the version before");

    // The next one has another file, and pages still ask for that of this one.
    let next = folder.path().join("next");
    patched(b"the-file-of-one", b"the-file-of-two", &next);
    let third = built(folder.path(), next.to_str().unwrap(), "// three");
    std::fs::remove_file(next).unwrap();
    drop(shown(deploy(&from)));
    for file in ["the-file-of-two", "the-file-of-one"] {
        runs(&format!("left/{file}"), file);
    }

    let script = folder.path().join("files").join(&third);
    std::fs::write(script, "another").unwrap();
    let (done, wrong) = deploy(&from);
    assert!(
        !done && wrong.contains("does not hold what its name says"),
        "{wrong}"
    );
    goes_back_to_no_older_go(folder.path(), || deploy(&from));
}

/// Checks that `deploy` does not put what `folder` has over a version that was
/// built with a newer Go.
fn goes_back_to_no_older_go(folder: &Path, deploy: impl Fn() -> (bool, String)) {
    let app = folder.join("made");
    let puts = |go: &str| {
        made_with(go, WEB_GUEST, &app);
        let _script = built(folder, app.to_str().unwrap(), &format!("// {go}"));
        deploy()
    };
    let (newer, said) = puts("go1.27.6");
    assert!(newer, "{said}");
    let (older, why) = puts("go1.20.0");
    assert!(!older && why.contains("--older-go"), "{why}");
}

#[test]
fn a_controller_deploys_what_a_build_left_with_its_files() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut console, web, peer) = controlled_from(dir.path(), afar.path());
    let client_key = key_of(afar.path());
    let afar = afar.path().to_str().unwrap();
    drop(ask_for(
        &mut console,
        &format!("controllers default {client_key}"),
        1,
        "ok: ",
    ));
    let joins = ["--dir", afar, "--peer", &peer];
    let console = RefCell::new(console);
    deploys(
        |rest| once("deploy", &[["site"].as_slice(), &joins, rest].concat()),
        |target, answer| {
            let site = (web.as_str(), "/default/site");
            answers(&mut console.borrow_mut(), "keep", site, (target, answer));
        },
        |key| {
            let head = [["head", "pages", key].as_slice(), &joins].concat();
            drop(head);
            let kept = console
                .borrow_mut()
                .ask(&format!("get objects/pages/k/{key}"), 1);
            !kept.starts_with("ok: nothing") && !kept.starts_with("error")
        },
    );
    assert!(console.into_inner().quit().is_empty(), "nothing more");
}

#[test]
fn a_controller_deploys_on_a_bft_space() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let stranger = tempfile::tempdir().unwrap();
    let keys = (afar.path(), stranger.path());
    let (mut console, addr, charter) = committee_of_one(dir.path(), keys);
    drop(ask_for(&mut console, "put a plain", 1, "ok at"));
    console.after("record");
    let console = RefCell::new(console);
    let on = |command: &str, rest: &[&str]| on_ledger((command, afar.path(), &charter), rest);
    let deploy = |rest: &[&str]| {
        let afar = afar.path().to_str().unwrap();
        let joins = ["site", "--dir", afar, "--charter", &charter];
        let named = ["--space", "ledger"];
        once("deploy", &[joins.as_slice(), &named, rest].concat())
    };
    deploys(
        deploy,
        |target, answer| {
            let site = (addr.as_str(), "/ledger/site");
            answers(&mut console.borrow_mut(), "send", site, (target, answer));
        },
        |key| {
            let (_, kept) = on("client", &["get", &format!("objects/pages/k/{key}")]);
            !kept.is_empty() && !kept.starts_with("error")
        },
    );
    assert!(console.into_inner().quit().is_empty(), "nothing more");
}

#[test]
fn a_job_of_a_publisher_asks_the_node_over_http() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut console, web, _) = controlled_from(dir.path(), afar.path());
    let folder = tempfile::tempdir().unwrap();
    let _script = built(folder.path(), GUEST, "// one");
    let job = "github https://token.actions.githubusercontent.com 12 3 deploy.yml live branch:main";
    let mut enrol = |of: &str, lines| {
        // It lists them all.
        let listed = console.ask(&format!("publishers default add {of} {job}"), lines);
        let mut numbered = listed.lines().filter_map(|line| line.split_once(' '));
        let its = numbered.find(|(_, said)| said.starts_with(&format!("{of} github ")));
        its.unwrap_or_else(|| panic!("{listed}")).0.to_owned()
    };
    let given = enrol("site bucket:pages", 1);
    let without = enrol("site", 2);
    let node = format!("http://{web}");
    let from = folder.path().to_str().unwrap();
    let deploy = |(app, publisher): (&str, &str), rest: &[&str]| {
        let to = [app, "--to", &node, "--publisher", publisher, "--from", from];
        once("deploy", &[to.as_slice(), rest].concat())
    };
    // The audience is of all that the job asks for, and nothing else is told.
    let (told, live) = deploy(("site", &given), &["--audience"]);
    let audience = live.trim().strip_prefix("oleaph:").unwrap_or_default();
    assert!(told && audience.len() == 43, "{live}");
    let (_, tried) = deploy(("site", &given), &["--audience", "--preview"]);
    let (_, shown) = deploy(("site", &given), &["--audience", "--pr", "7"]);
    let (_, closed) = deploy(("site", &given), &["--audience", "--pr", "7", "--close"]);
    let (_, other) = deploy(("site", &given), &["--audience", "--pr", "8"]);
    let audiences = BTreeSet::from([&live, &tried, &shown, &closed, &other]);
    assert_eq!(audiences.len(), 5, "each right has its own");
    assert!(shown.starts_with("oleaph:"), "{shown}");
    assert!(closed.starts_with("oleaph:"), "{closed}");
    for (whose, rest, why) in [
        (
            ("site", given.as_str()),
            [].as_slice(),
            "the job has no token",
        ),
        (("shop", &given), &["--audience"], "of the app site"),
        (("site", &without), &["--audience"], "for the bucket pages"),
        (("site", &"0".repeat(32)), &["--audience"], "answered 404"),
    ] {
        let (done, said) = deploy(whose, rest);
        assert!(!done && said.contains(why), "{said}");
    }
    assert!(console.quit().is_empty(), "nothing more");
}

/// The app in the file `app`, which says that it was built with `go`, as `to`.
fn made_with(go: &str, app: &str, to: &Path) {
    let name = "oleaph:built";
    let said = format!(r#"{{"go":"{go}","sdk":"v0.3.1","commit":"72e1"}}"#);
    let mut body = std::fs::read(app).unwrap();
    // A custom section: its kind, its size and its name, whose size is one byte.
    let sizes =
        [[" ", name, &said].concat().len(), name.len()].map(|size| u8::try_from(size).unwrap());
    let [whole, named] = sizes;
    assert!(whole < 0x80, "of one byte");
    body.extend([0, whole, named]);
    body.extend([name.as_bytes(), said.as_bytes()].concat());
    std::fs::write(to, body).unwrap();
}

#[test]
fn a_job_builds_what_is_live_again_once_and_goes_back_to_no_older_go() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut console, web, _) = controlled_from(dir.path(), afar.path());
    let folder = tempfile::tempdir().unwrap();
    let key = folder.path().join("key");
    let key = key.to_str().unwrap();
    let (_, mine) = once("key", &[key, "--publisher"]);
    let enrolled = format!("publishers default add site bucket:pages key {mine} live");
    let listed = console.ask(&enrolled, 1);
    let number = listed.trim().split(' ').next().unwrap();
    let (node, from) = (format!("http://{web}"), folder.path().to_str().unwrap());
    let to = ["site", "--to", &node, "--publisher", number, "--from", from];
    let deploy = |rest: &[&str]| once("deploy", &[to.as_slice(), rest].concat());
    let signed = ["--key", key, "--repository", "shop", "--branch", "main"];
    let puts = |rest: &[&str]| deploy(&[signed.as_slice(), rest].concat());
    let put = |rest: &[&str], why: &str| {
        let (done, said) = puts(rest);
        assert!(done && said.contains(why), "{said}");
    };
    let refused = |rest: &[&str], why: &str| {
        let (done, said) = puts(rest);
        assert!(!done && said.contains(why), "{said}");
    };
    let app = folder.path().join("made");
    let leaves = |go: &str, first: &str| {
        made_with(go, WEB_GUEST, &app);
        built(folder.path(), app.to_str().unwrap(), first)
    };

    let _one = leaves("go1.27.5", "// one");
    put(&[], "");
    let (told, live) = deploy(&["--live"]);
    let turn = live.lines().find_map(|line| line.strip_prefix("turn="));
    let turn = turn.unwrap_or_else(|| panic!("{live}"));
    let whole = format!("turn={turn}\ngo=go1.27.5\nsdk=v0.3.1\ncommit=72e1");
    assert!(told && live.trim() == whole, "{live}");

    // What is there is not put there again, and what was built of an older one is
    // not put over a newer one.
    put(&["--after", turn], " of site already");
    let _two = leaves("go1.27.6", "// two");
    refused(&["--after", "0"], "the live version has changed");
    put(&["--after", turn], " run version ");

    // It says so whether or not it reaches the database of vulnerabilities.
    let _old = leaves("go1.20.0", "// three");
    refused(&[], "--older-go");
    put(&["--older-go"], "");
    assert!(console.quit().is_empty(), "nothing more");
}

/// A checkout in `dir` of the branch `main` of a repository, and its commit.
pub(super) fn checkout(dir: &Path) -> String {
    let git = |line: &str| {
        let mut git = Command::new("git");
        let ran = git.current_dir(dir).args(line.split(' ')).output().unwrap();
        assert!(ran.status.success(), "{line}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap().trim().to_owned()
    };
    let _made = git("init --initial-branch=main");
    let _named = git("remote add origin https://me:hush@git.example/shop");
    let _committed = git(
        "-c user.name=me -c user.email=me@git.example -c commit.gpgsign=false \
         commit --allow-empty --message=one",
    );
    git("rev-parse HEAD")
}

//= docs/apps.md#see-who-published-what
//# it is its principal in place of the service, and what it says of the
//# repository, the branch and the commit
#[test]
fn a_machine_puts_an_app_with_a_key_of_its_own() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut console, web, _) = controlled_from(dir.path(), afar.path());
    let folder = tempfile::tempdir().unwrap();
    let _script = built(folder.path(), GUEST, "// one");
    let commit = checkout(folder.path());
    let key = |whose: &str| {
        let at = folder.path().join(whose);
        let (told, principal) = once("key", &[at.to_str().unwrap(), "--publisher"]);
        assert!(told, "{principal}");
        principal
    };
    let (mine, _other) = (key("mine"), key("other"));
    let enrolled = format!("publishers default add site bucket:pages key {mine} live");
    let listed = console.ask(&enrolled, 1);
    let number = listed.trim().split(' ').next().unwrap();
    let node = format!("http://{web}");
    let deploy = |rest: &[&str]| {
        let to = ["site", "--to", &node, "--publisher", number, "--from", "."];
        let mut deploy = Command::new(OLEAPH);
        let deploy = deploy.current_dir(folder.path()).arg("deploy");
        let ran = deploy.args(to).args(rest).output().unwrap();
        let said = [ran.stdout, ran.stderr].concat();
        (ran.status.success(), String::from_utf8(said).unwrap())
    };
    for (rest, why) in [
        (["--key", "none"].as_slice(), "No such file"),
        (&["--key", "other"], "answered 40"),
        (&["--key", "mine", "--branch", ""], "each with a name"),
    ] {
        let (done, said) = deploy(rest);
        assert!(!done && said.contains(why), "{said}");
    }
    let (done, said) = deploy(&["--key", "mine"]);
    assert!(done, "{said}");
    let told = console.ask("history default site", 1);
    let by =
        format!(" publisher {number} key {mine} https://git.example/shop branch:main {commit}");
    assert!(told.trim().ends_with(&by), "{told}");
    assert!(console.quit().is_empty(), "nothing more");
}

//= docs/apps.md#set-an-app-up-once
//# In a `bft` space its job says why that failed, if it did.
#[test]
fn a_machine_puts_an_app_on_a_bft_space_whose_controller_approves() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut console, web, charter) = committee_of_one(dir.path(), (afar.path(), afar.path()));
    drop(ask_for(&mut console, "put a plain", 1, "ok at"));
    console.after("record");
    let folder = tempfile::tempdir().unwrap();
    let first = unchanged(folder.path());
    let script = built(folder.path(), &first, "// one");
    let _commit = checkout(folder.path());
    let key = |whose: &str| {
        let at = folder.path().join(whose);
        let (told, principal) = once("key", &[at.to_str().unwrap(), "--publisher"]);
        assert!(told, "{principal}");
        principal
    };
    let (mine, _other) = (key("mine"), key("other"));
    let on = |command: &str, rest: &[&str]| on_ledger((command, afar.path(), &charter), rest);
    let enrol = |right: &str| {
        let whom = ["publishers", "add", "site", "bucket:pages", "key", &mine];
        let (done, listed) = on("apps", &[whom.as_slice(), &[right]].concat());
        assert!(done, "{listed}");
        let added = listed.lines().find(|line| line.ends_with(right));
        added.unwrap().split(' ').next().unwrap().to_owned()
    };
    let (candidate, live) = (enrol("candidate"), enrol("live"));
    let node = format!("http://{web}");
    let deploy = |publisher: &str, rest: &[&str]| {
        let to = ["site", "--space", "ledger", "--to", &node];
        let by = ["--publisher", publisher, "--from", "."];
        let mut deploy = Command::new(OLEAPH);
        let deploy = deploy.current_dir(folder.path()).arg("deploy");
        let ran = deploy.args(to).args(by).args(rest).output();
        let ran = ran.unwrap();
        let said = [ran.stdout, ran.stderr].concat();
        (ran.status.success(), String::from_utf8(said).unwrap())
    };
    let puts = |publisher: &str, rest: &[&str]| {
        let (done, said) = deploy(publisher, &[&["--key", "mine"], rest].concat());
        assert!(done, "{said}");
        said
    };
    for (publisher, whose, why) in [
        (&live, "other", "answered 40"),
        (&candidate, "mine", "answered 403"),
    ] {
        let (done, said) = deploy(publisher, &["--key", whose]);
        assert!(!done && said.contains(why), "{said}");
    }

    // One that may put it live needs no one else.
    let _live = puts(&live, &[]);
    let site = (web.as_str(), "/ledger/site");
    answers(&mut console, "send", site, ("echo?arg=a", "a"));
    let (_, kept) = on("client", &["get", &format!("objects/pages/k/{script}")]);
    assert!(!kept.is_empty() && !kept.starts_with("error"), "{kept}");

    // A controller signs who gets a version first, so no job says that.
    let refused = folder.path().join("refused.wasm");
    patched(b"the-file-of-one", b"the-file-of-two", &refused);
    let refused = refused.to_str().unwrap();
    let _refused = built(folder.path(), refused, "// three");
    let (gradual, why) = deploy(&live, &["--key", "mine", "--gradual"]);
    assert!(!gradual && why.contains("ask without a plan"), "{why}");

    // One that no member can run is refused with what they say of it.
    let broken = folder.path().join("broken.wasm");
    std::fs::write(&broken, b"no component").unwrap();
    let _broken = built(folder.path(), broken.to_str().unwrap(), "// four");
    let (runs, reason) = deploy(&live, &["--key", "mine"]);
    assert!(!runs && reason.contains("cannot run the app"), "{reason}");

    // A candidate is kept, and shown to all once the controller approves it.
    // The node counts the files of what the space did not take as left since
    // then, and not those of the live version.
    let _next = built(folder.path(), WEB_GUEST, "// two");
    let _kept = puts(&candidate, &["--preview"]);
    answers(&mut console, "send", site, ("echo?arg=a", "a"));
    let is_left = |file: &str| {
        let record = format!("objects/pages/k/versions/site/{}.json", edition_of(file));
        let (_, record) = on("client", &["get", &record]);
        assert!(record.contains("\"names\""), "{record}");
        record.contains("\"replaced\":1")
    };
    assert!(is_left(refused) && !is_left(&first), "what is in use");
    let edition = edition_of(WEB_GUEST).to_string();
    let (switched, shown) = on("apps", &["switch", "site", &edition]);
    assert!(switched, "{shown}");
    let answered = console.rounds_within("send", 100, |_| {
        http(&web, "GET", "/ledger/site/", "").starts_with("HTTP/1.1 200 ")
    });
    assert!(answered, "the next version");

    // The app of a pull request is set up with the config of the app itself.
    let pulls = enrol("pr");
    let _tests = built(folder.path(), GUEST, "// three");
    let config = |text: &str| {
        let file = folder.path().join("config");
        std::fs::write(&file, text).unwrap();
        let told = on("apps", &["config", "site", file.to_str().unwrap()]);
        assert!(told.0, "{told:?}");
    };
    config("none");
    let (done, said) = deploy(&pulls, &["--key", "mine", "--pr", "7"]);
    assert!(!done && said.contains("no such config"), "{said}");
    config("yen");
    let _shows = puts(&pulls, &["--pr", "7"]);
    let (_, heard) = on("client", &["get", "app/site-pr-7/config"]);
    assert!(heard.contains("yen"), "{heard}");
    assert!(console.quit().is_empty(), "nothing more");
}

/// What a Radicle node's CI broker reads and logs of `oleaph radicle site` in
/// `dir`, which has another adapter do the build, for telling it `told` of the
/// repository `rad:z1`: whether all went well comes first. Each of `env` is
/// set for it to `.`.
fn broker(dir: &Path, adapter: &str, told: &str, env: &[&str]) -> (bool, String, String) {
    let mut radicle = Command::new(OLEAPH);
    let radicle = radicle.current_dir(dir).args(["radicle", "site"]);
    let options = ["--key", "mine", "--settings", "to.toml", "--storage", "rad"];
    let radicle = radicle.args(options).args(["--", "sh", "-c", adapter]);
    let radicle = radicle.envs(env.iter().map(|name| (name, ".")));
    let radicle = radicle.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut radicle = radicle.stderr(Stdio::piped()).spawn().unwrap();
    let line = format!(
        r#"{{"request":"trigger","version":1,"repository":{{"id":"rad:z1","name":"site","description":"","private":false,"default_branch":"main","delegates":[]}},{told}}}"#
    );
    let mut input = radicle.stdin.take().unwrap();
    writeln!(input, "{line}").unwrap();
    drop(input);
    let ran = radicle.wait_with_output().unwrap();
    let [read, logged] = [ran.stdout, ran.stderr].map(|said| String::from_utf8(said).unwrap());
    (ran.status.success(), read, logged)
}

//= docs/apps.md#publish-from-radicle
//# The app gets what the delegates of the repository agree that its default branch is at.
//= docs/apps.md#publish-from-radicle
//# such a push is built if the broker's filters let it, but not deployed.
#[test]
fn what_a_radicle_node_tells_of_is_built_and_put_in_place() {
    const BEGUN: &str = r#"{"response":"triggered","run_id":{"id":"one"}}"#;
    const GOOD: &str = r#"{"response":"finished","result":"success"}"#;
    const BAD: &str = r#"{"response":"finished","result":"failure"}"#;
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut console, web, _) = controlled_from(dir.path(), afar.path());
    let folder = tempfile::tempdir().unwrap();
    let at = folder.path();
    let _script = built(at, GUEST, "// one");
    let commit = checkout(at);
    let bare = ["clone", "--quiet", "--bare", ".", "rad/z1"];
    let cloned = Command::new("git").current_dir(at).args(bare).status();
    assert!(cloned.unwrap().success(), "the node's own copy");
    let (made, key) = once("key", &[at.join("mine").to_str().unwrap(), "--publisher"]);
    assert!(made, "{key}");
    let mut enrol = |right: &str, lines| {
        let adds = format!("publishers default add site bucket:pages key {key} {right}");
        let listed = console.ask(&adds, lines);
        let mut all = listed.lines().filter(|line| line.ends_with(right));
        all.next().unwrap().split(' ').next().unwrap().to_owned()
    };
    let (live, pulls) = (enrol("live", 1), enrol("pr", 2));
    let settings = |merged: &str| {
        let text = format!(
            "[deploy.site]\nto = \"http://{web}\"\npublisher = \"{merged}\"\n\
             pr-publisher = \"{pulls}\"\nfrom = \".\"\n"
        );
        std::fs::write(at.join("to.toml"), text).unwrap();
    };
    settings(&live);
    let says = |last: &str| format!("read told; echo '{BEGUN}'; echo '{last}'");
    let push = |tip: &str| {
        format!(
            r#""event_type":"push","before":"{tip}","after":"{tip}","branch":"main","commits":["{tip}"]"#
        )
    };

    // A build that failed is told as it is.
    let failed = broker(at, &says(BAD), &push(&commit), &[]);
    assert_eq!(failed, (true, format!("{BEGUN}\n{BAD}\n"), String::new()));
    // Anybody may push a branch of that name, which the node does not take for
    // the repository's.
    let good = format!("{BEGUN}\n{GOOD}\n");
    let logs = |told: &str, env: &[&str]| {
        let (went, heard, log) = broker(at, &says(GOOD), told, env);
        assert!(went && heard == good, "{heard}{log}");
        log
    };
    let astray = logs(&push(&"0a".repeat(20)), &[]);
    assert!(astray.starts_with("not deployed: "), "{astray}");
    // Nor is what is built from a folder at any commit.
    let local = logs(&push(&commit), &["RADICLE_CI_ADAPTER_SOURCE_DIR"]);
    assert_eq!(local, "", "built alone");
    // No word on how it went is no good one.
    for silent in [
        "read told",
        "read told; echo hello",
        "exit 1",
        &format!("{}; exit 1", says(GOOD)),
    ] {
        let (ended, heard, why) = broker(at, silent, &push(&commit), &[]);
        assert!(!ended && !heard.contains(GOOD), "{silent}: {heard}{why}");
    }
    let none = "ok: site has no history";
    assert_eq!(console.ask("history default site", 1).trim(), none);

    let placed = logs(&push(&commit), &[]);
    assert!(placed.contains("\nok: "), "{placed}");
    let told = console.ask("history default site", 1);
    let by = format!(" publisher {live} key {key} rad:z1 branch:main {commit}");
    assert!(told.trim().ends_with(&by), "{told}");

    let patch = format!(
        r#""event_type":"patch","action":"Created","patch":{{"id":"{}","after":"{commit}","commits":["{commit}"]}}"#,
        "0000000000007".to_owned() + &"b".repeat(27)
    );
    let shown = logs(&patch, &[]);
    assert!(shown.contains(" of site-pr-7 "), "{shown}");

    // What could not be put in place is a failure to the broker too.
    settings(&"0".repeat(32));
    let (done, read, logged) = broker(at, &says(GOOD), &push(&commit), &[]);
    assert!(!done && read == format!("{BEGUN}\n{BAD}\n"), "{read}");
    assert!(logged.contains("answered 404"), "{logged}");
    assert!(console.quit().is_empty(), "nothing more");
}

#[test]
fn a_deploy_removes_the_files_of_a_version_long_gone() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let client_key = key_of(afar.path());
    let node_key = key_of(&dir.path().join("node"));
    let (mut console, addr) = keeping(dir.path(), &["--client", &client_key]);
    drop(ask_for(
        &mut console,
        &format!("controllers default {client_key}"),
        1,
        "ok: ",
    ));
    let peer = peer_of(&mut console, &node_key);
    let file = "0a".repeat(32);
    let gone = format!(r#"{{"names":["{file}"],"families":{{}},"recorded":1,"replaced":2}}"#);
    let of_gone = "/pages/versions/site/0123456789ab.json";
    for (path, body) in [
        ("/pages", ""),
        (&format!("/pages/{file}"), "gone"),
        (&format!("/pages/{file}.br"), "gone"),
        (of_gone, &gone),
    ] {
        let put = s3(&addr, ("PUT", path), SECRET, body);
        assert!(put.starts_with("HTTP/1.1 200 "), "{path}: {put}");
    }
    let folder = tempfile::tempdir().unwrap();
    let name = built(folder.path(), GUEST, "// one");
    let from = folder.path().to_str().unwrap();
    let joins = ["--dir", afar.path().to_str().unwrap(), "--peer", &peer];
    let (done, told) = once(
        "deploy",
        &[["site", "--from", from].as_slice(), &joins].concat(),
    );
    assert!(done, "{told}");
    assert!(
        told.contains("\nfiles of older versions removed: 2\nok: "),
        "{told}"
    );
    let listed = s3(&addr, ("GET", "/pages"), SECRET, "");
    assert!(
        listed.contains(&name) && !listed.contains(&file) && !listed.contains("0123456789ab"),
        "{listed}"
    );
    assert!(console.quit().is_empty(), "nothing more");
}

/// Runs `oleaph` with `args` in `folder`: whether it did it, and what it said.
fn run_in(folder: &Path, args: &[&str]) -> (bool, String) {
    let mut oleaph = Command::new(OLEAPH);
    let output = oleaph.current_dir(folder).args(args).output().unwrap();
    let said = [output.stdout, output.stderr].concat();
    (output.status.success(), String::from_utf8(said).unwrap())
}

/// Has a space whose controller gives `oleaph` the options `joins` set the app
/// `site` up: it fails, and then writes what `oleaph.toml` says, once.
fn sets_up(joins: &[&str]) {
    let project = tempfile::tempdir().unwrap();
    let project = project.path();
    let _script = built(&project.join("dist/oleaph"), GUEST, "// one");
    let does = |words: &[&str]| {
        let (done, said) = run_in(project, words);
        assert!(done, "{said}");
        said
    };
    let fails = |words: &[&str], why: &str| {
        let (done, said) = run_in(project, words);
        assert!(!done && said.contains(why), "{said}");
    };
    std::fs::write(project.join("bad"), "none").unwrap();
    let apps = [["apps"].as_slice(), joins].concat();
    let deploy = [["deploy", "site"].as_slice(), joins].concat();
    let _told = does(&[apps.as_slice(), &["config", "site", "bad"]].concat());
    fails(&deploy, "no such config");
    let versions = [apps.as_slice(), &["versions", "site"]].concat();
    fails(&versions, "site is not installed");

    let settings = |currency: &str| {
        let text = format!("[deploy.site.setup]\ncurrency = '{currency}'\n");
        std::fs::write(project.join("oleaph.toml"), text).unwrap();
    };
    let get = [["client"].as_slice(), joins, &["get", "app/site/config"]].concat();
    // The second one runs no setup.
    for currency in ["JPY", "USD"] {
        settings(currency);
        let _deployed = does(&deploy);
        let kept = does(&get);
        assert!(kept.contains(r#"{"currency":"JPY"}"#), "{kept}");
    }
}

#[test]
fn a_deploy_tells_a_setup_what_the_settings_say() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut console, _web, peer) = controlled_from(dir.path(), afar.path());
    let controls = format!("controllers default {}", key_of(afar.path()));
    drop(ask_for(&mut console, &controls, 1, "ok: "));
    let afar = afar.path().to_str().unwrap();
    sets_up(&["--dir", afar, "--peer", &peer]);
    assert!(console.quit().is_empty(), "nothing more");
}

#[test]
fn a_deploy_on_a_bft_space_tells_a_setup_what_the_settings_say() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let stranger = tempfile::tempdir().unwrap();
    let keys = (afar.path(), stranger.path());
    let (mut console, _addr, charter) = committee_of_one(dir.path(), keys);
    drop(ask_for(&mut console, "put a plain", 1, "ok at"));
    console.after("record");
    let afar = afar.path().to_str().unwrap();
    sets_up(&["--dir", afar, "--charter", &charter, "--space", "ledger"]);
    assert!(console.quit().is_empty(), "nothing more");
}

//= docs/apps.md#follow-a-branch
//# The folder that it gets has the files of the commit only.
//= docs/apps.md#follow-a-branch
//# A version that a controller went back from stays away until there is a new commit.
#[test]
fn a_branch_is_followed_wherever_git_is_spoken() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut console, web, _) = controlled_from(dir.path(), afar.path());
    let whole = tempfile::tempdir().unwrap();
    let folder = |name: &str| whole.path().join(name).to_str().unwrap().to_owned();
    let (key, url, copy) = (folder("mine"), folder("shop"), folder("copy"));
    let (made, principal) = once("key", &[&key, "--publisher"]);
    assert!(made, "{principal}");
    let adds = format!("publishers default add site bucket:pages key {principal} live");
    let listed = console.ask(&adds, 1);
    let publisher = listed.split(' ').next().unwrap();
    let app = Path::new(&url).join("app");
    std::fs::create_dir_all(&app).unwrap();
    let git = |line: &str| {
        let mut git = Command::new("git");
        let git = git.args(["-C", &url]).env("GIT_CONFIG_GLOBAL", "/dev/null");
        let git = git.args(["-c", "user.name=me", "-c", "user.email=me@git.example"]);
        let ran = git.args(line.split(' ')).output().unwrap();
        assert!(ran.status.success(), "{line}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap().trim().to_owned()
    };
    let _made = git("init --initial-branch=trunk");
    let settings = format!("[deploy.site]\nto = \"http://{web}\"\npublisher = \"{publisher}\"\n");
    std::fs::write(Path::new(&url).join("oleaph.toml"), settings).unwrap();
    let commits = |guest: &str, script: &str| {
        let _script = built(&app, guest, script);
        let _added = git("add --all");
        let _committed = git("commit --quiet --message=new");
        git("rev-parse HEAD")
    };
    let line = [
        "site",
        "--key",
        &key,
        "--repository",
        &url,
        "--folder",
        &copy,
    ];
    let follow = |options: &[&str], program: &str| {
        let builder = ["--", "sh", "-c", program];
        once("follow", &[&line, options, &builder].concat())
    };
    // The build finds the files of the commit, and nothing else.
    let build = "test ! -e .git && test ! -e dist && mkdir dist && cp -r app dist/oleaph";

    let first = commits(&unchanged(whole.path()), "// one");
    for (options, program, why) in [
        (["--once"].as_slice(), "exit 3", "sh failed: "),
        (&["--once", "--branch", "main"], build, "no branch main"),
    ] {
        let (placed, told) = follow(options, program);
        assert!(!placed && told.contains(why), "{told}");
    }
    let (placed, told) = follow(&["--once"], build);
    assert!(placed, "{told}");
    assert!(told.starts_with(&format!("trunk at {first}\n")), "{told}");
    let history = console.ask("history default site", 1);
    let by = format!(" publisher {publisher} key {principal} {url} branch:trunk {first}");
    assert!(history.trim().ends_with(&by), "{history}");
    let nothing_new = follow(&["--once"], "exit 3");
    assert_eq!(nothing_new, (true, String::new()));

    // A version which another takes the place of before it runs is not kept.
    let runs = console.rounds_until("beat", |console| {
        !console.ask("apps", 1).contains(" starting ")
    });
    assert!(runs, "never set up");

    // It goes on by itself, and tells what it did and what it could not.
    let second = commits(WEB_GUEST, "// two");
    let first_line = |program: &str| {
        let (hears, speaks) = std::io::pipe().unwrap();
        let mut follows = {
            // What starts it holds the pipe open as long as it lasts.
            let mut starts = Command::new(OLEAPH);
            let starts = starts.arg("follow").args(line);
            let starts = starts.args(["--", "sh", "-c", program]);
            let starts = starts.stdout(speaks.try_clone().unwrap()).stderr(speaks);
            starts.spawn().unwrap()
        };
        let (tells, first_heard) = std::sync::mpsc::channel();
        let hearing = std::thread::spawn(move || {
            let mut said = String::new();
            let _length = BufReader::new(hears).read_line(&mut said).unwrap();
            tells.send(said)
        });
        // It goes on without a word where it does not tell.
        let said = first_heard.recv_timeout(Duration::from_mins(1));
        follows.kill().unwrap();
        let _ended = follows.wait().unwrap();
        let _heard = hearing.join().unwrap();
        said.unwrap()
    };
    let failed = first_line("exit 3");
    assert!(failed.starts_with("oleaph: sh failed: "), "{failed}");
    assert_eq!(first_line(build), format!("trunk at {second}\n"));
    // Nor does it put back what a controller took away.
    let back = console.ask("rollback default site", 1);
    assert!(back.starts_with("ok: "), "{back}");
    assert_eq!(follow(&["--once"], "exit 3"), (true, String::new()));
    assert!(console.quit().is_empty(), "nothing more");
}

//= docs/shared-shards.md#run-apps
//# A publisher puts versions of one app of the space in place without the owner's key.
#[test]
fn a_machine_puts_an_app_in_a_space_that_shares_a_shard_wherever_that_is() {
    let [node, ann, folder] = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let web = free_door();
    let lines = ("steward OWN", "100 1000");
    let more = ["--http", web.as_str()];
    let (mut console, charters, _args) = hosting(node.path(), &[], lines, &more);
    for shard in [91, 92] {
        let shared = console.ask(&format!("tenant 90 share {shard}"), 1);
        assert_eq!(shared, "ok", "{shard}");
    }
    assert!(lodge(ann.path(), &charters, &["open", "shop"]).0, "opened");
    let _commit = checkout(folder.path());
    std::fs::write(folder.path().join("app.json"), r#"{"format": 1}"#).unwrap();
    let at = folder.path().join("mine");
    let (made, mine) = once("key", &[at.to_str().unwrap(), "--publisher"]);
    assert!(made, "{mine}");
    let apps = |rest: &[&str]| {
        let given = charters.iter().flat_map(|charter| ["--charter", charter]);
        let joins = ["--dir", ann.path().to_str().unwrap()];
        let args = joins.into_iter().chain(given).chain(["--space", "shop"]);
        once(
            "apps",
            &args.chain(rest.iter().copied()).collect::<Vec<_>>(),
        )
    };
    let whom = ["publishers", "add", "site"];
    let files = apps(&[&whom, ["bucket:pages", "key", &mine, "live"].as_slice()].concat());
    assert!(!files.0 && files.1.contains("in a bucket"), "{}", files.1);
    let enrol = |right: &str| {
        let (done, listed) = apps(&[&whom, ["key", &mine, right].as_slice()].concat());
        assert!(done, "{listed}");
        let added = listed.lines().find(|line| line.ends_with(right));
        added.unwrap().split(' ').next().unwrap().to_owned()
    };
    let (candidate, live) = (enrol("candidate"), enrol("live"));
    let door = format!("http://{web}");
    let deploy = |publisher: &str, rest: &[&str]| {
        let to = ["site", "--space", "shop", "--to", &door, "--key", "mine"];
        let by = ["--publisher", publisher, "--from", "."];
        let mut deploy = Command::new(OLEAPH);
        let deploy = deploy.current_dir(folder.path()).arg("deploy");
        let ran = deploy.args(to).args(by).args(rest).output().unwrap();
        let said = [ran.stdout, ran.stderr].concat();
        (ran.status.success(), String::from_utf8(said).unwrap())
    };
    let puts = |publisher: &str, app: &str, rest: &[&str]| {
        let _size = std::fs::copy(app, folder.path().join("app.wasm")).unwrap();
        let (done, said) = deploy(publisher, rest);
        assert!(done, "{said}");
    };
    let echoes = || http(&web, "GET", "/shop/site/echo?arg=a", "").ends_with("\r\n\r\na");
    let first = unchanged(node.path());
    puts(&live, &first, &[]);
    assert!(echoes(), "the first version is there at once");
    puts(&live, &first, &[]);

    // The owner has the next one run, once it was tried.
    puts(&candidate, WEB_GUEST, &["--preview"]);
    assert!(echoes(), "the first still");
    let edition = edition_of(WEB_GUEST).to_string();
    let (switched, shown) = apps(&["switch", "site", &edition]);
    assert!(switched, "{shown}");
    let counts = |last: &str| {
        let said = http(&web, "POST", "/shop/site/count", "");
        assert!(said.ends_with(&format!("\r\n\r\n{last}")), "{said}");
    };
    // The node asks once a second whether an app takes any path.
    let count = (web.as_str(), "GET", "/shop/site/count");
    drop(http_until(&mut console, count, "HTTP/1.1 200"));
    counts("1");

    // Its publishers go where it goes.
    let home = console.ask("tenants 90", 1);
    let to = if home.contains("shop s91") { 92 } else { 91 };
    assert_eq!(console.ask(&format!("tenant 90 move 1 {to}"), 1), "ok");
    let mut listed = String::new();
    let is_moved = console.rounds_within("errand", 100, |asked| {
        listed = asked.ask("tenants 90", 1);
        listed.contains(&format!("shop s{to} open"))
    });
    assert!(is_moved, "{listed}");
    let next = folder.path().join("next.wasm");
    patched(b"the-file-of-one", b"the-file-of-two", &next);
    puts(&live, next.to_str().unwrap(), &[]);
    counts("2");
    assert!(apps(&["publishers", "remove", &live]).0, "it goes");
    let (done, said) = deploy(&live, &[]);
    assert!(!done && said.contains("answered 404"), "{said}");
    assert!(console.quit().is_empty(), "nothing more");
}
