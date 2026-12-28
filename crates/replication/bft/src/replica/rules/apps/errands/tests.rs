use oleaph_data::{Format, unmarked};
use oleaph_shard::{Applied, ShardState};
use oleaph_storage::{Abort, Call, Command, Deadline, Digest, Install, Outcome, WriteBatch};

use super::super::super::fixture::{ANEW, called, controlled, install, installed, shop};
use crate::fixture::{Tick, committee, tick, vouchers};
use crate::replica::ledger::{Ledger, Settled};
use crate::view::Time;

/// Has the app's procedure `name` run with `arg`.
fn asked(ledger: &mut Ledger, nonce: u8, name: &str, arg: &str) {
    let settled = ledger.apply(&tick(nonce, vec![called(name, arg)]), &vouchers());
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
    assert_eq!(ledger.errand(&committee()), None);
    asked(&mut ledger, 1, "later", "50");
    assert_eq!(ledger.errand(&committee()), Some(Deadline::from_millis(50)));
    empty(&mut ledger, 49);
    assert_eq!(noted(&ledger).0, 0, "early");
    empty(&mut ledger, 50);
    assert_eq!(noted(&ledger).0, 1);
    empty(&mut ledger, 60);
    assert_eq!(noted(&ledger).0, 1, "once");
    assert_eq!(ledger.errand(&committee()), None);
}

#[test]
fn a_message_is_delivered_at_the_height_that_sent_it_and_its_reply_handed_on() {
    let mut ledger = installed();
    let mut another = ledger.clone();
    asked(&mut ledger, 1, "tell", "shop");
    let (count, said) = noted(&ledger);
    assert_eq!(count, 1);
    assert!(said.ends_with(b"heard"), "{said:?}");
    assert_eq!(ledger.errand(&committee()), None);
    asked(&mut another, 1, "tell", "shop");
    assert_eq!(another, ledger, "every member's");
}

#[test]
fn a_handler_is_told_that_a_message_is_refused() {
    let mut ledger = installed();
    asked(&mut ledger, 1, "tell", "nobody");
    let (count, said) = noted(&ledger);
    assert_eq!(count, 1);
    assert!(!said.ends_with(b"heard"), "{said:?}");
    assert_eq!(ledger.errand(&committee()), None);
}

#[test]
fn what_apps_ask_for_takes_half_a_height_s_fuel_at_most() {
    let mut ledger = installed();
    let args = vec![b"shop 300000000".to_vec()];
    let ask = Command::Call(Call::app(shop(), b"tell".to_vec(), Vec::new(), args));
    let _asked = ledger.apply(&tick(1, vec![ask; 3]), &vouchers());
    assert_eq!(noted(&ledger).0, 1, "the second runs, and no more");
    assert_eq!(ledger.errand(&committee()), Some(Deadline::ZERO));
    empty(&mut ledger, 1);
    assert_eq!(noted(&ledger).0, 3, "the rest later, each once");
}

/// Has the controller install `install`, and says what came of it.
fn told(ledger: &mut Ledger, nonce: u8, install: Install) -> Outcome {
    let settled = ledger.apply(&tick(nonce, vec![Command::Install(install)]), &vouchers());
    match settled.into_iter().next() {
        Some(Settled::Applied(Applied::Data(outcome))) => outcome,
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_members_rewrite_what_an_app_keeps_while_there_is_some() {
    let mut ledger = controlled(Ledger::new(ShardState::default()));
    // Before the app is there, which alone writes there from then on.
    let entries = (0..40).fold(WriteBatch::new(), |batch, number| {
        batch.put(format!("app/shop/m{number:02}"), b"a".to_vec())
    });
    let _put = ledger.apply(&tick(0, vec![Command::Kv(entries)]), &vouchers());
    let _installed = ledger.apply(&tick(1, vec![install()]), &vouchers());
    let anew = Install::App {
        app: shop(),
        body: ANEW.to_vec(),
    };
    assert!(matches!(told(&mut ledger, 2, anew), Outcome::Committed(_)));
    assert_eq!(ledger.errand(&committee()), None, "it writes the first yet");
    let format = |with: &[u8]| Install::Format {
        app: shop(),
        with: Digest::component(with),
    };
    let formats = |ledger: &Ledger| {
        let of = |number| {
            let key = format!("app/shop/m{number:02}");
            let kept = ledger.kv().get(key.as_bytes()).unwrap().unwrap();
            unmarked(&kept).unwrap().0
        };
        (of(0), of(39))
    };
    let (first, second) = (Format::FIRST, Format::new(2));
    assert!(matches!(
        told(&mut ledger, 3, format(ANEW)),
        Outcome::Committed(_)
    ));
    assert_eq!(formats(&ledger), (second, first), "some at a height");
    assert_eq!(ledger.errand(&committee()), Some(Deadline::ZERO));
    let back = Install::Switch {
        app: shop(),
        digest: Digest::component(b"asks"),
    };
    let refused = Outcome::Aborted(Abort::Outdated(second));
    assert_eq!(told(&mut ledger, 4, back), refused);
    for millis in 1..9 {
        empty(&mut ledger, millis);
    }
    assert_eq!(formats(&ledger), (second, second));
    assert_eq!(ledger.errand(&committee()), None);
}
