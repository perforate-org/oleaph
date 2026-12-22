//! What calls a shard takes, and how a ledger runs them, with an
//! interpreter that tells who called.

use std::sync::Arc;

use oleaph_crypto::Principal;
use oleaph_shard::{Applied, ShardState};
use oleaph_storage::{
    Abort, AppName, Body, Call, Caller, Calling, Command, Deadline, Delivery, Fuel, Install,
    Interpret, Interpreted, Language, Library, MessageId, Outcome, Version, WriteBatch,
};

use super::HEIGHT_FUEL;
use crate::fixture::{caller, tick, vouchers};
use crate::replica::ledger::{Ledger, Settled};
use crate::replica::terms::{Setting, Terms};

/// Writes `n`, replies who called, and burns what its first argument says.
struct Teller;

impl Interpret for Teller {
    fn interpret(
        &self,
        _body: Body<'_>,
        call: &Call,
        session: &mut Calling<'_, '_>,
    ) -> Interpreted {
        let fuel = call.args().first().and_then(|arg| {
            let text = std::str::from_utf8(arg).ok()?;
            text.parse().ok()
        });
        session.burn(fuel.unwrap_or(0));
        session.write(WriteBatch::new().put(b"app/shop/n".to_vec(), b"1".to_vec()));
        Interpreted::Replied(format!("{:?}", call.caller()).into_bytes())
    }

    fn register(&self, _code: &[u8]) -> Result<Library, String> {
        Err("no libraries".to_owned())
    }
}

fn shop() -> AppName {
    "shop".parse().unwrap()
}

/// A call of the app that burns `fuel`.
fn burning(fuel: u64) -> Call {
    Call::app(
        shop(),
        b"p".to_vec(),
        Vec::new(),
        vec![fuel.to_string().into_bytes()],
    )
}

fn me() -> Principal {
    Principal::of(&caller().verifying_key())
}

/// A ledger with the app installed, by one of its controllers.
fn installed() -> Ledger {
    let _given = oleaph_storage::interpret_with(Language::Wasm, Arc::new(Teller));
    let terms = Terms::first().with(Setting::Control(me()));
    let mut ledger = Ledger::new(ShardState::default()).on(terms);
    let install = Install::App {
        app: shop(),
        body: b"tells who called".to_vec(),
    };
    let _installed = ledger.apply(&tick(0, vec![Command::Install(install)]), &vouchers());
    ledger
}

/// What each of `commands`, of one height, came to on `ledger`.
fn settled(ledger: &mut Ledger, nonce: u8, commands: Vec<Command>) -> Vec<Settled> {
    ledger.apply(&tick(nonce, commands), &vouchers())
}

/// What a call that `who` made, applied at `at`, came to.
fn told(who: Caller, at: u64) -> Settled {
    Settled::Applied(Applied::Data(Outcome::Called {
        at: Version::new(at),
        reply: Interpreted::Replied(format!("{who:?}").into_bytes()),
    }))
}

#[test]
fn a_call_is_its_sender_s_or_no_one_s_and_writes_as_the_app() {
    let mut ledger = installed();
    let own = Caller::Principal(me());
    let calls = vec![Command::Call(burning(1).by(own)), Command::Call(burning(1))];
    let mut another = ledger.clone();
    let ended = settled(&mut ledger, 1, calls.clone());
    assert_eq!(ended, [told(own, 2), told(Caller::Anonymous, 3)]);
    let _ended = settled(&mut another, 1, calls);
    assert_eq!(another, ledger, "every member's");
    let written = ledger.kv().get(b"app/shop/n").unwrap();
    assert_eq!(written.as_deref(), Some(&b"1"[..]), "the app's own key");
}

#[test]
fn a_call_that_claims_what_its_sender_cannot_show_is_refused() {
    let mut ledger = installed();
    let other = Principal::from_bytes(b"other").unwrap();
    let delivery = Delivery::new(MessageId::new([1; 20]), Deadline::new(u64::MAX));
    let body = b"tells who called".to_vec();
    let by_digest = Call::procedure(
        oleaph_storage::Digest::component(&body),
        b"p".to_vec(),
        Vec::new(),
        Vec::new(),
    );
    let calls = [
        burning(1).by(Caller::Principal(other)),
        burning(1).by(Caller::Shard),
        burning(1).delivering(delivery),
        burning(1).with_body(body.clone()),
        by_digest.clone(),
        by_digest.with_body(body),
    ];
    let version = ledger.kv().version();
    let calls = calls.map(Command::Call).to_vec();
    for (at, ended) in settled(&mut ledger, 1, calls).iter().enumerate() {
        assert!(matches!(ended, Settled::Disallowed(_)), "{at}: {ended:?}");
    }
    assert_eq!(ledger.kv().version(), version, "nothing ran");
}

#[test]
fn a_height_runs_calls_until_they_burned_its_fuel() {
    let mut ledger = installed();
    let calls = vec![
        Command::Call(burning(HEIGHT_FUEL - 1)),
        Command::Call(burning(1)),
        Command::Call(burning(0)),
        Command::Tick,
    ];
    let ended = settled(&mut ledger, 1, calls);
    let crowded = Settled::Applied(Applied::Data(Outcome::Aborted(Abort::Crowded)));
    let ticked = Settled::Applied(Applied::Data(Outcome::Committed(Version::new(4))));
    let anyone = Caller::Anonymous;
    assert_eq!(ended, [told(anyone, 2), told(anyone, 3), crowded, ticked]);
    let next = settled(&mut ledger, 9, vec![Command::Call(burning(0))]);
    assert_eq!(next, [told(anyone, 5)], "the next height has its own");
}

#[test]
fn a_controller_lets_no_call_burn_more_than_a_height() {
    let mut ledger = installed();
    let fuel = |most| Command::Install(Install::Fuel(Fuel::new(most)));
    let ended = settled(
        &mut ledger,
        1,
        vec![fuel(HEIGHT_FUEL), fuel(HEIGHT_FUEL + 1)],
    );
    assert!(
        matches!(
            ended.as_slice(),
            [Settled::Applied(_), Settled::Disallowed(_)]
        ),
        "{ended:?}"
    );
}
