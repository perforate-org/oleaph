//! What an app does once, as it is installed.

use std::ops::Bound;

use oleaph_storage::{
    Abort, AppName, Call, Command, Config, Install, KvState, Outcome, Sure as _, Version,
};

use super::{GUEST, interpreting};

fn shop() -> AppName {
    "shop".parse().unwrap()
}

fn apply(state: &mut KvState, version: u64, command: Command) -> Outcome {
    interpreting();
    state.apply(Version::new(version), command).sure()
}

/// What installing the guest, told `config`, came to.
fn installed(state: &mut KvState, config: &[u8]) -> Outcome {
    let config = Install::Config {
        app: shop(),
        config: Config::new(config).unwrap(),
    };
    let _told = apply(state, 1, Command::Install(config));
    let install = Install::App {
        app: shop(),
        body: GUEST.to_vec(),
    };
    apply(state, 2, Command::Install(install))
}

#[test]
fn an_app_starts_with_what_its_setup_writes() {
    let mut state = KvState::default();
    let ended = installed(&mut state, b"JPY");
    assert_eq!(ended, Outcome::Committed(Version::new(2)));
    let kept = state.get(b"app/shop/config").unwrap();
    assert_eq!(kept.as_deref(), Some(&b"JPY"[..]));
}

//= docs/apps.md#set-an-app-up-once
//# When it fails, the app is not installed, and nothing that it wrote is kept.
#[test]
fn an_app_whose_setup_fails_is_not_installed() {
    let mut state = KvState::default();
    let ended = installed(&mut state, b"none");
    let why = b"no such config".to_vec();
    assert_eq!(ended, Outcome::Aborted(Abort::Unstarted(why)));
    assert_eq!(state.apps().count(), 0);
    assert_eq!(
        state
            .latest()
            .range(Bound::Unbounded, Bound::Unbounded)
            .count(),
        0,
        "not a key"
    );
}

#[test]
fn no_one_else_sets_an_app_up() {
    let mut state = KvState::default();
    let _installed = installed(&mut state, b"");
    let call = Call::app(
        shop(),
        b"oleaph:setup".to_vec(),
        Vec::new(),
        vec![b"USD".to_vec()],
    );
    let ended = apply(&mut state, 3, Command::Call(call));
    let Outcome::Called { reply, .. } = &ended else {
        panic!("{ended:?}");
    };
    let why = b"ERR only the database calls the procedures of oleaph:";
    assert_eq!(*reply, oleaph_storage::Interpreted::Failed(why.to_vec()));
}
