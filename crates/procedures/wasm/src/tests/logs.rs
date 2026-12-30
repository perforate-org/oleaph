//! What a call says to whoever looks after its app.

use std::sync::{Arc, Weak};

use oleaph_storage::{
    AppName, Call, Command, Deadline, Fuel, Install, KvState, Level, LogEntry, Noted, Scribe,
    SpaceId, Version,
};

use super::{GUEST, apply, call, called, failed, interpreting};

/// Has the calls of this process leave what there is to be logged, and
/// keeps none of it.
#[derive(Debug)]
struct Forgetful;

impl Scribe for Forgetful {
    fn log(&self, _space: SpaceId, _app: &AppName, _entry: LogEntry) {}
}

#[test]
fn what_an_app_says_through_the_crate_log_is_logged_at_its_level() {
    interpreting();
    let scribe: Arc<dyn Scribe> = Arc::new(Forgetful);
    let weak: Weak<dyn Scribe> = Arc::downgrade(&scribe);
    oleaph_storage::log_with(weak).unwrap();
    let shop: AppName = "shop".parse().unwrap();
    let mut state = KvState::default();
    let install = Install::App {
        app: shop.clone(),
        body: GUEST.to_vec(),
    };
    let _installed = state
        .apply(Version::new(1), Command::Install(install))
        .unwrap_or_else(|never| match never {});
    let who = vec![b"ann \"b\"".to_vec()];
    let say = Call::app(shop, b"say".to_vec(), Vec::new(), who);
    let mut told = Vec::new();
    let _said = state.apply_noting(
        Version::new(2),
        Deadline::from_millis(1_000),
        Command::Call(say),
        |noted| {
            if let Noted::Logged(_, entry) = noted {
                let lines = entry.lines().iter();
                told.extend(lines.map(|line| (line.level(), line.text().to_owned())));
            }
        },
    );
    let said = [
        (Level::Debug, "a detail"),
        (Level::Debug, "of two lines"),
        (Level::Info, "it happened"),
        (
            Level::Warn,
            r#"{"message":"sold out","user":"ann \"b\"","left":0}"#,
        ),
        (Level::Error, "it failed"),
    ];
    assert_eq!(told, said.map(|(level, text)| (level, text.to_owned())));
}

//= docs/apps.md#read-its-logs
//# Saying something costs a call a unit of fuel for each byte.
#[test]
fn what_a_call_says_costs_it_fuel_for_each_byte() {
    let mut state = KvState::default();
    let _fed = state
        .apply(
            Version::new(1),
            Command::Install(Install::Fuel(Fuel::new(10_000_000))),
        )
        .unwrap_or_else(|never| match never {});
    assert_eq!(
        apply(&mut state, 2, call("shout", &[], &["15"])),
        called(1, b"")
    );
    assert_eq!(
        apply(&mut state, 3, call("shout", &[], &["25"])),
        failed(1, b"ERR the procedure ran out of fuel")
    );
}
