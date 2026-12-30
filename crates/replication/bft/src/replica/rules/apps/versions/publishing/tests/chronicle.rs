//! What a shard tells of the versions of its apps.

use super::*;

/// What `desk` tells of the app, without the times.
fn told(desk: &Desk) -> Vec<String> {
    let history = desk.ledger.apps().publishing().history(&shop());
    let lines: Vec<String> = history.iter().map(ToString::to_string).collect();
    let changes = lines.iter().filter_map(|line| line.split_once(' '));
    changes.map(|(_, change)| change.to_owned()).collect()
}

/// A line that says that a controller did `change` with the version `body`.
fn by_controller(change: &str, body: &[u8]) -> String {
    let version = Edition::of(Digest::component(body));
    let principal = Principal::of(&caller().verifying_key());
    format!("{change} {version} controller {principal}")
}

#[test]
fn each_change_is_told_with_who_made_it() {
    let mut desk = Desk::new();
    let first = by_controller("live", b"one");
    assert_eq!(told(&desk), [first.as_str()], "publishers change nothing");
    let trial = |body: &[u8]| Install::Trial {
        app: shop(),
        body: body.to_vec(),
    };
    desk.now = desk.now.after(Duration::from_secs(5));
    for _twice in 0..2 {
        let _tried = desk.asks(trial(b"three"));
    }
    let tried = by_controller("tried", b"three");
    assert_eq!(told(&desk), [&tried, &first].map(String::as_str));

    let pass = desk.sends("a", (Right::Candidate, 1), b"two");
    assert_eq!(told(&desk).len(), 2, "nothing is put yet");
    let _placed = desk.brings(&Delivery::Version(pass));
    let two = Edition::of(Digest::component(b"two"));
    let candidate = format!(
        "tried {two} publisher {CI} github \
         https://token.actions.githubusercontent.com 74 octo/shop branch:main a 9 1"
    );
    assert_eq!(
        told(&desk),
        [&candidate, &tried, &first].map(String::as_str)
    );

    for _twice in 0..2 {
        let turn = desk.turn();
        let _live = desk.asks(Desk::approval(b"two", turn));
    }
    let _none = desk.asks(Desk::approval(b"nine", desk.turn()));
    let switched = by_controller("switched", b"two");
    let all = [&switched, &candidate, &tried, &first].map(String::as_str);
    assert_eq!(told(&desk), all, "each once, and none that failed");

    let history = desk.ledger.apps().publishing().history(&shop());
    let times: Vec<u64> = history.iter().map(Entry::at).collect();
    assert_eq!(times, [START + 5, START + 5, START + 5, START]);
}

//= docs/apps.md#pause-an-app
//# The [history](#see-who-published-what) of an app tells who paused it, and when.
#[test]
fn a_pause_is_told_with_who_asked_for_it() {
    let mut desk = Desk::new();
    let first = by_controller("live", b"one");
    let pausing = |text: &str| Install::Pause {
        app: shop(),
        pausing: text.parse().unwrap(),
    };
    for text in [
        "paused:POST+/login@9000000000000",
        "unpaused:POST+/login",
        "pauses:none",
    ] {
        for _twice in 0..2 {
            let _done = desk.asks(pausing(text));
        }
    }
    let paused = by_controller("paused:POST+/login@9000000000000", b"one");
    let lifted = by_controller("unpaused:POST+/login", b"one");
    let all = [&lifted, &paused, &first].map(String::as_str);
    assert_eq!(told(&desk), all, "each once, and none that changed nothing");

    let many = desk.asks(pausing("pauses:/a@9000000000000"));
    refused(&many, "one thing at a time");
    let _none = desk.asks(Install::Pause {
        app: "none".parse().unwrap(),
        pausing: "paused:/*@9000000000000".parse().unwrap(),
    });
    assert_eq!(told(&desk), all, "nor what it takes none of");
}

//= docs/apps.md#see-who-published-what
//# The shards of a `bft` space keep the last 32 themselves.
#[test]
fn the_newest_changes_are_told_until_the_app_goes() {
    let mut desk = Desk::new();
    let bodies = [b"two".as_slice(), b"one"];
    for body in bodies.iter().cycle().take(40) {
        let _live = desk.asks(Install::App {
            app: shop(),
            body: body.to_vec(),
        });
    }
    let newest = told(&desk);
    assert_eq!(newest.len(), 32);
    assert_eq!(newest[0], by_controller("live", b"one"));

    let mut empty = Publishing::new();
    let whole = desk.ledger.apps().publishing().clone();
    empty.join(&whole);
    assert_eq!(empty.history(&shop()), whole.history(&shop()));
    let mut own = Desk::new().ledger.apps().publishing().clone();
    own.join(&whole);
    assert_eq!(own.history(&shop()).iter().len(), 1, "it tells its own");

    let _gone = desk.asks(Install::Removal(shop()));
    assert!(told(&desk).is_empty());
}
