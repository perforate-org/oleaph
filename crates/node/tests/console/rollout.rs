//! A version of an app that some people get before everybody does.

use std::io::{Read as _, Write as _};

use super::apps::{GUEST, WEB_GUEST, controlled_from, edition_of};
use super::deploying::built;
use super::{ANSWER_TIMEOUT, Console, ask_for, key_of, once};

/// Those who use the app.
const PEOPLE: usize = 24;

/// Whether the person `named` gets [`WEB_GUEST`] of the site at `addr`, which
/// greets them, and not [`GUEST`], which knows no such page.
fn is_greeted(addr: &str, named: usize) -> bool {
    let mut stream = std::net::TcpStream::connect(addr).unwrap();
    stream.set_read_timeout(Some(ANSWER_TIMEOUT)).unwrap();
    write!(
        stream,
        "GET /default/site/ HTTP/1.1\r\nhost: oleaph\r\nconnection: close\r\n\
         cookie: oleaph-person=p{named}\r\n\r\n"
    )
    .unwrap();
    let mut response = String::new();
    let _read = stream.read_to_string(&mut response).unwrap();
    response.starts_with("HTTP/1.1 200 ") && response.ends_with("\r\n\r\nhello")
}

/// Waits, through rounds of the node's `keep`, until as many people as `right`
/// takes get the new version at `addr`: which.
fn greeted(console: &mut Console, addr: &str, right: impl Fn(usize) -> bool) -> Vec<usize> {
    let mut them = Vec::new();
    let came = console.rounds_until("keep", |_| {
        them = (0..PEOPLE).filter(|one| is_greeted(addr, *one)).collect();
        right(them.len())
    });
    assert!(came, "{them:?}");
    them
}

#[test]
fn some_people_get_a_version_before_everybody_does() {
    let (dir, afar) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut console, web, peer) = controlled_from(dir.path(), afar.path());
    let named = format!("controllers default {}", key_of(afar.path()));
    drop(ask_for(&mut console, &named, 1, "ok: "));
    let joins = ["--dir", afar.path().to_str().unwrap(), "--peer", &peer];
    let folder = tempfile::tempdir().unwrap();
    let from = ["site", "--gradual", "--from", folder.path().to_str().unwrap()];
    let deploys = |app: &str| {
        let _script = built(folder.path(), app, "// a script");
        let (done, said) = once("deploy", &[from.as_slice(), &joins].concat());
        assert!(done, "{said}");
        said
    };
    let (old, new) = (edition_of(GUEST), edition_of(WEB_GUEST));
    let first = deploys(GUEST);
    assert!(
        first.contains(&format!("run version {old} of site ")),
        "there is none before it: {first}"
    );
    let begun = deploys(WEB_GUEST);
    let few = format!("5% of the people get version {new} of site, the others {old}\n");
    assert!(begun.contains(&few), "{begun}");
    assert!(
        begun.trim_end().ends_with("by 5% 10m, 25% 10m, 50% 10m"),
        "{begun}"
    );
    let shown = console.ask("apps", 1);
    assert!(shown.contains(&format!(" candidate {new}")), "{shown}");

    for share in ["25%", "50%"] {
        let said = format!("ok: {share} of the people get version {new}");
        let _next = ask_for(&mut console, "rollout default site next", 2, &said);
    }
    let some = greeted(&mut console, &web, |count| (4..=20).contains(&count));
    for person in &some {
        assert!(is_greeted(&web, *person), "whoever got it keeps it");
    }
    let steers = |words: &[&str]| {
        let line = [["rollout", "site"].as_slice(), words, &joins].concat();
        once("apps", &line)
    };
    let (held, said) = steers(&["hold"]);
    assert!(held && said.contains("\nheld, by "), "{said}");
    let (_, said) = steers(&[]);
    assert!(said.contains("\nheld, by "), "{said}");
    let (stopped, said) = steers(&["abort"]);
    let everybody = |version| format!("ok: everybody gets version {version} of site");
    assert!(stopped && said.trim() == everybody(old), "{said}");
    let (done, said) = steers(&["abort"]);
    assert!(!done && said.contains("no version of site is on"), "{said}");
    let _nobody = greeted(&mut console, &web, |count| count == 0);

    let begins = format!("rollout default site begin {new} 50% 1h");
    let _again = ask_for(&mut console, &begins, 2, "ok: 50% of the people");
    let last = console.ask("rollout default site next", 1);
    assert_eq!(last.trim(), everybody(new));
    let _all = greeted(&mut console, &web, |count| count == PEOPLE);
    let lost = console.ask("rollout default site hold", 1);
    assert!(lost.starts_with("error: no version of site is"), "{lost}");
    let told = ask_for(&mut console, "history default site", 8, "20");
    let changes: Vec<_> = told
        .lines()
        .filter_map(|line| line.split(' ').nth(1))
        .collect();
    assert_eq!(
        changes,
        [
            "100%", "50%", "stopped", "50%", "25%", "5%", "tried", "live"
        ],
        "{told}"
    );
    assert!(console.quit().is_empty(), "nothing more");
}
