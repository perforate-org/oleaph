//! An app in Go on a Byzantine fault tolerant space.

use std::time::{Duration, Instant};

use super::super::archive::{past, rewound};
use super::{Four, http, key_of, on_ledger, principal_of};

/// The app of `crates/procedures/wasm/tests/go-guest/app`, which its `build.sh` builds.
const APP: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../procedures/wasm/tests/go-app.wasm"
);

/// Each member runs each call itself. Every one of them comes to the same state,
/// what the app burned included, and not only as many as decide.
#[test]
#[ignore = "needs an app that tests/go-guest/build.sh of oleaph-wasm builds with Go"]
fn an_app_in_go_comes_to_the_same_on_every_member_of_a_committee() {
    let (four, keys) = (Four::new(), tempfile::tempdir().unwrap());
    let archives = four.each("archive");
    let more = archives
        .each_ref()
        .map(|archive| vec!["--archive", archive.as_str(), "--http", "127.0.0.1:0"]);
    let controller = principal_of(keys.path());
    let lines = format!("shard 40\nspace 7 ledger\ncontroller {controller}\n");
    let mut consoles = four.start(&lines, &key_of(keys.path()), more);
    let addrs: Vec<String> = consoles
        .iter()
        .map(|console| {
            let calling = console.read(1);
            let addr = calling.strip_prefix("calling apps over HTTP at http://");
            addr.unwrap_or_else(|| panic!("calling: {calling:?}"))
                .to_owned()
        })
        .collect();
    let charters = four.each("charter");
    let ours = ("apps", keys.path(), charters[0].as_str());
    let (done, said) = on_ledger(ours, &["install", "go", APP]);
    assert!(done, "{said}");

    let calls = [
        ("/rooms/a", r#"{"by":"ann","text":"hi"}"#, "1"),
        ("/rooms/a", r#"{"by":"bob","text":"ho"}"#, "2"),
        ("/kept/k?word=b", "", "2 true 1 0 b"),
        ("/kept/k?word=a", "", "1 true 2 2 b!"),
    ];
    for ((target, body, reply), addr) in calls.iter().zip(&addrs) {
        let written = http(addr, "POST", &format!("/ledger/go{target}"), body);
        assert!(written.ends_with(&format!("\r\n\r\n{reply}")), "{written}");
    }
    let set = http(&addrs[0], "POST", "/ledger/go/later?in=1s&words=milk", "");
    assert!(set.starts_with("HTTP/1.1 200 "), "{set}");
    let begun = Instant::now();
    while !http(&addrs[1], "GET", "/ledger/go/log", "").ends_with("[milk]\n") {
        assert!(begun.elapsed() < Duration::from_secs(60), "no task ran");
        std::thread::sleep(Duration::from_millis(100));
    }
    let failed = http(&addrs[0], "POST", "/ledger/go/panic", "");
    assert!(failed.starts_with("HTTP/1.1 500 "), "{failed}");
    for target in ["/work", "/chance", "/kept/k"] {
        for addr in &addrs {
            let read = http(addr, "GET", &format!("/ledger/go{target}"), "");
            assert!(read.starts_with("HTTP/1.1 200 "), "{target}: {read}");
        }
    }

    let then = past(&mut consoles[0], &[&archives[0]], "");
    // At once: a round comes as often as it does, whoever waits for it.
    std::thread::scope(|all| {
        for (console, archive) in consoles.iter_mut().zip(&archives) {
            let _told = all.spawn(|| past(console, &[archive], &then));
        }
    });
    for console in consoles {
        assert!(console.quit().is_empty(), "nothing more");
    }
    let restored: Vec<String> = archives
        .iter()
        .zip(&charters)
        .map(|(archive, charter)| {
            let home = tempfile::tempdir().unwrap();
            rewound(&[archive], charter, &then, home.path())
        })
        .collect();
    // Each names the folder of its own operator before the state's hash.
    let is_same = |one: &String| one.lines().last() == restored[0].lines().last();
    assert!(restored.iter().all(is_same), "{restored:?}");
}
