use oleaph_shard::Applied;
use oleaph_storage::{Call, Command, Deadline, Outcome};

use super::super::super::fixture::{installed, shop};
use crate::fixture::{Tick, committee, tick, vouchers};
use crate::replica::ledger::{Ledger, Settled};
use crate::view::Time;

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
    assert_eq!(ledger.errand(&committee()), None);
    asked(&mut ledger, 1, "later", "50");
    assert_eq!(ledger.errand(&committee()), Some(Deadline::new(50)));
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
    assert_eq!(ledger.errand(&committee()), Some(Deadline::new(0)));
    empty(&mut ledger, 1);
    assert_eq!(noted(&ledger).0, 3, "the rest later, each once");
}
