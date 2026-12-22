//! An app the tests of the rules install, and a ledger that has it. One
//! interpreter serves every test of the process.

use std::sync::Arc;

use oleaph_shard::ShardState;
use oleaph_storage::{
    AppName, Body, Call, Calling, Command, Deadline, Install, Interpret, Interpreted, Language,
    Library, Message, Outcall, Published, Recipient, Request, Said, WriteBatch,
};

use crate::fixture::{caller, tick, vouchers};
use crate::replica::ledger::Ledger;
use crate::replica::terms::{Setting, Terms};

/// The app's procedure `tells` writes `n`, replies who called, and burns
/// what its first argument says.
///
/// The others ask for something, or note what came of it: `later`
/// sets a timer for the moment its argument says, `tell` sends a message
/// to the procedure `hear` of the app its argument names, `fetch` a
/// request to the web, and each has `note` take the answer, which writes
/// its last argument. `hear` burns its first argument and replies `heard`,
/// and `post` publishes as many messages as its argument says, each its
/// number, on the channel `room`.
struct Shop;

impl Interpret for Shop {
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
            Some(b"tells") => {
                session.burn(text.parse().unwrap_or(0));
                session.write(WriteBatch::new().put(b"app/shop/n".to_vec(), b"1".to_vec()));
                return Interpreted::Replied(format!("{:?}", call.caller()).into_bytes());
            }
            Some(b"post") => {
                for number in 0..text.parse().unwrap_or(0_u32) {
                    let said = Said::Text(number.to_string().into());
                    session.publish(Published::new("room", said));
                }
                return Interpreted::Replied(Vec::new());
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

pub(crate) fn shop() -> AppName {
    "shop".parse().unwrap()
}

/// Calls `procedure` of the app with `arg`.
pub(crate) fn called(procedure: &str, arg: &str) -> Command {
    let args = vec![arg.as_bytes().to_vec()];
    let procedure = procedure.as_bytes().to_vec();
    Command::Call(Call::app(shop(), procedure, Vec::new(), args))
}

/// Installs the app.
pub(crate) fn install() -> Command {
    Command::Install(Install::App {
        app: shop(),
        body: b"asks".to_vec(),
    })
}

/// `ledger`, whose controller is the tests' client.
pub(crate) fn controlled(ledger: Ledger) -> Ledger {
    ledger.on(controlling(Terms::first()))
}

/// `terms`, with the tests' client as a controller, whose app this process
/// then runs.
pub(crate) fn controlling(terms: Terms) -> Terms {
    let _given = oleaph_storage::interpret_with(Language::Wasm, Arc::new(Shop));
    let me = oleaph_crypto::Principal::of(&caller().verifying_key());
    terms.with(Setting::Control(me))
}

/// A ledger with the app installed, by its controller.
pub(crate) fn installed() -> Ledger {
    let mut ledger = controlled(Ledger::new(ShardState::default()));
    let _installed = ledger.apply(&tick(0, vec![install()]), &vouchers());
    ledger
}
