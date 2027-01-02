//! Tests of what the apps of the spaces that share a shard ask of the web.

use oleaph_codec::put_bytes;
use oleaph_consensus::NodeId;
use oleaph_storage::{
    Command, Deadline, Install, Installed, OutcallId, Outcalled, Request, Response, Span,
    Unanswered, Version, Window, WriteBatch,
};

use super::{
    GAME, Ledger, Quota, SECOND, SHOP, ShardId, Shared, Tenant, both, called, done, giver, holding,
    install, kept_by, landed, proof, ran, shown, tenancy, within,
};
use crate::committee::Endorsement;
use crate::fixture::{DOMAIN, Tick, committee, key, vouchers};
use crate::order::Order;
use crate::replica::rules::apps::housed as rolls;
use crate::replica::rules::fixture::seated;
use crate::replica::rules::shared::{Errand, timetable};
use crate::replica::{Question, Settled, Turn, given, statement};
use crate::view::Time;

/// Has the shop of `tenant` ask the web.
fn fetch(tenant: Tenant) -> Command {
    called(tenant, "fetch", "")
}

/// A shard both spaces share, each with the shop, where that of `SHOP` awaits an
/// answer.
fn asking() -> Ledger {
    let mut ledger = both();
    let shops = [SHOP, GAME].map(|tenant| install(tenant, b"one"));
    done(&mut ledger, shops.into());
    done(&mut ledger, vec![fetch(SHOP)]);
    ledger
}

/// What the member `node` is to send for `ledger`.
fn asked(ledger: &Ledger, node: u64) -> Vec<(Question, Request, Turn)> {
    seated(node, |sitting| ledger.requests(sitting))
}

/// The first request that apps of `ledger` await the answer to.
fn question(ledger: &Ledger) -> Question {
    let mut each = (1..=4).flat_map(|node| asked(ledger, node));
    each.next().unwrap().0
}

/// The answer to `question` that says `body`.
fn says(question: &Question, body: &str) -> Vec<u8> {
    let response = Response::new(200, Vec::new(), body.as_bytes().to_vec());
    given(question, Ok(response))
}

/// What becomes of `answer`, which the member `node` gives in `second`.
fn answers(ledger: &mut Ledger, second: u64, (node, answer): (u64, &[u8])) -> Settled {
    let signature = key(node).sign(&statement(answer, DOMAIN));
    let by = Endorsement::new(NodeId::new(node), signature);
    let order = Order::Answer(answer.to_vec(), by).encode();
    let time = Time::new(second.saturating_mul(SECOND));
    let mut settled = ledger.apply(&Tick::at(time, vec![order]), &vouchers());
    settled.pop().unwrap()
}

/// A height in `second` that holds no command.
fn empty(ledger: &mut Ledger, second: u64) {
    assert!(ran(ledger, second, Vec::new()).is_empty());
}

/// When `ledger` has something to do next, in milliseconds.
fn next(ledger: &Ledger) -> Option<u64> {
    ledger.errand(&committee()).map(Deadline::millis)
}

/// What the handler of the shop of `tenant` was told last.
fn told(ledger: &Ledger, tenant: Tenant) -> Option<String> {
    let said = kept_by(ledger, tenant, b"said")?;
    Some(String::from_utf8_lossy(&said).into_owned())
}

/// How many units `SHOP` used.
fn units(ledger: &Ledger) -> u64 {
    tenancy(ledger, SHOP).usage().total()
}

//= docs/shared-shards.md#run-apps
//# An app may call out over HTTP, and gets the response that `f + 1` members agree on.
#[test]
fn an_app_of_a_space_is_told_what_enough_members_were_answered_alike() {
    let mut ledger = asking();
    assert_eq!(ledger.kv().outbox().count(), 0);
    let turns: Vec<_> = (1..=4).map(|node| asked(&ledger, node)).collect();
    let first = |each: &&Vec<(_, _, Turn)>| matches!(each[..], [(_, _, Turn::Now)]);
    assert_eq!(turns.iter().filter(first).count(), 2);
    let asked_for = question(&ledger);
    assert_eq!(asked_for.tenant(), Some(SHOP));
    assert_eq!(next(&ledger), Some(60_000), "until it is given up");

    let answer = says(&asked_for, "42");
    let once = answers(&mut ledger, 1, (1, &answer));
    assert_eq!(once, Settled::Answered);
    assert!(asked(&ledger, 1).is_empty(), "it answered");
    assert_eq!(
        next(&ledger),
        Some(31_000),
        "as long as the others may take"
    );
    let again = answers(&mut ledger, 1, (1, &answer));
    assert!(matches!(again, Settled::Disallowed(_)));
    assert_eq!(told(&ledger, SHOP), None, "one alone");
    assert_eq!(answers(&mut ledger, 2, (2, &answer)), Settled::Answered);
    assert!((1..=4).all(|node| asked(&ledger, node).is_empty()));
    assert_eq!(next(&ledger), Some(2000), "at once");
    empty(&mut ledger, 2);
    let said = told(&ledger, SHOP).unwrap();
    assert!(said.starts_with("ctx") && said.ends_with("42"), "{said}");
    assert_eq!((told(&ledger, GAME), next(&ledger)), (None, None));
    let late = answers(&mut ledger, 2, (3, &answer));
    assert!(matches!(late, Settled::Disallowed(_)), "awaited no more");
}

//= docs/shared-shards.md#run-apps
//# The app is told `TimedOut` after a minute.
#[test]
fn an_app_of_a_space_waits_a_minute_for_the_web() {
    let mut ledger = asking();
    let asked_for = question(&ledger);
    empty(&mut ledger, 59);
    assert_eq!(told(&ledger, SHOP), None);
    empty(&mut ledger, 60);
    let said = told(&ledger, SHOP).unwrap();
    assert!((1..=4).all(|node| asked(&ledger, node).is_empty()));
    assert_eq!(next(&ledger), None);

    let mut other = asking();
    let none = given(&asked_for, Err(Unanswered::TimedOut));
    for node in [1, 2] {
        assert_eq!(answers(&mut other, 1, (node, &none)), Settled::Answered);
    }
    empty(&mut other, 1);
    assert_eq!(told(&other, SHOP), Some(said), "as if they said so");
}

#[test]
fn an_app_of_a_space_waits_for_the_silent_only_so_long() {
    let mut ledger = asking();
    let asked_for = question(&ledger);
    for (node, body) in [(1, "a"), (2, "b")] {
        let answer = says(&asked_for, body);
        let _given = answers(&mut ledger, 1, (node, &answer));
    }
    empty(&mut ledger, 30);
    empty(&mut ledger, 30);
    assert_eq!(told(&ledger, SHOP), None);
    // The height that gives up on them, and the one that tells.
    empty(&mut ledger, 31);
    assert_eq!(next(&ledger), Some(31_000));
    empty(&mut ledger, 31);
    assert!(told(&ledger, SHOP).is_some());
}

#[test]
fn an_answer_is_to_a_request_that_the_space_awaits() {
    let mut ledger = asking();
    let asked_for = question(&ledger);
    let inquiry = ledger.kv().requests(&SHOP.prefix(), 1).unwrap().remove(0);
    let other = OutcallId::new(Version::new(99), 0);
    // As it encodes, where the request is kept and the outcall: one that the key does not say, one of
    // the shard's own, and one whose key holds something else.
    let answer = |key: &[u8], id| {
        let mut bytes = vec![u8::from(!key.is_empty())];
        if !key.is_empty() {
            put_bytes(&mut bytes, key).unwrap();
        }
        let none = Outcalled::new(id, Err(Unanswered::Failed));
        none.encode(&mut bytes).unwrap();
        bytes
    };
    let (key, id) = (inquiry.key(), inquiry.id());
    let record = Installed::key(&SHOP.prefix());
    for wrong in [answer(key, other), answer(&[], id), answer(&record, id)] {
        let settled = answers(&mut ledger, 1, (1, &wrong));
        assert!(matches!(settled, Settled::Disallowed(_)), "{settled:?}");
    }
    let right = answer(key, id);
    assert_eq!(right, given(&asked_for, Err(Unanswered::Failed)));
    assert_eq!(next(&ledger), Some(60_000), "nothing came");
}

//= docs/shared-shards.md#run-apps
//# Each answer that a member gets costs 5 units, and 1 more for each KiB of it.
#[test]
fn each_answer_of_a_member_costs_the_space() {
    let costs = |body: &str| {
        let mut ledger = asking();
        let answer = says(&question(&ledger), body);
        let before = units(&ledger);
        let _given = answers(&mut ledger, 1, (1, &answer));
        // What is told of it, it is with the next of its commands.
        let _told = ran(&mut ledger, 1, vec![called(SHOP, "tells", "0")]);
        units(&ledger) - before
    };
    let idle = {
        let mut ledger = asking();
        let before = units(&ledger);
        let _told = ran(&mut ledger, 1, vec![called(SHOP, "tells", "0")]);
        units(&ledger) - before
    };
    assert_eq!(costs(""), idle + 5);
    assert_eq!(costs(&"x".repeat(3 << 10)), idle + 8);
}

#[test]
fn a_ledger_resumes_with_the_answers_for_a_space() {
    let mut ledger = asking();
    let answer = says(&question(&ledger), "42");
    let _first = answers(&mut ledger, 1, (1, &answer));
    let rules = Shared::new(ShardId::new(2)).on(Quota::new(1_000_000, 0));
    let anew = holding(1, rules, WriteBatch::new());
    let stored = ledger.encoded().stored(ledger.height());
    let mut resumed = anew.resume(stored).unwrap();
    assert_eq!(answers(&mut resumed, 1, (2, &answer)), Settled::Answered);
    empty(&mut resumed, 1);
    assert!(told(&resumed, SHOP).is_some(), "two alike");
}

//= docs/shared-shards.md#run-apps
//# A request carries the same `Idempotency-Key` wherever its space moves.
#[test]
fn a_space_takes_what_it_asked_the_web_along() {
    let mut giver = giver();
    let rules = Shared::new(ShardId::new(2)).on(Quota::new(1_000_000, 0));
    let mut taker = holding(1, rules, WriteBatch::new());
    done(&mut giver, vec![install(SHOP, b"one"), fetch(SHOP)]);
    let there = question(&giver);
    let errand = Window::from(Span::only(&Errand::key(ShardId::new(1), 0)));
    let begin = (Vec::new(), proof(&giver, 2, &errand));
    assert_eq!(shown(&mut taker, begin), "");
    assert_eq!(super::bring(&mut taker, &giver, b"one"), "");
    assert_eq!(landed(&mut taker, &giver), "");
    assert!(asked(&taker, 1).is_empty(), "it is not there yet");
    let record = Span::only(&SHOP.record()).into();
    let near = (SHOP.landing(), proof(&taker, 1, &record));
    assert_eq!(shown(&mut giver, near), "", "it lets go");
    assert!((1..=4).all(|node| asked(&giver, node).is_empty()));
    assert_eq!(landed(&mut taker, &giver), "");
    let here = question(&taker);
    assert_eq!(here, there);
    let [one, two] = [1, 2].map(ShardId::new);
    assert_eq!(here.name(one), there.name(two), "to a server");
    assert_eq!(here.name(one).len(), 64);
}

#[test]
fn a_space_says_where_its_apps_call_out_to() {
    let mut ledger = asking();
    let places: oleaph_storage::Destinations = "example.com".parse().unwrap();
    done(
        &mut ledger,
        vec![within(SHOP, Install::Destinations(places.clone()))],
    );
    assert_eq!(question(&ledger).destinations(ledger.kv()), places);
    done(&mut ledger, vec![fetch(GAME)]);
    let mut each = asked(&ledger, 1).into_iter().chain(asked(&ledger, 2));
    let theirs = each.find(|(question, ..)| question.tenant() == Some(GAME));
    let told = theirs.unwrap().0.destinations(ledger.kv());
    assert_eq!(told, oleaph_storage::Destinations::NONE);
}

#[test]
fn a_height_writes_nothing_for_spaces_that_are_listed_as_they_are() {
    let ledger = asking();
    let both = [SHOP, GAME].into();
    let batch = timetable::list((ledger.kv(), rolls::are_open), &both, WriteBatch::new()).unwrap();
    assert_eq!(batch, WriteBatch::new());
}

/// Has enough members say in `second` that what `ledger` awaits was answered, and
/// the next height go by that.
fn answered(ledger: &mut Ledger, second: u64) {
    let answer = says(&question(ledger), "");
    for node in [1, 2] {
        assert_eq!(answers(ledger, second, (node, &answer)), Settled::Answered);
    }
    empty(ledger, second);
}

/// What the shop of `SHOP` wrote of `names`, and whether the shard holds a timer of
/// it.
fn wrote<const N: usize>(ledger: &Ledger, names: [&str; N]) -> ([bool; N], bool) {
    let wrote = names.map(|name| kept_by(ledger, SHOP, name.as_bytes()).is_some());
    let timers = ledger.kv().timers(&SHOP.prefix(), 1).unwrap();
    (wrote, !timers.is_empty())
}

/// A shard both spaces share whose `SHOP` was to do `steps` once something came,
/// as the app's `sets` has it, and that came.
fn set(steps: &str) -> Ledger {
    let mut ledger = both();
    let shops = [SHOP, GAME].map(|tenant| install(tenant, b"one"));
    done(&mut ledger, shops.into());
    done(&mut ledger, vec![called(SHOP, "sets", steps)]);
    empty(&mut ledger, 0);
    ledger
}

#[test]
fn what_hears_of_a_timer_of_a_space_may_pay() {
    let mut ledger = set("timer|write seat, pay");
    let pays = question(&ledger);
    assert_eq!(pays.tenant(), Some(SHOP));
    assert_eq!(wrote(&ledger, ["seat"]), ([false], true));
    empty(&mut ledger, 0);
    assert_eq!(question(&ledger), pays, "it fires once");
    assert_eq!(next(&ledger), Some(30_000), "until it is given up");
    // Another timer does not wait for it.
    done(&mut ledger, vec![called(SHOP, "later", "0")]);
    empty(&mut ledger, 2);
    assert!(told(&ledger, SHOP).is_some());
    answered(&mut ledger, 2);
    assert_eq!(wrote(&ledger, ["seat"]), ([true], false));
    assert_eq!(next(&ledger), None);
}

#[test]
fn what_gets_a_message_of_a_space_may_pay_and_so_may_what_hears_the_reply() {
    let mut ledger = set("message|write got, pay|write told, tip");
    let pays = question(&ledger);
    answered(&mut ledger, 2);
    assert_eq!(wrote(&ledger, ["got", "told"]), ([true, false], true));
    let tips = question(&ledger);
    assert_ne!(pays, tips);
    empty(&mut ledger, 3);
    assert_eq!(question(&ledger), tips, "the message came once");
    answered(&mut ledger, 3);
    assert_eq!(wrote(&ledger, ["got", "told"]), ([true, true], false));
    assert_eq!(next(&ledger), None);
}

#[test]
fn what_hears_of_an_answer_of_a_space_may_ask_more() {
    let mut ledger = set("web|write seat, pay");
    answered(&mut ledger, 2);
    assert_eq!(wrote(&ledger, ["seat"]), ([false], true));
    answered(&mut ledger, 3);
    assert_eq!(wrote(&ledger, ["seat"]), ([true], false));
}

#[test]
fn a_call_that_is_not_done_goes_on_where_its_space_went() {
    let mut giver = giver();
    let rules = Shared::new(ShardId::new(2)).on(Quota::new(1_000_000, 0));
    let mut taker = holding(1, rules, WriteBatch::new());
    done(&mut giver, vec![install(SHOP, b"one")]);
    done(
        &mut giver,
        vec![called(SHOP, "sets", "message|write got|write told, tip")],
    );
    let errand = |place| Window::from(Span::only(&Errand::key(ShardId::new(1), place)));
    let begin = (Vec::new(), proof(&giver, 2, &errand(0)));
    assert_eq!(shown(&mut taker, begin), "");
    assert_eq!(super::bring(&mut taker, &giver, b"one"), "");
    assert_eq!(landed(&mut taker, &giver), "");
    empty(&mut giver, 0);
    assert_eq!(wrote(&giver, ["got", "told"]), ([true, false], true));
    let asks = called(SHOP, "steps", "pay");
    let _awaits = ran(&mut giver, 0, vec![asks]);

    let record = Span::only(&SHOP.record()).into();
    let near = (SHOP.landing(), proof(&taker, 1, &record));
    assert_eq!(landed(&mut taker, &giver), "");
    assert_eq!(shown(&mut giver, near), "", "it lets go");
    assert!((1..=4).all(|node| asked(&giver, node).is_empty()));
    assert_eq!(next(&giver), None);
    assert_eq!(landed(&mut taker, &giver), "");
    empty(&mut taker, 2);
    assert_eq!(wrote(&taker, ["got", "told"]), ([true, false], true));
    answered(&mut taker, 3);
    assert_eq!(wrote(&taker, ["got", "told"]), ([true, true], false));
}
