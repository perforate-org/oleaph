//! What calls a shard takes, and how a ledger runs them, with an
//! interpreter that tells who called.

use std::collections::BTreeMap;

use oleaph_crypto::{Chain, Principal};
use oleaph_shard::{Applied, ShardState};
use oleaph_storage::{
    Abort, Access, Ahead, Barred, Bodies, Call, Caller, Claim, Command, DaemonCall, DaemonTurn,
    Deadline, Delivery, Digest, Editions, Face, Fuel, Incoming, Install, Interpreted, Lineup,
    Listed, MessageId, Method, Outcall, OutcallId, Outcalled, Outcome, Prefix, Primary, Random,
    Recipient, RequestHead, Revision, Scout, Sent, SpaceId, Span, Stamp, TxnId, Version,
};

use super::super::fixture::{TOLD, called, installed, shop, with_value};
use super::{BODY_FUEL, Burned, HEIGHT_FUEL, REPLY_FUEL};
use crate::fixture::{caller, client, tick, vouchers};
use crate::order::Asked;
use crate::replica::ledger::{Ledger, Settled};

/// A call of the app that burns `fuel`, and [`TOLD`].
fn burning(fuel: u64) -> Call {
    Call::app(
        shop(),
        b"tells".to_vec(),
        Vec::new(),
        vec![fuel.to_string().into_bytes()],
    )
}

fn me() -> Principal {
    Principal::of(&caller().verifying_key())
}

/// What each of `commands`, of one height, came to on `ledger`.
fn settled(ledger: &mut Ledger, nonce: u8, commands: Vec<Command>) -> Vec<Settled> {
    ledger.apply(&tick(nonce, commands), &vouchers())
}

/// What a call that `who` made, applied at `at`, came to, once it burned
/// `burned`.
fn told(who: &Caller, at: u64, burned: u64) -> Settled {
    Settled::Applied(Applied::Data(Outcome::Called {
        at: Stamp::new(Version::new(at), Deadline::ZERO),
        reply: Interpreted::Replied(format!("{who:?}").into_bytes()),
        burned,
    }))
}

#[test]
fn a_call_is_its_sender_s_or_no_one_s_and_writes_as_the_app() {
    let mut ledger = installed();
    let own = Caller::Principal(me());
    let calls = vec![
        Command::Call(burning(1).by(own.clone())),
        Command::Call(burning(1)),
    ];
    let mut another = ledger.clone();
    let ended = settled(&mut ledger, 1, calls.clone());
    assert_eq!(
        ended,
        [
            told(&own, 2, 1 + TOLD),
            told(&Caller::Anonymous, 3, 1 + TOLD)
        ]
    );
    let _ended = settled(&mut another, 1, calls);
    assert_eq!(another, ledger, "every member's");
    let written = ledger.kv().get(b"app/shop/n").unwrap();
    assert_eq!(written.as_deref(), Some(&b"1"[..]), "the app's own key");
}

#[test]
fn a_call_that_claims_what_its_sender_cannot_show_is_refused() {
    let mut ledger = installed();
    let other = Principal::from_bytes(b"other").unwrap();
    let delivery = Delivery::new(MessageId::new([1; 20]), Deadline::MAX);
    let body = b"asks".to_vec();
    let by_digest = Call::procedure(
        Digest::component(&body),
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
        from_daemon("bot", "bot", 1).by(Caller::Anonymous),
    ];
    let version = ledger.kv().version();
    let calls = calls.map(Command::Call).to_vec();
    for (at, ended) in settled(&mut ledger, 1, calls).iter().enumerate() {
        assert!(matches!(ended, Settled::Disallowed(_)), "{at}: {ended:?}");
    }
    assert_eq!(ledger.kv().version(), version, "nothing ran");
}

//= docs/apps.md#limits
//# A `bft` shard burns at most 1 billion a height on calls that may write;
//# the rest wait for the next height.
#[test]
fn a_height_runs_calls_until_they_burned_its_fuel() {
    let mut ledger = installed();
    let calls = vec![
        Command::Call(burning(HEIGHT_FUEL - 1 - 2 * TOLD)),
        Command::Call(burning(1)),
        Command::Call(burning(0)),
        Command::Tick,
    ];
    let ended = settled(&mut ledger, 1, calls);
    let crowded = Settled::Applied(Applied::Data(Outcome::Aborted(Abort::Crowded)));
    let ticked = Settled::Applied(Applied::Data(Outcome::Committed(Version::new(4))));
    let anyone = Caller::Anonymous;
    let first = told(&anyone, 2, HEIGHT_FUEL - 1 - TOLD);
    let second = told(&anyone, 3, 1 + TOLD);
    assert_eq!(ended, [first, second, crowded, ticked]);
    assert_eq!(ledger.burned(), HEIGHT_FUEL);
    let next = settled(&mut ledger, 9, vec![Command::Call(burning(0))]);
    assert_eq!(ledger.burned(), TOLD);
    assert_eq!(
        next,
        [told(&anyone, 5, TOLD)],
        "the next height has its own"
    );
}

/// The first phase of `call` on the ledger, its only shard, which it runs on
/// having read nothing.
fn ahead(call: Call) -> Command {
    let made = (SpaceId::DEFAULT, call);
    let release = Digest::component(b"asks").into();
    let ran = (release, Deadline::from_millis(1));
    let shards = vec![(Span::FULL.into(), Version::new(1))];
    let claim = Claim::new(made, ran, Scout::default(), shards).unwrap();
    let primary = Primary::new(SpaceId::DEFAULT, "app/shop/n");
    let txn = (TxnId::new(7), primary, Deadline::from_millis(1_000));
    Command::Ahead(Box::new(Ahead::new(txn, claim, 0).unwrap()))
}

#[test]
fn a_call_across_shards_is_its_sender_s_or_no_one_s_too() {
    let other = Principal::from_bytes(b"other").unwrap();
    for (caller, taken) in [
        (Caller::Principal(me()), true),
        (Caller::Anonymous, true),
        (Caller::Principal(other), false),
        (Caller::Shard, false),
    ] {
        let command = ahead(burning(1).by(caller.clone()));
        let ended = settled(&mut installed(), 1, vec![command]).remove(0);
        let prepared = matches!(
            ended,
            Settled::Applied(Applied::Data(Outcome::Prepared { .. }))
        );
        assert_eq!(prepared, taken, "{caller:?}: {ended:?}");
        assert_eq!(matches!(ended, Settled::Disallowed(_)), !taken);
    }
    let delivery = Delivery::new(MessageId::new([1; 20]), Deadline::MAX);
    let claims = ahead(burning(1).delivering(delivery));
    let ended = settled(&mut installed(), 1, vec![claims]).remove(0);
    assert!(matches!(ended, Settled::Disallowed(_)), "{ended:?}");
}

/// Only the shard's members hand an app what its outcall came to.
#[test]
fn no_writer_answers_an_outcall_by_a_call() {
    let outcall = Outcall::to(Recipient::Later(Deadline::ZERO), b"tells");
    let sent = Sent::new(shop(), outcall.with_prefixes(vec![Vec::new()]));
    let fired = Outcalled::fired(OutcallId::new(Version::new(1), 0));
    let answers = Call::answering(&fired, &sent);
    for command in [Command::Call(answers.clone()), ahead(answers)] {
        let ended = settled(&mut installed(), 1, vec![command]).remove(0);
        let Settled::Disallowed(why) = ended else {
            panic!("{ended:?}");
        };
        assert!(why.to_string().contains("an answer"), "{why}");
    }
}

/// Handed over by itself or as a call across shards, a request that its
/// caller signed is taken once.
#[test]
fn a_signed_request_is_taken_once_across_shards_too() {
    let mut ledger = installed().named("games");
    let request = || requested(5, "POST", 1);
    let prepared = settled(&mut ledger, 1, vec![ahead(request())]).remove(0);
    assert!(
        matches!(
            prepared,
            Settled::Applied(Applied::Data(Outcome::Prepared { .. }))
        ),
        "{prepared:?}"
    );
    let waits = settled(&mut ledger, 2, vec![Command::Call(request())]).remove(0);
    assert!(
        matches!(
            waits,
            Settled::Applied(Applied::Data(Outcome::Aborted(Abort::Held { .. })))
        ),
        "{waits:?}"
    );
}

//= docs/apps.md#limits
//# A `bft` shard burns at most 1 billion a height on calls that may write; the
//# rest wait for the next height.
#[test]
fn a_call_across_shards_burns_its_height_s_fuel() {
    let mut ledger = installed();
    let commands = vec![
        ahead(burning(HEIGHT_FUEL)),
        Command::Call(burning(0)),
        ahead(burning(0)),
    ];
    let ended = settled(&mut ledger, 1, commands);
    let crowded = Settled::Applied(Applied::Data(Outcome::Aborted(Abort::Crowded)));
    assert_eq!(ended.get(1..), Some([crowded.clone(), crowded].as_slice()));
}

//= docs/apps.md#limits
//# A `bft` shard burns at most 1 billion a height on calls that may write; the
//# rest wait for the next height.
//= docs/apps.md#limits
//# There `fuel` goes up to 1 billion, and the body of a request up to 3 MiB.
#[test]
fn a_controller_lets_no_call_burn_more_than_a_height() {
    let mut ledger = installed();
    let fuel = |most| Command::Install(Install::Fuel(Fuel::new(most)));
    let ended = settled(
        &mut ledger,
        1,
        vec![fuel(1_000_000_000), fuel(1_000_000_001)],
    );
    assert!(
        matches!(
            ended.as_slice(),
            [Settled::Applied(_), Settled::Disallowed(_)]
        ),
        "{ended:?}"
    );
}

//= docs/apps.md#limits
//# There `fuel` goes up to 1 billion, and the body of a request up to 3 MiB.
#[test]
fn a_controller_lets_no_request_be_larger_than_an_order_holds() {
    let mut ledger = installed();
    let bodies = |request| Command::Install(Install::Bodies(Bodies::new(request, 32).unwrap()));
    let ended = settled(&mut ledger, 1, vec![bodies(3), bodies(4)]);
    assert!(
        matches!(
            ended.as_slice(),
            [Settled::Applied(_), Settled::Disallowed(_)]
        ),
        "{ended:?}"
    );
}

#[test]
fn what_calls_reply_counts_as_burned_at_their_height() {
    let mut ledger = installed();
    let _ended = settled(&mut ledger, 1, vec![called("recite", "3")]);
    assert_eq!(ledger.burned(), 3 * REPLY_FUEL);
}

#[test]
fn no_controller_installs_a_version_whose_body_no_member_was_sent() {
    let mut ledger = installed();
    let nowhere = Editions::new(Digest::component(b"nowhere"));
    let version = Command::Install(Install::Versions(Lineup::new(
        Revision::new(1),
        BTreeMap::from([(shop(), Listed::Recorded(nowhere.clone()))]),
    )));
    let setup = Command::Install(Install::Setup {
        revision: Revision::new(1),
        app: shop(),
        editions: nowhere,
    });
    let ended = settled(&mut ledger, 1, vec![version, setup]);
    assert!(
        matches!(
            ended.as_slice(),
            [Settled::Disallowed(_), Settled::Disallowed(_)]
        ),
        "{ended:?}"
    );
}

#[test]
fn a_space_owes_what_its_apps_burned_and_were_made_of_once() {
    let [shop, game] = ["shop/", "game/"].map(Prefix::new);
    let mut burned = Burned::new();
    burned.burn(Some(&shop), 5);
    burned.reply(Some(&shop), 1 << 10);
    let ran = REPLY_FUEL + 5;
    assert_eq!((burned.get(), burned.of(&shop)), (ran, ran));
    burned.make(&shop, 3 << 10);
    assert_eq!((burned.get(), burned.of(&shop)), (ran, ran), "beside it");
    assert_eq!(burned.take_owed(&shop), ran + 3 * BODY_FUEL);
    assert_eq!(burned.take_owed(&shop), 0, "told once");
    burned.burn(None, 7);
    assert_eq!((burned.of(&game), burned.take_owed(&game)), (0, 0));
}

#[test]
fn no_controller_has_an_app_rewrite_its_data() {
    let mut ledger = installed();
    let step = Command::Install(Install::Rewriting(shop()));
    let ended = settled(&mut ledger, 1, vec![step]);
    assert!(
        matches!(ended.as_slice(), [Settled::Disallowed(_)]),
        "{ended:?}"
    );
}

#[test]
fn a_reply_burns_of_its_height_by_the_whole_kibibyte() {
    let mut burned = Burned::new();
    burned.reply(None, 1023);
    assert_eq!(burned.get(), 0, "a small one is free");
    burned.reply(None, 2047);
    assert_eq!(burned.get(), REPLY_FUEL);
    burned.reply(None, 10 << 20);
    assert!(
        burned.holds_back(&Command::Call(burning(0))),
        "ten MiB fill it"
    );
    let app = Command::Install(Install::App {
        app: shop(),
        body: Vec::new(),
    });
    assert!(burned.holds_back(&app), "a setup is a call");
    let removal = Command::Install(Install::Removal(shop()));
    assert!(!burned.holds_back(&removal));
}

/// The call that the client of `seed` signed a request of `method` for, to
/// the app of the space `games`, telling the app to burn `fuel`.
fn requested(seed: u64, method: &str, fuel: u64) -> Call {
    requested_of(Face::Procedures, (seed, method, fuel))
}

/// As [`requested`], of an app that meets the web as `face`.
fn requested_of(face: Face, what: (u64, &str, u64)) -> Call {
    requested_until(60_000, face, what)
}

/// As [`requested_of`], in a request that expires at `until`, in
/// milliseconds.
fn requested_until(until: u64, face: Face, (seed, method, fuel): (u64, &str, u64)) -> Call {
    let key = client(seed);
    let target = format!("/games/shop/tells?arg={fuel}");
    let request = RequestHead::new(
        (method, "node", &target),
        Vec::new(),
        Deadline::from_millis(until),
    )
    .sign(b"", Chain::direct(key.verifying_key()), &key)
    .unwrap();
    oleaph_web::proven(request, b"", ("games", &shop().into()), face).unwrap()
}

//= docs/apps.md#who-calls
//# Every member checks the signature and derives the call from the request, so
//# the node in between can change neither the caller nor what was asked.
#[test]
fn a_call_is_whose_signed_request_it_carries_whoever_hands_it_over() {
    let mut ledger = installed().named("games");
    let theirs = Caller::Principal(Principal::of(&client(5).verifying_key()));
    let call = Command::Call(requested(5, "POST", 1));
    let ended = settled(&mut ledger, 1, vec![call.clone()]);
    assert_eq!(ended, [told(&theirs, 2, 1 + TOLD)]);
    // Handed over again, by whoever saw it, it runs no more.
    let version = ledger.kv().version();
    let again = settled(&mut ledger, 2, vec![call]);
    assert_eq!(again, [told(&theirs, 2, 0)]);
    assert_eq!(ledger.kv().version(), version, "nothing ran");

    let read = requested(5, "GET", 1);
    assert_eq!(
        ledger
            .credence(&Asked::default())
            .vouches(ledger.kv(), &read, Deadline::ZERO),
        Ok(())
    );
    let across = settled(&mut ledger, 3, vec![ahead(read)]).remove(0);
    assert!(!matches!(across, Settled::Disallowed(_)), "{across:?}");
}

#[test]
fn only_its_owner_speaks_on_a_websocket_whoever_hands_it_over() {
    let web = |owner: Principal, body: &[u8]| {
        let name = oleaph_storage::connection_of(owner, 7).into_bytes();
        let headers = vec![(oleaph_storage::CONNECTION_ID.into(), name)];
        let incoming = Incoming::new(Method::Post, "/room", headers, body.to_vec());
        Call::web(shop(), &incoming).unwrap()
    };
    let other = Principal::from_bytes(b"other").unwrap();
    let said = b"TEXT 2\r\nhi\r\n".as_slice();
    for (call, taken) in [
        (web(other, said), false),
        (web(other, said).by(Caller::Principal(me())), false),
        (web(me(), said).by(Caller::Principal(me())), true),
        (web(other, b"DISCONNECT\r\n"), true),
    ] {
        for command in [Command::Call(call.clone()), ahead(call)] {
            let ended = settled(&mut installed(), 1, vec![command]).remove(0);
            let why = format!("{ended:?}");
            assert_eq!(matches!(ended, Settled::Disallowed(_)), !taken, "{why}");
            assert_eq!(why.contains("only its owner"), !taken, "{why}");
        }
    }
}

#[test]
fn nobody_tells_what_another_server_answered() {
    let call = Call::app(shop(), b"buy".to_vec(), Vec::new(), Vec::new());
    for heard in [None, Some(oleaph_storage::Answers::default())] {
        let taken = heard.is_none();
        let call = heard.map_or_else(|| call.clone(), |heard| call.clone().hearing(heard));
        for command in [Command::Call(call.clone()), ahead(call)] {
            let ended = settled(&mut installed(), 1, vec![command]).remove(0);
            let why = format!("{ended:?}");
            assert_eq!(why.contains("what others answered"), !taken, "{why}");
        }
    }
}

/// The seed of the client that signs what the commands of a height come in.
const MINE: u64 = 9;

/// A ledger that lets the daemon `bot` in, which signs as the client of
/// `seed`.
fn letting_in(seed: u64) -> Ledger {
    let mut ledger = installed().named("games");
    let principal = Principal::of(&client(seed).verifying_key());
    let daemons = format!("bot={principal}").parse().unwrap();
    let let_in = Command::Install(Install::Daemons(daemons));
    let ended = settled(&mut ledger, 1, vec![let_in]).remove(0);
    assert!(matches!(ended, Settled::Applied(_)), "{ended:?}");
    ledger
}

/// The call `place` that the daemon `named` makes in its first turn, which
/// says that `numbered` does.
fn from_daemon(named: &str, numbered: &str, place: u8) -> Call {
    let turn = DaemonTurn::new(1, 1, 1);
    let number = DaemonCall::new(numbered.parse().unwrap(), turn, [place; 32]);
    burning(1)
        .with_access(Access::Write)
        .from_daemon(named.parse().unwrap(), Some(number))
}

//= docs/daemons.md#apps-of-a-bft-space
//# Calls run once here too, and the app sees the daemon by its name.
#[test]
fn a_daemon_calls_once_where_its_principal_is_let_in() {
    let mut ledger = letting_in(MINE);
    let bot = Caller::Daemon("bot".parse().unwrap());
    let call = Command::Call(from_daemon("bot", "bot", 1));
    let first = told(&bot, 3, 1 + TOLD);
    assert_eq!(
        settled(&mut ledger, 2, vec![call.clone()]).first(),
        Some(&first)
    );
    let again = settled(&mut ledger, 3, vec![call]);
    assert_eq!(again, [told(&bot, 3, 0)], "again");
    let across = settled(&mut ledger, 4, vec![ahead(from_daemon("bot", "bot", 2))]).remove(0);
    assert!(
        matches!(
            across,
            Settled::Applied(Applied::Data(Outcome::Prepared { .. }))
        ),
        "{across:?}"
    );
}

//= docs/daemons.md#apps-of-a-bft-space
//# Until the daemon is let in, the
//# app's space refuses its calls.
#[test]
fn no_one_else_calls_as_a_daemon() {
    let refused = |mut ledger: Ledger, call: Call| {
        for command in [Command::Call(call.clone()), ahead(call)] {
            let ended = settled(&mut ledger, 2, vec![command]).remove(0);
            assert!(matches!(ended, Settled::Disallowed(_)), "{ended:?}");
        }
    };
    refused(installed(), from_daemon("bot", "bot", 1));
    refused(letting_in(6), from_daemon("bot", "bot", 1));
    let mine = || letting_in(MINE);
    refused(mine(), from_daemon("other", "other", 1));
    refused(mine(), from_daemon("bot", "other", 1));
    refused(mine(), from_daemon("other", "bot", 1));
    let shared = from_daemon("bot", "bot", 1).within(Prefix::new("shop/"));
    refused(mine(), shared); // Those that share the shard let in none.
}

#[test]
fn a_daemon_reads_by_the_requests_it_signs() {
    let read = requested(5, "GET", 1).by(Caller::Daemon("bot".parse().unwrap()));
    let vouched = |ledger: &Ledger, call: &Call| {
        let asked = Asked::default();
        let vouched = ledger.credence(&asked);
        vouched.vouches(ledger.kv(), call, Deadline::ZERO).is_ok()
    };
    assert!(vouched(&letting_in(5), &read));
    assert!(!vouched(&letting_in(6), &read), "another signs as it");
    assert!(!vouched(&installed().named("games"), &read), "not let in");
    let other = requested(5, "GET", 1).by(Caller::Daemon("other".parse().unwrap()));
    assert!(!vouched(&letting_in(5), &other), "by another name");
    // Whoever hands its request over, and signs as someone else.
    let handed = settled(&mut letting_in(5), 2, vec![ahead(read)]).remove(0);
    assert!(!matches!(handed, Settled::Disallowed(_)), "{handed:?}");
}

#[test]
fn a_request_for_another_call_or_space_proves_nothing() {
    let other = Caller::Principal(Principal::of(&client(6).verifying_key()));
    let changed = || requested(5, "GET", 1).by(other.clone());
    let claimed = || vec![Command::Call(changed()), ahead(changed())];
    let refused = |ledger: &mut Ledger, commands: Vec<Command>, why: &str| {
        for ended in settled(ledger, 1, commands) {
            let Settled::Disallowed(said) = ended else {
                panic!("{why}: {ended:?}");
            };
            assert!(said.to_string().contains(why), "{said}");
        }
    };
    refused(&mut installed().named("games"), claimed(), "another call");
    let whole = || vec![Command::Call(requested(5, "POST", 1))];
    refused(&mut installed().named("bank"), whole(), "another call");
    refused(&mut installed(), whole(), "no name");
}

#[test]
fn a_request_out_of_its_time_is_told_so() {
    let told = |name: &str, until| {
        let call = requested_until(until, Face::Procedures, (5, "POST", 1));
        let mut ledger = installed().named(name);
        let ended = settled(&mut ledger, 1, vec![Command::Call(call)]).remove(0);
        let Settled::Disallowed(why) = ended else {
            panic!("{ended:?}");
        };
        why.outcome()
    };
    // An hour ahead is as good as past: a shard takes neither.
    let untimely = told("games", 3_600_000);
    assert_eq!(untimely, Outcome::Aborted(Abort::Expired));
    let elsewhere = told("bank", 60_000);
    let barred = Outcome::Aborted(Abort::Barred(Barred::Unallowed));
    assert_eq!(elsewhere, barred);
}

#[test]
fn a_request_to_an_app_that_is_not_installed_is_still_its_signer_s() {
    let mut ledger = Ledger::new(ShardState::default()).named("games");
    for face in [Face::Procedures, Face::Handler] {
        let call = Command::Call(requested_of(face, (5, "POST", 1)));
        let ended = settled(&mut ledger, 1, vec![call]).remove(0);
        // It comes to why it cannot run, not to a doubt of who made it.
        assert!(
            matches!(
                ended,
                Settled::Applied(Applied::Data(Outcome::Aborted(Abort::Uninstalled)))
            ),
            "{face:?}: {ended:?}"
        );
    }
}

/// Who signed a request could else choose between a value and another, or none.
#[test]
fn what_a_user_or_a_daemon_asks_for_is_taken_with_its_one_value_alone() {
    let signed = || requested(5, "POST", 1);
    let daemon = || from_daemon("bot", "bot", 1);
    for call in [signed(), daemon()] {
        let mut ledger = letting_in(MINE).dealt(&vouchers());
        let wanted = Command::Call(call.clone().drawing(Some(Random::Wanted)));
        let undrawn = settled(&mut ledger, 2, vec![wanted.clone()]).remove(0);
        let why = Settled::Applied(Applied::Data(Outcome::Aborted(Abort::Undrawn)));
        assert_eq!(undrawn, why, "the height has none");
        let given = |asked: &mut Ledger, nonce| {
            let settled = with_value(asked, &tick(nonce, vec![wanted.clone()]), 9).remove(0);
            let Settled::Applied(Applied::Data(Outcome::Pledged { pledge, .. })) = settled else {
                panic!("{settled:?}");
            };
            pledge
        };
        let pledge = given(&mut ledger, 3);
        assert_eq!(given(&mut ledger, 4), pledge, "asked again");
        assert_eq!(pledge.until(), None, "its request tells it");

        let other = call.clone().drawing(Some(Random::Given([7; 32])));
        for refused in [call.clone(), other] {
            for command in [Command::Call(refused.clone()), ahead(refused)] {
                let ended = settled(&mut ledger, 5, vec![command]).remove(0);
                assert!(matches!(ended, Settled::Disallowed(_)), "{ended:?}");
            }
        }
        let run = Command::Call(call.clone().pledged(&pledge));
        let ran = settled(&mut ledger, 6, vec![run]).remove(0);
        let is_called = |ended: &Settled| {
            matches!(
                ended,
                Settled::Applied(Applied::Data(Outcome::Called { .. }))
            )
        };
        assert!(is_called(&ran), "{ran:?}");
        // From then on whoever may ask is told that, however they do.
        for again in [wanted.clone(), Command::Call(call.clone())] {
            let ended = settled(&mut ledger, 7, vec![again]).remove(0);
            assert!(is_called(&ended), "{ended:?}");
        }
    }
}
