use std::sync::Arc;

use oleaph_shard::{Applied, ShardState};
use oleaph_storage::{
    AppName, Body, Call, Calling, Command, Deadline, Install, Interpret, Interpreted, Language,
    Library, Message, Outcall, Outcome, Recipient, Request, WriteBatch,
};

use super::next;
use crate::fixture::{Tick, caller, tick, vouchers};
use crate::replica::ledger::{Ledger, Settled};
use crate::replica::terms::{Setting, Terms};
use crate::view::Time;

/// Asks for something, or notes what came of it: the procedure `later`
/// sets a timer for the moment its argument says, `tell` sends a message
/// to the procedure `hear` of the app its argument names, `fetch` a
/// request to the web, and each has `note` take the answer, which writes
/// its last argument. `hear` burns its first argument and replies `heard`.
struct Asker;

impl Interpret for Asker {
    fn interpret(
        &self,
        _body: Body<'_>,
        call: &Call,
        session: &mut Calling<'_, '_>,
    ) -> Interpreted {
        let arg = call.args().first().cloned().unwrap_or_default();
        let text = String::from_utf8(arg).unwrap_or_default();
        let to = match call.procedure_name() {
            Some(b"later") => Recipient::Later(Deadline::new(text.parse().unwrap_or(0))),
            Some(b"tell") => {
                let (app, burns) = text.split_once(' ').unwrap_or((&text, "0"));
                let args = vec![burns.as_bytes().to_vec()];
                Recipient::App(Message::new(
                    app.parse().unwrap(),
                    b"hear",
                    Vec::new(),
                    args,
                ))
            }
            Some(b"fetch") => {
                let method = oleaph_storage::Method::Get;
                Recipient::Web(Request::new(method, "https://example.com/", 100))
            }
            Some(b"hear") => {
                session.burn(text.parse().unwrap_or(0));
                return Interpreted::Replied(b"heard".to_vec());
            }
            _ => {
                let said = call.args().join(&b' ');
                let count = session.value(b"app/shop/count").ok().flatten();
                let notes = count.map_or(1, |count| count.len().saturating_add(1));
                let batch = WriteBatch::new()
                    .put(b"app/shop/said".to_vec(), said)
                    .put(b"app/shop/count".to_vec(), vec![b'.'; notes]);
                session.write(batch);
                return Interpreted::Replied(Vec::new());
            }
        };
        session.call_out(Outcall::to(to, b"note").with_context(b"ctx".to_vec()));
        Interpreted::Replied(Vec::new())
    }

    fn register(&self, _code: &[u8]) -> Result<Library, String> {
        Err("no libraries".to_owned())
    }
}

fn shop() -> AppName {
    "shop".parse().unwrap()
}

fn installed() -> Ledger {
    let _given = oleaph_storage::interpret_with(Language::Wasm, Arc::new(Asker));
    let me = oleaph_crypto::Principal::of(&caller().verifying_key());
    let terms = Terms::first().with(Setting::Control(me));
    let mut ledger = Ledger::new(ShardState::default()).on(terms);
    let install = Install::App {
        app: shop(),
        body: b"asks".to_vec(),
    };
    let _installed = ledger.apply(&tick(0, vec![Command::Install(install)]), &vouchers());
    ledger
}

/// Has the app's procedure `name` run with `arg`.
fn asked(ledger: &mut Ledger, nonce: u8, name: &str, arg: &str) {
    let args = vec![arg.as_bytes().to_vec()];
    let call = Call::app(shop(), name.as_bytes().to_vec(), Vec::new(), args);
    let settled = ledger.apply(&tick(nonce, vec![Command::Call(call)]), &vouchers());
    assert!(
        matches!(
            settled.as_slice(),
            [Settled::Applied(Applied::Data(Outcome::Called { .. }))]
        ),
        "{settled:?}"
    );
}

/// A height at `millis` that holds no command.
fn empty(ledger: &mut Ledger, millis: u64) {
    let time = Time::new(millis.saturating_mul(1_000_000));
    let _none = ledger.apply(&Tick::at(time, Vec::new()), &vouchers());
}

/// What the app's handler noted: how often, and the last.
fn noted(ledger: &Ledger) -> (usize, Vec<u8>) {
    let held = |key: &[u8]| {
        ledger
            .kv()
            .get(key)
            .unwrap()
            .map(std::borrow::Cow::into_owned)
    };
    (
        held(b"app/shop/count").map_or(0, |count| count.len()),
        held(b"app/shop/said").unwrap_or_default(),
    )
}

#[test]
fn a_timer_fires_once_at_the_first_height_after_its_moment() {
    let mut ledger = installed();
    assert_eq!(next(ledger.kv()), None);
    asked(&mut ledger, 1, "later", "50");
    assert_eq!(next(ledger.kv()), Some(Deadline::new(50)));
    empty(&mut ledger, 49);
    assert_eq!(noted(&ledger).0, 0, "early");
    empty(&mut ledger, 50);
    assert_eq!(noted(&ledger).0, 1);
    empty(&mut ledger, 60);
    assert_eq!(noted(&ledger).0, 1, "once");
    assert_eq!(next(ledger.kv()), None);
}

#[test]
fn a_message_is_delivered_at_the_next_height_and_its_reply_handed_on() {
    let mut ledger = installed();
    asked(&mut ledger, 1, "tell", "shop");
    assert_eq!(noted(&ledger).0, 0, "not in the height that sent it");
    assert_eq!(next(ledger.kv()), Some(Deadline::new(0)), "at once");
    let mut another = ledger.clone();
    empty(&mut ledger, 1);
    let (count, said) = noted(&ledger);
    assert_eq!(count, 1);
    assert!(said.ends_with(b"heard"), "{said:?}");
    assert_eq!(next(ledger.kv()), None);
    empty(&mut another, 1);
    assert_eq!(another, ledger, "every member's");
}

#[test]
fn a_handler_is_told_what_is_refused() {
    for (name, arg) in [("tell", "nobody"), ("fetch", "")] {
        let mut ledger = installed();
        asked(&mut ledger, 1, name, arg);
        empty(&mut ledger, 1);
        let (count, said) = noted(&ledger);
        assert_eq!(count, 1, "{name}");
        assert!(!said.ends_with(b"heard"), "{name}: {said:?}");
        assert_eq!(next(ledger.kv()), None, "{name}");
    }
}

#[test]
fn what_apps_ask_for_takes_half_a_height_s_fuel_at_most() {
    let mut ledger = installed();
    let args = vec![b"shop 300000000".to_vec()];
    let ask = Command::Call(Call::app(shop(), b"tell".to_vec(), Vec::new(), args));
    let _asked = ledger.apply(&tick(1, vec![ask; 3]), &vouchers());
    empty(&mut ledger, 1);
    assert_eq!(noted(&ledger).0, 1, "the second runs, and no more");
    empty(&mut ledger, 2);
    empty(&mut ledger, 3);
    assert_eq!(noted(&ledger).0, 3, "the rest later, each once");
}
