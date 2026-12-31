//! A version of an app that some people get before everybody does.

use std::io::{Read as _, Write as _};

use oleaph_storage::Edition;

use super::deploying::patched;
use super::{
    WEB_GUEST, built, committee_of_one, controlled_from, edition_of, on_ledger,
    registered_committee, unchanged,
};
use crate::ledger::split_ledger;
use crate::tenants::{free_door, hosting, lodge};
use crate::{ANSWER_TIMEOUT, Console, ask_for, key_of, once};

/// Those who use the app.
const PEOPLE: usize = 24;

/// What the site of `space` at `addr` answers the person
/// `named` who visits `page`.
fn visit((space, addr): (&str, &str), page: &str, named: usize) -> String {
    let mut stream = std::net::TcpStream::connect(addr).unwrap();
    stream.set_read_timeout(Some(ANSWER_TIMEOUT)).unwrap();
    write!(
        stream,
        "GET /{space}/site/{page} HTTP/1.1\r\nhost: oleaph\r\nconnection: close\r\n\
         cookie: oleaph-person=p{named}\r\n\r\n"
    )
    .unwrap();
    let mut response = String::new();
    let _read = stream.read_to_string(&mut response).unwrap();
    response
}

/// Whether the person `named` gets [`WEB_GUEST`] of the site of the default
/// space at `addr`, which greets them, and not another version, which knows no
/// such page.
fn is_greeted(addr: &str, named: usize) -> bool {
    is_greeted_in("default", addr, named)
}

/// The same of the site of the space `space`.
fn is_greeted_in(space: &str, addr: &str, named: usize) -> bool {
    let response = visit((space, addr), "", named);
    response.starts_with("HTTP/1.1 200 ") && response.ends_with("\r\n\r\nhello")
}

/// One who controls the space of a node, where `peer` listens, from afar.
struct Afar {
    dir: tempfile::TempDir,
    peer: String,
}

impl Afar {
    /// What has a command join the cluster as who controls the space.
    fn joins(&self) -> [&str; 4] {
        let dir = self.dir.path().to_str().unwrap();
        ["--dir", dir, "--peer", &self.peer]
    }

    /// Steers the version of `site` that is on its way, by `words`: whether it
    /// did what it was to, and what was said.
    fn steers(&self, words: &[&str]) -> (bool, String) {
        once(
            "apps",
            &[&self.joins(), ["rollout", "site"].as_slice(), words].concat(),
        )
    }
}

/// A node with the app `site`, which one who controls its space from afar
/// deploys.
struct Site {
    console: Console,
    web: String,
    dir: tempfile::TempDir,
    afar: Afar,
    folder: tempfile::TempDir,
}

impl Site {
    fn new() -> Self {
        let (dir, its) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (mut console, web, peer) = controlled_from(dir.path(), its.path());
        let named = format!("controllers default {}", key_of(its.path()));
        drop(ask_for(&mut console, &named, 1, "ok: "));
        Self {
            console,
            web,
            dir,
            afar: Afar { dir: its, peer },
            folder: tempfile::tempdir().unwrap(),
        }
    }

    /// Deploys the component `app` by steps: what was said.
    fn deploys(&self, app: &str) -> String {
        let _script = built(self.folder.path(), app, "// a script");
        let from = self.folder.path().to_str().unwrap();
        let line = ["site", "--gradual", "--from", from];
        let (done, said) = once("deploy", &[line, self.afar.joins()].concat());
        assert!(done, "{said}");
        said
    }

    /// Goes to the steps of 5%, 25% and 50%.
    fn goes_on(&mut self) {
        for share in ["5%", "25%", "50%"] {
            let said = format!("ok: {share} of the people get version ");
            let _next = ask_for(&mut self.console, "rollout default site next", 3, &said);
        }
    }

    /// Waits, through rounds of the node's `keep`, until as many people as
    /// `right` takes get a version that greets them: which.
    fn greeted(&mut self, right: impl Fn(usize) -> bool) -> Vec<usize> {
        let mut them = Vec::new();
        let came = self.console.rounds_until("keep", |_| {
            let greets = |one: &usize| is_greeted(&self.web, *one);
            them = (0..PEOPLE).filter(greets).collect();
            right(them.len())
        });
        assert!(came, "{them:?}");
        them
    }

    /// The last `count` changes of the app, the newest first: a line each.
    fn history(&mut self, count: usize) -> Vec<String> {
        let told = ask_for(&mut self.console, "history default site", count, "20");
        told.lines().map(str::to_owned).collect()
    }

    /// Whether [`WEB_GUEST`] is what everybody gets again, through rounds of
    /// the node's `beat`, before each of which people `ask` at the address
    /// given.
    fn stops_by_itself(&mut self, mut ask: impl FnMut(&str)) -> bool {
        let settled = everybody(edition_of(WEB_GUEST));
        self.console.rounds_until("beat", |_| {
            ask(&self.web);
            self.afar.steers(&[]).1.trim() == settled
        })
    }

    fn quits(self) {
        assert!(self.console.quit().is_empty(), "nothing more");
        drop(self.dir);
    }
}

/// What is said once everybody gets `version`.
fn everybody(version: Edition) -> String {
    format!("ok: everybody gets version {version} of site")
}

#[test]
fn some_people_get_a_version_before_everybody_does() {
    let mut site = Site::new();
    // The next one reads all that this one writes.
    let before = unchanged(site.afar.dir.path());
    let (old, new) = (edition_of(&before), edition_of(WEB_GUEST));
    let first = site.deploys(&before);
    assert!(
        first.contains(&format!("run version {old} of site ")),
        "there is none before it: {first}"
    );
    let begun = site.deploys(WEB_GUEST);
    let tried = format!("nobody gets version {new} of site yet, everybody {old}: it is tried ");
    assert!(begun.contains(&tried), "{begun}");
    assert!(
        begun.contains("s, by shadow 5m, 5% 10m, 25% 10m, 50% 10m\npeople it would have failed "),
        "{begun}"
    );
    let shown = site.console.ask("apps", 1);
    assert!(shown.contains(&format!(" candidate {new}")), "{shown}");

    site.goes_on();
    let some = site.greeted(|count| (4..=20).contains(&count));
    for person in &some {
        assert!(is_greeted(&site.web, *person), "whoever got it keeps it");
    }
    for words in [["hold"].as_slice(), &[]] {
        let (is_held, held) = site.afar.steers(words);
        assert!(is_held && held.contains("\nheld, by "), "{held}");
    }
    let (is_over, stopped) = site.afar.steers(&["abort"]);
    assert!(is_over && stopped.trim() == everybody(old), "{stopped}");
    let (is_done, none) = site.afar.steers(&["abort"]);
    assert!(
        !is_done && none.contains("no version of site is on"),
        "{none}"
    );
    let _nobody = site.greeted(|count| count == 0);

    // By itself, as soon as its time is over and the shard has the step.
    let begins = format!("rollout default site begin {new} 50% 1s");
    let _again = ask_for(&mut site.console, &begins, 3, "ok: 50% of the people");
    let _all = site.greeted(|count| count == PEOPLE);
    let settled = site.console.ask("rollout default site", 1);
    assert_eq!(settled.trim(), everybody(new));
    let late = site.console.ask("rollout default site hold", 1);
    assert!(late.starts_with("error: no version of site is"), "{late}");
    let told = site.history(10);
    let changes: Vec<_> = told
        .iter()
        .filter_map(|line| line.split(' ').nth(1))
        .collect();
    assert_eq!(
        changes,
        [
            "100%", "50%", "stopped", "held", "50%", "25%", "5%", "shadow", "tried", "live"
        ],
        "{told:?}"
    );
    assert!(told[0].contains(" rollout "), "nobody did that: {told:?}");
    site.quits();
}

#[test]
fn pages_are_kept_for_whoever_gets_the_version_that_drew_them() {
    let mut site = Site::new();
    let _first = site.deploys(WEB_GUEST);
    let _all = site.greeted(|count| count == PEOPLE);
    let other = site.afar.dir.path().join("other");
    patched(b"the-file-of-one", b"the-file-of-two", &other);
    let _begun = site.deploys(other.to_str().unwrap());
    site.goes_on();
    for version in ["the-file-of-one", "the-file-of-two"] {
        let kept = site.console.rounds_until("keep", |_| {
            (0..PEOPLE).any(|person| {
                let page = visit(("default", &site.web), "page", person);
                page.ends_with(version) && page.contains("cache-status: oleaph; hit\r\n")
            })
        });
        assert!(kept, "{version}");
    }
    site.quits();
}

#[test]
fn a_version_that_fails_people_is_stopped_by_itself() {
    let mut site = Site::new();
    let _first = site.deploys(WEB_GUEST);
    let _all = site.greeted(|count| count == PEOPLE);
    // Two of its pages have one name, on which it gives up whatever it is
    // asked.
    let broken = site.afar.dir.path().join("broken");
    patched(b"/add", b"/big", &broken);
    let _begun = site.deploys(broken.to_str().unwrap());
    site.goes_on();
    let mut asked = 0..;
    let is_stopped = site.stops_by_itself(|web| {
        for person in asked.by_ref().take(PEOPLE) {
            let _answered = is_greeted(web, person);
        }
    });
    assert!(is_stopped);
    let _again = site.greeted(|count| count == PEOPLE);
    let told = site.history(7);
    assert!(
        told[0].contains(" stopped ") && told[0].contains(" rollout "),
        "{told:?}"
    );
    site.quits();
}

#[test]
fn a_version_that_fails_in_the_shadow_is_stopped_before_anybody_gets_it() {
    let mut site = Site::new();
    let _first = site.deploys(WEB_GUEST);
    let _all = site.greeted(|count| count == PEOPLE);
    let broken = site.afar.dir.path().join("broken");
    patched(b"/add", b"/big", &broken);
    let _begun = site.deploys(broken.to_str().unwrap());
    let mut asked = 0..;
    let is_stopped = site.stops_by_itself(|web| {
        // One request a second is tried at least.
        let person = asked.next().unwrap();
        assert!(is_greeted(web, person), "it fails nobody");
    });
    assert!(is_stopped);
    let errors = site.console.ask("errors default site", 5);
    assert!(errors.contains(" failed in the shadow "), "{errors}");
    let told = site.history(4);
    assert!(
        told[0].contains(" stopped ") && told[0].contains(" rollout 0/0+3"),
        "{told:?}"
    );
    assert!(told[1].contains(" shadow "), "{told:?}");
    site.quits();
}

/// How many of [`PEOPLE`] get [`WEB_GUEST`] of the site of `ledger` at `web`.
fn greeted_in_ledger(web: &str) -> usize {
    let greets = |one: &usize| is_greeted_in("ledger", web, *one);
    (0..PEOPLE).filter(greets).count()
}

/// Each shard's members ask the other's how far it is, and tell their own.
#[test]
fn a_version_goes_to_everybody_on_every_shard_of_a_bft_space() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut console, web, [registry, file]) = registered_committee((dir.path(), afar.path()));
    let ours = |words: &[&str]| on_ledger(("apps", afar.path(), &registry), words);
    let steers = |words: &[&str]| ours(&[&["rollout", "site"], words].concat());
    let before = unchanged(afar.path());
    let (old, new) = (edition_of(&before), edition_of(WEB_GUEST));
    assert!(ours(&["install", "site", &before]).0);
    for key in ["a", "m"] {
        let put = on_ledger(("client", afar.path(), &registry), &["put", key, "1"]);
        assert!(put.0, "{put:?}");
    }
    split_ledger(&mut console, dir.path(), (&file, "m"));
    assert_eq!(steers(&[]), (true, everybody(old)));
    let (is_over, none) = steers(&["next"]);
    assert!(
        !is_over && none.contains("no version of site is on"),
        "{none}"
    );

    assert!(ours(&["try", "site", WEB_GUEST]).0);
    let version = new.to_string();
    let begin = ["begin", &version, "shadow 1h, 50% 1h"];
    let (_, set_out) = steers(&begin);
    let tried = format!("ok: nobody gets version {new} of site yet, everybody {old}: ");
    assert!(set_out.starts_with(&tried), "{set_out}");
    let (_, half) = steers(&["next"]);
    let half_of_them = format!("ok: 50% of the people get version {new} of site, the others {old}");
    assert!(half.starts_with(&half_of_them), "{half}");
    let some = greeted_in_ledger(&web);
    assert!((4..=20).contains(&some), "{some}");
    let (_, held) = steers(&["hold"]);
    assert!(held.contains("\nheld, by "), "{held}");
    assert_eq!(steers(&["abort"]), (true, everybody(old)));
    assert_eq!(greeted_in_ledger(&web), 0);

    let (_, again) = steers(&["begin", &version, "50% 1s"]);
    assert!(again.starts_with(&half_of_them), "{again}");
    let is_through = console.rounds_until("send", |_| steers(&[]).1 == everybody(new));
    assert!(is_through, "{:?}", steers(&[]));
    // The node asks once a second how the version that runs meets the web.
    let is_greeting = console.rounds_until("send", |_| greeted_in_ledger(&web) == PEOPLE);
    assert!(is_greeting, "{} of them", greeted_in_ledger(&web));
    let (_, told) = ours(&["history", "site"]);
    let changes: Vec<_> = told
        .lines()
        .filter_map(|line| line.split(' ').nth(1))
        .collect();
    let since_tried = [
        "100%", "50%", "stopped", "held", "50%", "shadow", "tried", "live",
    ];
    assert_eq!(changes, since_tried, "{told}");
    assert!(told.contains(&format!(" 100% {new} committee onward\n")));
    assert!(console.quit().is_empty(), "nothing more");
}

#[test]
fn a_committee_stops_a_version_that_fails_people() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let folder = tempfile::tempdir().unwrap();
    let keys = (afar.path(), folder.path());
    let (mut console, web, charter) = committee_of_one(dir.path(), keys);
    drop(ask_for(&mut console, "put a plain", 1, "ok at"));
    console.after("record");
    let deploys = |app: &str| {
        let _script = built(folder.path(), app, "// a script");
        let from = folder.path().to_str().unwrap();
        let (there, line) = (afar.path().to_str().unwrap(), ["site", "--gradual"]);
        let joins = ["--from", from, "--dir", there, "--charter", &charter];
        let (done, said) = once(
            "deploy",
            &[&line, joins.as_slice(), &["--space", "ledger"]].concat(),
        );
        assert!(done, "{said}");
        said
    };
    let first = deploys(WEB_GUEST);
    let version = edition_of(WEB_GUEST);
    assert!(
        first.contains(&format!("run version {version} of ")),
        "{first}"
    );
    let broken = afar.path().join("broken");
    patched(b"/add", b"/big", &broken);
    let steers = |words: &[&str]| {
        let words = [&["rollout", "site"], words].concat();
        on_ledger(("apps", afar.path(), &charter), &words)
    };
    // In the shadow first, then while some people get it.
    for steps in [[].as_slice(), &["5%", "25%", "50%"]] {
        let begun = deploys(broken.to_str().unwrap());
        assert!(begun.contains(": it is tried in the shadow\n"), "{begun}");
        for share in steps {
            let (_, said) = steers(&["next"]);
            assert!(said.starts_with(&format!("ok: {share} of the ")), "{said}");
        }
        let mut asked = 0..;
        let is_stopped = console.rounds_until("beat", |_| {
            for person in asked
                .by_ref()
                .take(if steps.is_empty() { 1 } else { PEOPLE })
            {
                let is_served = is_greeted_in("ledger", &web, person);
                assert!(is_served || !steps.is_empty(), "it fails nobody yet");
            }
            steers(&[]) == (true, everybody(version))
        });
        assert!(is_stopped, "{:?}", steers(&[]));
        assert_eq!(greeted_in_ledger(&web), PEOPLE);
        let (_, told) = on_ledger(("apps", afar.path(), &charter), &["history", "site"]);
        let last = told.lines().next().unwrap();
        assert!(last.ends_with(" committee failing"), "{told}");
        assert!(last.contains("Z stopped "), "{told}");
    }
    let errors = console.ask("errors ledger site", 10);
    let of_it = format!("version {} failed ", edition_of(broken.to_str().unwrap()));
    let of_it: Vec<_> = errors
        .lines()
        .filter(|line| line.contains(&of_it))
        .collect();
    assert_eq!(of_it.len(), 2, "{errors}");
    let in_shadow = |line: &&str| line.contains(" failed in the shadow ");
    assert_eq!(of_it.into_iter().filter(in_shadow).count(), 1, "{errors}");
    assert!(console.quit().is_empty(), "nothing more");
}

//= docs/shared-shards.md#run-apps
//# its shard has it go on or back by itself, as in a shard of its own.
#[test]
fn a_version_goes_on_and_back_by_itself_in_a_space_that_shares_a_shard() {
    let [node, ann, folder] = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let web = free_door();
    let lines = ("steward OWN", "1000 1000");
    let more = ["--http", web.as_str()];
    let (mut console, charters, _args) = hosting(node.path(), &[], lines, &more);
    assert_eq!(console.ask("tenant 90 share 91", 1), "ok", "shared");
    assert!(lodge(ann.path(), &charters, &["open", "shop"]).0, "opened");
    let apps = |words: &[&str]| {
        let given = charters.iter().flat_map(|charter| ["--charter", charter]);
        let joins = ["--dir", ann.path().to_str().unwrap()];
        let args = joins.into_iter().chain(given).chain(["--space", "shop"]);
        let args = args.chain(words.iter().copied());
        once("apps", &args.collect::<Vec<_>>())
    };
    let done = |words: &[&str]| {
        let (is_done, said) = apps(words);
        assert!(is_done, "{said}");
    };
    let steers = |words: &[&str]| apps(&[&["rollout", "site"], words].concat());
    let before = unchanged(node.path());
    let (old, new) = (edition_of(&before), edition_of(WEB_GUEST));
    done(&["install", "site", &before]);
    done(&["try", "site", WEB_GUEST]);
    let version = new.to_string();
    let greeted = || {
        let greets = |one: &usize| is_greeted_in("shop", &web, *one);
        (0..PEOPLE).filter(greets).count()
    };
    let (_, half) = steers(&["begin", &version, "50% 1h"]);
    let half_of_them = format!("ok: 50% of the people get version {new} of site, the others {old}");
    assert!(half.starts_with(&half_of_them), "{half}");
    let some = greeted();
    assert!((4..=20).contains(&some), "{some}");
    assert_eq!(steers(&["abort"]), (true, everybody(old)));
    let (_, again) = steers(&["begin", &version, "50% 1s"]);
    assert!(again.starts_with(&half_of_them), "{again}");
    let is_through = console.rounds_until("beat", |_| steers(&[]).1 == everybody(new));
    assert!(is_through, "{:?}", steers(&[]));
    let is_greeting = console.rounds_until("beat", |_| greeted() == PEOPLE);
    assert!(is_greeting, "{} of them", greeted());

    let broken = folder.path().join("broken");
    patched(b"/add", b"/big", &broken);
    let broken = broken.to_str().unwrap();
    done(&["try", "site", broken]);
    let failing = edition_of(broken).to_string();
    done(&["rollout", "site", "begin", &failing, "50% 1h"]);
    let is_stopped = console.rounds_until("beat", |_| {
        let _some = greeted();
        steers(&[]).1 == everybody(new)
    });
    assert!(is_stopped, "{:?}", steers(&[]));
    assert_eq!(greeted(), PEOPLE);
    let errors = ask_for(&mut console, "errors shop site", 5, "s91 version ");
    let failed = format!("s91 version {failing} failed ");
    assert!(errors.contains(&failed), "{errors}");
    let (_, history) = apps(&["history", "site"]);
    let did: Vec<_> = history
        .lines()
        .filter_map(|line| line.split(' ').nth(1))
        .collect();
    let new_again = ["stopped", "50%", "tried", "100%", "50%"];
    let at_first = ["stopped", "50%", "tried", "live"];
    assert_eq!(did, [&new_again[..], &at_first].concat(), "{history}");
    assert!(console.quit().is_empty(), "nothing more");
}
