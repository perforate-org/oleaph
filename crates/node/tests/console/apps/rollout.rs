//! A version of an app that some people get before everybody does.

use std::io::{Read as _, Write as _};

use oleaph_storage::Edition;

use super::deploying::patched;
use super::{WEB_GUEST, built, controlled_from, edition_of, unchanged};
use crate::{ANSWER_TIMEOUT, Console, ask_for, key_of, once};

/// Those who use the app.
const PEOPLE: usize = 24;

/// What the site at `addr` answers the person `named` who visits `page`.
fn visit(addr: &str, page: &str, named: usize) -> String {
    let mut stream = std::net::TcpStream::connect(addr).unwrap();
    stream.set_read_timeout(Some(ANSWER_TIMEOUT)).unwrap();
    write!(
        stream,
        "GET /default/site/{page} HTTP/1.1\r\nhost: oleaph\r\nconnection: close\r\n\
         cookie: oleaph-person=p{named}\r\n\r\n"
    )
    .unwrap();
    let mut response = String::new();
    let _read = stream.read_to_string(&mut response).unwrap();
    response
}

/// Whether the person `named` gets [`WEB_GUEST`] of the site at `addr`, which
/// greets them, and not [`GUEST`], which knows no such page.
fn is_greeted(addr: &str, named: usize) -> bool {
    let response = visit(addr, "", named);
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
                let page = visit(&site.web, "page", person);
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
