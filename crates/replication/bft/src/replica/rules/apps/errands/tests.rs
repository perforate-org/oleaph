use std::time::Duration;

use oleaph_beacon::Value;
use oleaph_codec::Reader;
use oleaph_crypto::Principal;
use oleaph_data::{Format, unmarked};
use oleaph_shard::{Applied, ShardState};
use oleaph_storage::{
    Abort, Call, Command, Deadline, Digest, Install, MailId, Mailed, Outcalled, Outcome, Response,
    Unanswered, Version, WriteBatch,
};

use super::super::super::fixture::{
    ANEW, DRAWS, apply, called, controlled, install, installed, proving, runs, shop, side, sided,
    signed_for,
};
use crate::fixture::{Tick, caller, client, committee, tick, vouchers};
use crate::order::{Docket, Order};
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
fn a_timer_whose_handler_draws_waits_for_a_height_that_has_a_value() {
    let mut ledger = controlled(Ledger::new(ShardState::default())).dealt(&vouchers());
    let (app, body) = (shop(), DRAWS.to_vec());
    let install = Command::Install(Install::App { app, body });
    let _installed = ledger.apply(&tick(0, vec![install]), &vouchers());
    asked(&mut ledger, 1, "later", "50");
    let drawn = |on: &Ledger| {
        let held = on.kv().get(b"app/shop/drawn").unwrap();
        held.map(std::borrow::Cow::into_owned)
    };
    for millis in [50, 51] {
        let before = runs("app/shop/note");
        empty(&mut ledger, millis);
        assert_eq!(
            runs("app/shop/note"),
            before.saturating_add(2),
            "once before the height's commands, and once after them"
        );
        assert_eq!(drawn(&ledger), None);
        assert!(ledger.errand(&committee()).is_some(), "it waits");
    }
    let value = Value::decode(&mut Reader::new(&[9; 32])).unwrap();
    let ask = Docket::new(Order::Ask.encode());
    let settled = ledger.run(Time::new(52_000_000), [&ask], &vouchers(), Some(value));
    assert_eq!(settled.unwrap(), [Settled::Ticked]);
    assert_eq!(drawn(&ledger), Some(vec![9; 32]));
    assert_eq!(ledger.errand(&committee()), None);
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

/// A ledger that lets the daemon `bot` in, which signs as `principal`, and
/// whose app then sent it a mail that waits for 50 ms.
fn mailing(principal: Principal) -> (Ledger, MailId) {
    let mut ledger = installed();
    let daemons = format!("bot={principal}").parse().unwrap();
    let let_in = Command::Install(Install::Daemons(daemons));
    let _let_in = ledger.apply(&tick(1, vec![let_in]), &vouchers());
    asked(&mut ledger, 2, "mail", "bot 50");
    let id = {
        let (_, sent) = ledger.kv().outbox().next().unwrap();
        sent.outcall().mail().unwrap().posted().unwrap().id()
    };
    (ledger, id)
}

/// Who signs what the tests' heights hold.
fn me() -> Principal {
    Principal::of(&caller().verifying_key())
}

/// What the app is told when nothing came of what it asked first, for `why`.
fn unanswered(why: Unanswered) -> Vec<u8> {
    let mut ledger = installed();
    asked(&mut ledger, 2, "later", "1000");
    let id = ledger.kv().outbox().next().unwrap().0;
    let told = Outcalled::replied(id, Err(why));
    let handler = super::super::Apps::handing(ledger.kv(), &told).unwrap();
    handler.args().join(&b' ')
}

/// What becomes of the news that `body` came of the mail `id`.
fn brought(ledger: &mut Ledger, nonce: u8, id: MailId, body: &[u8]) -> Settled {
    let response = Response::new(200, Vec::new(), body.to_vec());
    let mailed = Mailed::new(id, b"app/shop/".to_vec(), Ok(response));
    let height = tick(nonce, vec![Command::Mailed(mailed)]);
    ledger.apply(&height, &vouchers()).remove(0)
}

#[test]
fn what_its_daemon_brings_of_a_mail_is_handed_on_once() {
    let (mut ledger, id) = mailing(me());
    assert_eq!(noted(&ledger).0, 0);
    let mut after = <[u8; MailId::LEN]>::from(id);
    after[MailId::LEN - 1] += 1;
    let unknown = MailId::from(after);
    let unawaited = |settled: Settled| {
        let Settled::Disallowed(why) = settled else {
            panic!("{settled:?}");
        };
        assert_eq!(why.outcome(), Outcome::Aborted(Abort::Unawaited));
    };
    unawaited(brought(&mut ledger, 3, unknown, b"42"));
    assert_eq!(noted(&ledger).0, 0);
    let taken = brought(&mut ledger, 4, id, b"42");
    let taken_at = Outcome::Committed(Version::new(4));
    assert_eq!(taken, Settled::Applied(Applied::Data(taken_at)));
    let (count, said) = noted(&ledger);
    assert_eq!(count, 1);
    assert!(said.windows(2).any(|part| part == b"42"), "{said:?}");
    unawaited(brought(&mut ledger, 5, id, b"42"));
    assert_eq!(noted(&ledger).0, 1);
}

#[test]
fn what_came_of_a_mail_is_taken_once_members_are_to_hand_it_on_across_shards() {
    let half = b"app/shop/d";
    let mut ledger = sided(half, 1, proving());
    let shard = side(half, 1);
    let signed = |told: &mut Ledger, nonce, command| {
        let order = Order::Command(signed_for(&shard, &command, nonce));
        apply(told, order.encode())
    };
    let daemons = format!("bot={}", me()).parse().unwrap();
    let _let_in = signed(&mut ledger, 2, Command::Install(Install::Daemons(daemons)));
    let args = vec![b"bot 50 0 count said".to_vec()];
    let prefixes = vec![b"count".to_vec()];
    let mail = Call::app(shop(), b"mail".to_vec(), prefixes, args);
    let _asked = signed(&mut ledger, 3, Command::Call(mail));
    let (id, posted) = {
        let (id, sent) = ledger.kv().outbox().next().unwrap();
        (id, sent.outcall().mail().unwrap().posted().unwrap().id())
    };
    let mailed = Mailed::new(posted, b"app/shop/".to_vec(), Err(Unanswered::GivenUp));
    let settled = signed(&mut ledger, 4, Command::Mailed(mailed));
    let taken = matches!(
        settled,
        Settled::Applied(Applied::Data(Outcome::Committed(_)))
    );
    assert!(taken, "{settled:?}");
    assert!(
        ledger.kv().awaited(id).is_some(),
        "its handler is yet to run"
    );
}

#[test]
fn no_one_but_its_daemon_brings_what_came_of_a_mail() {
    let (mut ledger, id) = mailing(Principal::of(&client(6).verifying_key()));
    let settled = brought(&mut ledger, 3, id, b"42");
    assert!(matches!(settled, Settled::Disallowed(_)), "{settled:?}");
    assert!(format!("{settled:?}").contains("lets no daemon"));
    assert_eq!(noted(&ledger).0, 0);
}

#[test]
fn what_came_of_a_mail_waits_while_a_height_s_fuel_is_spent() {
    let (mut ledger, id) = mailing(me());
    let burns = called("tells", "1000000000");
    let mailed = Mailed::new(id, Vec::new(), Err(Unanswered::GivenUp));
    let height = tick(3, vec![burns, Command::Mailed(mailed)]);
    let settled = ledger.apply(&height, &vouchers()).pop().unwrap();
    let crowded = Outcome::Aborted(Abort::Crowded);
    assert_eq!(settled, Settled::Applied(Applied::Data(crowded)));
    assert_eq!(noted(&ledger).0, 0);
}

//= docs/apps.md#ask-a-daemon
//# For any other the
//# handler gets `refused`.
#[test]
fn a_mail_to_a_daemon_that_is_not_let_in_is_refused_at_once() {
    let mut ledger = installed();
    asked(&mut ledger, 2, "mail", "bot 50");
    assert_eq!(noted(&ledger), (1, unanswered(Unanswered::Refused)));
    assert_eq!(ledger.errand(&committee()), None);
}

#[test]
fn a_mail_to_a_daemon_let_in_no_more_may_have_been_done() {
    let (mut ledger, _) = mailing(me());
    let none = Command::Install(Install::Daemons("none".parse().unwrap()));
    let _let_in = ledger.apply(&tick(3, vec![none]), &vouchers());
    let (count, said) = noted(&ledger);
    assert_eq!(count, 1);
    assert!(said.ends_with(unanswered(Unanswered::Unknown).as_slice()));
}

//= docs/apps.md#ask-a-daemon
//# It gets `unknown` when no machine that runs the daemon reported back,
//# up to an hour after the time was over
#[test]
fn a_mail_that_nothing_is_brought_of_is_given_up_an_hour_after_its_moment() {
    let (mut ledger, _) = mailing(me());
    let until = Deadline::from_millis(50).after(Duration::from_secs(3600));
    assert_eq!(ledger.errand(&committee()), Some(until.next()));
    let mut at = |moment| {
        let height = Tick::at(Time::at(moment), Vec::new());
        let _none = ledger.apply(&height, &vouchers());
        noted(&ledger).0
    };
    assert_eq!(at(until), 0);
    assert_eq!(at(until.next()), 1);
    assert_eq!(ledger.errand(&committee()), None);
    assert_eq!(noted(&ledger).1, unanswered(Unanswered::Unknown));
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
    let formats = |kept: &Ledger| {
        let of = |number| {
            let key = format!("app/shop/m{number:02}");
            let value = kept.kv().get(key.as_bytes()).unwrap().unwrap();
            unmarked(&value).unwrap().0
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
