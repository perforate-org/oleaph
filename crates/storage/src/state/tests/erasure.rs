//! Removing an app with all that it kept.

use super::super::MOST_ERASED;
use super::{KvState, Sure as _};
use crate::command::Command;
use crate::command::app::AppName;
use crate::command::install::Install;
use crate::command::txn::WriteBatch;
use crate::outcome::Outcome;
use crate::version::Version;

/// Applies `command` at the next version.
fn apply(state: &mut KvState, command: Command) -> Outcome {
    let version = Version::new(state.version().get().strict_add(1));
    state.apply(version, command).sure()
}

/// Whether `state` has `app` installed.
fn runs(state: &KvState, app: &AppName) -> bool {
    state.apps().any(|(name, _)| name == app)
}

#[test]
fn an_app_goes_with_the_last_of_its_keys_and_its_neighbours_stay() {
    let app: AppName = "shop-pr-1".parse().unwrap();
    let mut state = KvState::default();
    let body = Vec::new();
    let installs = ["shop-pr-1", "shop-pr-12"].map(|name| Install::App {
        app: name.parse().unwrap(),
        body: body.clone(),
    });
    let others = ["app/shop-pr-0/z", "app/shop-pr-12/a", "app/shop-pr-10", "b"];
    let own = (0..=MOST_ERASED).map(|n| format!("app/shop-pr-1/{n}"));
    let batch = own
        .chain(others.map(str::to_owned))
        .fold(WriteBatch::new(), |batch, key| batch.put(key, "v"));
    // While no app has them, any client may write them.
    let _put = apply(&mut state, Command::Kv(batch));
    for install in installs {
        let _installed = apply(&mut state, Command::Install(install));
    }
    let erase = || Command::Install(Install::Erasure(app.clone()));
    // The mark of the other app that was set up.
    let kept = others.len().strict_add(1);

    let _some = apply(&mut state, erase());
    assert_eq!(state.len().sure(), kept.strict_add(1), "one is left");
    assert!(runs(&state, &app), "so the app is too");
    let _rest = apply(&mut state, erase());
    assert_eq!(state.len().sure(), kept, "none of its own is left");
    assert!(!runs(&state, &app), "nor is it");
    assert!(runs(&state, &"shop-pr-12".parse().unwrap()), "another");
    let _none = apply(&mut state, erase());
    assert_eq!(state.len().sure(), kept, "it can be said again");
}

#[test]
fn an_app_with_as_many_keys_as_a_batch_goes_with_the_next() {
    let app: AppName = "shop-pr-1".parse().unwrap();
    let mut state = KvState::default();
    let install = Install::App {
        app: app.clone(),
        body: Vec::new(),
    };
    let own = (0..MOST_ERASED).map(|n| format!("app/shop-pr-1/{n}"));
    let batch = own.fold(WriteBatch::new(), |batch, key| batch.put(key, "v"));
    let _put = apply(&mut state, Command::Kv(batch));
    let _installed = apply(&mut state, Command::Install(install));
    let _all = apply(&mut state, Command::Install(Install::Erasure(app.clone())));
    assert_eq!(state.len().sure(), 0, "all of its keys went");
    assert!(runs(&state, &app), "whether more follow is not known");
    let _last = apply(&mut state, Command::Install(Install::Erasure(app.clone())));
    assert!(!runs(&state, &app), "none did");
}
