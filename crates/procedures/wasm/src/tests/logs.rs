//! What a call says to whoever looks after its app.

use std::sync::{Arc, LazyLock};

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

/// What a call of `procedure` with the argument `ann "b"` says, line by line.
fn said(procedure: &str) -> Vec<(Level, String)> {
    // Kept by the process: it only has to be there.
    static SCRIBE: LazyLock<Arc<dyn Scribe>> = LazyLock::new(|| {
        let scribe: Arc<dyn Scribe> = Arc::new(Forgetful);
        oleaph_storage::log_with(Arc::downgrade(&scribe)).unwrap();
        scribe
    });
    interpreting();
    let _scribe = &*SCRIBE;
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
    let say = Call::app(shop, procedure.into(), Vec::new(), who);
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
    told
}

#[test]
fn what_an_app_says_through_the_crate_log_is_logged_at_its_level() {
    let told = [
        (Level::Debug, "a detail"),
        (Level::Debug, "of two lines"),
        (Level::Info, "it happened"),
        (
            Level::Warn,
            r#"{"message":"sold out","user":"ann \"b\"","left":0}"#,
        ),
        (Level::Error, "it failed"),
    ];
    assert_eq!(
        said("say"),
        told.map(|(level, text)| (level, text.to_owned()))
    );
}

//= docs/apps.md#read-its-logs
//# with the values of the spans that it is in
#[test]
fn what_an_app_says_through_the_crate_tracing_is_logged_with_its_spans() {
    let told = [
        (
            Level::Debug,
            r#"{"message":"asked","user":"ann \"b\"","span":"buy"}"#,
        ),
        (
            Level::Warn,
            r#"{"message":"sold out","left":0,"order":71,"user":"ann \"b\"","span":"buy:pay"}"#,
        ),
    ];
    assert_eq!(
        said("trace"),
        told.map(|(level, text)| (level, text.to_owned()))
    );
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
