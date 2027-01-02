//! Tests of the apps of the spaces that share a shard.

use std::sync::Arc;

use oleaph_changes::Entry;
use oleaph_crypto::{Algorithm, Chain, Principal, SigningKey};
use oleaph_shard::{Applied, Epoch, Shard, ShardId, ShardState};
use oleaph_storage::{
    Abort, Barred, Call, Caller, Command, Curb, Deadline, Digest, Draft, Edition, Face, Finished,
    Fuel, Grants, Heap, Install, Installed, KvState, Manifest, Op, Outcome, Packed, ReadFuel,
    Recording, RequestHead, Script, SpaceId, Span, Version, Window, WriteBatch, Writers,
};

use super::{
    Awaited, Burden, Bygone, Credits, Deposit, Errand, Leaving, Move, Prices, Quota, Residence,
    Shared, Tenancy, Tenant, Till,
};
use crate::fixture::{Tick, caller, ingress, kept, vouchers};
use crate::order::{Order, SignedIngress};
use crate::replica::rules::fixture::{interpreting, proving, shop, vouched};
use crate::replica::rules::makeup::Makeup;
use crate::replica::{Grounds, Ledger, Settled};
use crate::view::Time;

mod bygone;
mod daemons;
mod history;
mod mails;
mod publishing;
mod rewriting;
mod rollouts;
mod telling;
mod timers;
mod web;

const SHOP: Tenant = Tenant::new(7);
const GAME: Tenant = Tenant::new(8);
/// A second, on a ledger's clock.
const SECOND: u64 = 1_000_000_000;
/// How long the ingress of the tests' commands lasts.
const LASTS: u64 = 60 * SECOND;
/// The fuel of a unit.
const UNIT: u64 = 100_000;

fn me() -> Principal {
    Principal::of(&caller().verifying_key())
}

fn shard(id: u64) -> Shard {
    Shard::new(SpaceId::DEFAULT, ShardId::new(id), Span::FULL, Epoch::ZERO)
}

/// Shard `id`, which holds `batch` and is one that spaces share by `rules`.
fn holding(id: u64, rules: Shared, batch: WriteBatch) -> Ledger {
    interpreting();
    let mut state = ShardState::new(shard(id), KvState::default());
    let _applied = state.apply(Version::new(1), Command::Kv(batch)).unwrap();
    Ledger::new(state).on(proving()).ruled(Arc::new(rules))
}

/// Shard 1, which `SHOP`, that the tests' client writes to, and `GAME`, that
/// another does, share on `quota`.
fn sharing(quota: Quota) -> Ledger {
    let bob = Principal::from_bytes(b"bob").unwrap();
    let opened = |batch, tenant: Tenant, writer| {
        let tenancy = Tenancy::new([writer]);
        Residence::opened(tenancy).put(tenant, batch).unwrap()
    };
    let batch = opened(WriteBatch::new(), SHOP, me());
    let batch = opened(batch, GAME, bob);
    holding(1, Shared::new(ShardId::new(2)).on(quota), batch)
}

/// Shard 1, which both share, and the tests' client writes to both.
fn both() -> Ledger {
    let opened = |batch, tenant| {
        let tenancy = Tenancy::new([me()]);
        Residence::opened(tenancy).put(tenant, batch).unwrap()
    };
    let batch = opened(opened(WriteBatch::new(), SHOP), GAME);
    let rules = Shared::new(ShardId::new(2)).on(Quota::new(1_000_000, 0));
    holding(1, rules, batch)
}

/// What became of `payloads`, each with what shows it, in the next block of
/// `ledger`, in `second` of its clock.
fn settled(ledger: &mut Ledger, second: u64, payloads: Vec<(Vec<u8>, Grounds)>) -> Vec<Settled> {
    let height = u8::try_from(ledger.height().get()).unwrap();
    let start = SECOND.saturating_mul(second);
    let expiry = start.saturating_add(LASTS);
    let nonces = height.saturating_mul(16)..;
    let orders = nonces.zip(payloads).map(|(nonce, (payload, grounds))| {
        let ingress = ingress(expiry, nonce, payload);
        let signed = SignedIngress::sign(&caller(), &kept(ledger.shard()), ingress);
        if grounds == Grounds::default() {
            Order::Command(signed).encode()
        } else {
            grounds.order(signed).unwrap().encode()
        }
    });
    let time = Time::new(start.saturating_add(height.into()));
    let block = Tick::at(time, orders.collect());
    ledger.apply(&block, &vouchers())
}

/// The same, of `commands` that need no showing.
fn ran(ledger: &mut Ledger, second: u64, commands: Vec<Command>) -> Vec<Settled> {
    let bytes = |command: Command| command.encode().unwrap().payload().to_vec();
    let payloads = commands.into_iter().map(bytes);
    let payloads = payloads.map(|payload| (payload, Grounds::default()));
    settled(ledger, second, payloads.collect())
}

/// What the sender of each is told, or nothing when its command did what it
/// was to.
fn told(settled: &[Settled]) -> Vec<Option<Abort>> {
    let aborted = |outcome| {
        if let Outcome::Aborted(abort) = outcome {
            Some(abort)
        } else {
            None
        }
    };
    settled
        .iter()
        .map(|one| match one {
            Settled::Applied(Applied::Data(outcome)) => aborted(outcome.clone()),
            Settled::Disallowed(why) => aborted(why.outcome()),
            other @ (Settled::Garbled | _) => panic!("{other:?}"),
        })
        .collect()
}

/// Has `ledger` run `commands` in a block, each of which does what it is to.
fn done(ledger: &mut Ledger, commands: Vec<Command>) {
    for (place, abort) in told(&ran(ledger, 0, commands)).into_iter().enumerate() {
        assert_eq!(abort, None, "{place}");
    }
}

/// Checks that why something was `refused` says `word`.
fn says(refused: &str, word: &str) {
    assert!(refused.contains(word), "{refused}");
}

/// Why `ledger` takes no `command`; nothing when it takes it.
fn refusal(ledger: &mut Ledger, command: Command) -> String {
    match &ran(ledger, 0, vec![command])[..] {
        [Settled::Disallowed(why)] => why.to_string(),
        [Settled::Applied(Applied::Data(outcome))] => {
            assert!(!matches!(outcome, Outcome::Aborted(_)), "{outcome:?}");
            String::new()
        }
        other => panic!("{other:?}"),
    }
}

fn within(tenant: Tenant, install: Install) -> Command {
    let command = Command::Install(install).under(&tenant.prefix());
    command.unwrap()
}

/// Installs the shop, whose body is `body`, in `tenant`.
fn install(tenant: Tenant, body: &[u8]) -> Command {
    let (app, body) = (shop(), body.to_vec());
    within(tenant, Install::App { app, body })
}

/// Calls `procedure` of the shop of `tenant` with `arg`, as no one.
fn called(tenant: Tenant, procedure: &str, arg: &str) -> Command {
    let args = vec![arg.as_bytes().to_vec()];
    let call = Call::app(shop(), procedure.as_bytes().to_vec(), Vec::new(), args);
    Command::Call(call).under(&tenant.prefix()).unwrap()
}

/// What the shop of `tenant` keeps under `key`.
fn kept_by(ledger: &Ledger, tenant: Tenant, key: &[u8]) -> Option<Vec<u8>> {
    let key = [shop().area().as_slice(), key].concat();
    ledger.kv().get(&tenant.key(&key)).unwrap().map(Into::into)
}

/// What is told of the shop of `tenant`, the newest first: what was done, with
/// which version, and by what kind of author.
fn recounted(ledger: &Ledger, tenant: Tenant) -> Vec<(String, Edition, String)> {
    let area = tenant.prefix();
    let told = ledger.apps().history(ledger.kv(), (Some(&area), &shop()));
    let entry = |entry: &Entry| {
        let by = entry.by().to_string();
        let kind = by.split(' ').next().unwrap_or_default().to_owned();
        (entry.change().to_string(), entry.version(), kind)
    };
    told.unwrap().iter().map(entry).collect()
}

/// As [`recounted`] tells that `by` had the version `body` take the step `change`.
fn entry_of(change: &str, body: &[u8], by: &str) -> (String, Edition, String) {
    let version = Edition::of(Digest::component(body));
    (change.to_owned(), version, by.to_owned())
}

fn tenancy(ledger: &Ledger, tenant: Tenant) -> Tenancy {
    Residence::tenancy(ledger.kv(), tenant).unwrap().unwrap()
}

/// The bytes `tenant` is counted to hold.
fn bytes(ledger: &Ledger, tenant: Tenant) -> u64 {
    tenancy(ledger, tenant).usage().stored().bytes()
}

/// The bytes the shard counts for all of them.
fn in_all(ledger: &Ledger) -> u64 {
    let held = ledger.kv().get(Burden::KEY).unwrap();
    Burden::read(held.as_deref(), Time::new(u64::MAX))
        .unwrap()
        .held()
}

/// What the bodies of the apps of `tenant` are made of.
fn made_of(ledger: &Ledger, tenant: Tenant) -> Makeup {
    let held = ledger.kv().get(&Installed::made_of(&tenant.prefix()));
    let held = held.unwrap();
    held.map_or_else(Makeup::default, |held| Makeup::from_bytes(&held).unwrap())
}

#[test]
fn each_space_has_apps_of_its_own() {
    let mut ledger = both();
    let commands = vec![
        install(SHOP, b"one"),
        called(SHOP, "note", "hello"),
        called(GAME, "note", "hello"),
        install(GAME, b"two"),
        called(GAME, "note", "again"),
    ];
    let ended = told(&ran(&mut ledger, 0, commands));
    assert_eq!(ended, [None, None, Some(Abort::Uninstalled), None, None]);
    let said = |tenant| kept_by(&ledger, tenant, b"said");
    assert_eq!(said(SHOP), Some(b"hello".to_vec()));
    assert_eq!(said(GAME), Some(b"again".to_vec()));
    assert_eq!(ledger.kv().apps().count(), 0, "none is the shard's");
}

#[test]
fn whoever_likes_calls_an_app_that_a_writer_alone_installs() {
    let mut ledger = sharing(Quota::DEFAULT);
    says(
        &refusal(&mut ledger, install(GAME, b"one")),
        "may not write to t8",
    );
    assert_eq!(refusal(&mut ledger, install(SHOP, b"one")), "");
    // It takes no one's word for who calls.
    let args = vec![b"0".to_vec()];
    let call = Call::app(shop(), b"tells".to_vec(), Vec::new(), args);
    let bob = Principal::from_bytes(b"bob").unwrap();
    let by = |caller| {
        let call = call.clone().by(Caller::Principal(caller));
        Command::Call(call).under(&SHOP.prefix()).unwrap()
    };
    done(&mut ledger, vec![by(me())]);
    says(&refusal(&mut ledger, by(bob)), "by its sender");
    let absent = Tenant::new(9);
    says(
        &refusal(&mut ledger, called(absent, "tells", "0")),
        "t9 is not on the shard",
    );
}

//= docs/shared-shards.md#run-apps
//# A signed call that may write runs once, however often the request is sent.
#[test]
fn a_signed_request_is_to_the_space_by_its_name() {
    let opened = Residence::opened(Tenancy::new([me()]));
    let batch = opened.put(SHOP, WriteBatch::new()).unwrap();
    let batch = batch.put(SHOP.name(), "games");
    let rules = Shared::new(ShardId::new(2)).on(Quota::new(1_000_000, 0));
    let mut ledger = holding(1, rules, batch);
    done(&mut ledger, vec![install(SHOP, b"one")]);
    let by_bob = |space: &str| {
        let key = SigningKey::from_seed(Algorithm::MlDsa65, [5; 32]);
        let target = format!("/{space}/shop/note?arg=a");
        let head = RequestHead::new(
            ("POST", "node", &target),
            Vec::new(),
            Deadline::from_millis(60_000),
        );
        let request = head.sign(b"", Chain::direct(key.verifying_key()), &key);
        let asked = (space, &shop().into());
        let call = oleaph_web::proven(request.unwrap(), b"", asked, Face::Procedures).unwrap();
        Command::Call(call).under(&SHOP.prefix()).unwrap()
    };
    assert_eq!(told(&ran(&mut ledger, 0, vec![by_bob("games")])), [None]);
    let count = |shard: &Ledger| kept_by(shard, SHOP, b"count").map(|notes| notes.len());
    assert_eq!(count(&ledger), Some(1), "it ran");
    assert_eq!(told(&ran(&mut ledger, 0, vec![by_bob("games")])), [None]);
    assert_eq!(count(&ledger), Some(1), "once, whoever hands it over again");
    says(&refusal(&mut ledger, by_bob("chess")), "another call");
    let unnamed = &mut both();
    done(unnamed, vec![install(SHOP, b"one")]);
    says(&refusal(unnamed, by_bob("games")), "no name to sign for");
}

#[test]
fn a_call_reaches_no_other_space() {
    let shared = vec![GAME.key(b"a")];
    let call = Call::app(shop(), b"tells".to_vec(), Vec::new(), Vec::new());
    let own = Command::Call(call.clone()).under(&SHOP.prefix());
    assert_eq!(Tenant::of(&own.unwrap()), Some(SHOP));
    assert_eq!(
        Tenant::of(&Command::Call(call.clone())),
        None,
        "the shard's"
    );
    // One that was put together by hand.
    let Some(Command::Call(whole)) = Command::Call(call).under(&SHOP.prefix()) else {
        panic!("a call");
    };
    let forged = Command::Call(whole.with_shared(shared));
    assert_eq!(Tenant::of(&forged), None);
}

#[test]
fn only_an_app_changes_what_it_keeps() {
    let mut ledger = both();
    done(&mut ledger, vec![install(SHOP, b"one")]);
    let own = SHOP.key(b"app/shop/said");
    let put = |key: &[u8]| Command::Kv(WriteBatch::new().put(key, "v"));
    let mut draft = Draft::new(Version::ZERO);
    draft.put(own.clone(), "v");
    let Finished::Writes(txn) = draft.finish() else {
        panic!("it writes");
    };
    let script = |op| Command::Script(Script::new().then(op));
    let kept = [
        put(&own),
        put(&SHOP.key(b"app.")),
        put(&SHOP.key(b"app.parts")),
        put(&SHOP.key(b"app.rollouts")),
        put(&SHOP.key(b"app/shop.")),
        Command::Txn(txn),
        script(Op::Take { key: own.clone() }),
        script(Op::Clear {
            members: oleaph_storage::Members::new(own.clone()),
        }),
    ];
    for command in kept {
        let refused = refusal(&mut ledger, command.clone());
        assert!(refused.contains("only the calls"), "{command:?} {refused}");
    }
    let free = [
        put(&SHOP.key(b"app/other/said")),
        put(&SHOP.key(b"apple")),
        put(&GAME.key(b"app/shop/said")),
        script(Op::Get { key: own }),
    ];
    for command in free {
        assert_eq!(refusal(&mut ledger, command.clone()), "", "{command:?}");
    }
}

#[test]
fn a_space_changes_of_its_apps_what_keeps_to_itself() {
    let mut ledger = both();
    let app = shop;
    let fuel = Installed::FUEL.get();
    let refused = [
        Install::Fuel(Fuel::new(fuel + 1)),
        Install::ReadFuel(ReadFuel::MOST),
        Install::Heap(Heap::MOST),
        Install::Writers(Writers::Apps),
        Install::Grants {
            app: app(),
            grants: Grants::NONE,
        },
        Install::Curb {
            app: app(),
            curb: Curb::Full,
        },
        Install::Rewriting(app()),
        Install::Dismissal([1; 16]),
        Install::Approval {
            app: app(),
            digest: Digest::component(b"one"),
            turn: 0,
        },
        Install::Recording(Recording::Changes),
    ];
    for install in refused {
        let why = refusal(&mut ledger, within(SHOP, install.clone()));
        assert!(!why.is_empty(), "{install:?}");
    }
    assert_eq!(refusal(&mut ledger, install(SHOP, b"one")), "");
    for most in [
        Install::Fuel(Fuel::new(fuel)),
        Install::ReadFuel(ReadFuel::DEFAULT),
        Install::Heap(Heap::DEFAULT),
        Install::Destinations("example.com".parse().unwrap()),
        Install::Format {
            app: app(),
            with: Digest::component(b"one"),
        },
    ] {
        assert_eq!(refusal(&mut ledger, within(SHOP, most)), "");
    }
    let set = ledger.kv().installed(&SHOP.prefix()).unwrap();
    assert_eq!(set.allowance().fuel(), Installed::FUEL);
}

#[test]
fn what_calls_burn_counts_for_their_space_and_is_made_up_for() {
    let mut ledger = sharing(Quota::new(10, 5));
    let spent = Some(Abort::from(Barred::Spent));
    done(&mut ledger, vec![install(SHOP, b"one")]);
    let burns = |units: u64| called(SHOP, "tells", &(units * UNIT).to_string());
    let used = |of: &Ledger| tenancy(of, SHOP).usage().total();
    assert_eq!(used(&ledger), 1, "a small body takes little");
    // A unit for the call, and those it burns: past its share and what is for
    // all, it owes them its next shares.
    let ended = ran(&mut ledger, 0, vec![burns(40), burns(0)]);
    assert_eq!(told(&ended), [None, spent.clone()]);
    assert_eq!(used(&ledger), 1 + 1 + 40);
    let next = told(&ran(&mut ledger, 1, vec![burns(0)]));
    assert_eq!(next, [None], "of what is for all");

    let mut lone = sharing(Quota::new(10, 0));
    done(&mut lone, vec![install(SHOP, b"one"), burns(30)]);
    for (second, wanted) in [(1, spent.clone()), (2, spent), (3, None)] {
        let then = told(&ran(&mut lone, second, vec![burns(0)]));
        assert_eq!(then, [wanted], "{second}");
    }
}

#[test]
fn what_calls_burn_is_paid_for() {
    let rules = Shared::new(ShardId::new(2)).on(Quota::new(1_000_000, 0));
    let rules = rules.paid_at(Till::new(me(), Prices::new(1, 0, 1)));
    let opened = Residence::opened(Tenancy::new([me()]));
    let mut ledger = holding(1, rules, opened.put(SHOP, WriteBatch::new()).unwrap());
    let paid = Deposit::new(SHOP, Credits::new(20)).to_bytes();
    let _paid = settled(&mut ledger, 0, vec![(paid, Grounds::default())]);
    let burns = called(SHOP, "tells", &(30 * UNIT).to_string());
    let commands = vec![install(SHOP, b"one"), burns.clone(), burns];
    let ended = told(&ran(&mut ledger, 0, commands));
    assert_eq!(ended, [None, None, Some(Barred::Unpaid.into())]);
    let account = tenancy(&ledger, SHOP).account();
    assert_eq!(account.cost(), Credits::new(1 + 1 + 30));
}

#[test]
fn the_calls_of_one_space_leave_the_others_most_of_a_height() {
    let mut ledger = both();
    let most = called(SHOP, "tells", &(Installed::FUEL.get() - 1).to_string());
    let commands = vec![
        install(SHOP, b"one"),
        install(GAME, b"one"),
        most.clone(),
        most.clone(),
        install(SHOP, b"two"),
        called(GAME, "tells", "0"),
    ];
    let ended = told(&ran(&mut ledger, 0, commands));
    let crowded = Some(Abort::Crowded);
    assert_eq!(ended, [None, None, None, crowded.clone(), crowded, None]);
    assert_eq!(told(&ran(&mut ledger, 0, vec![most])), [None], "the next");
}

#[test]
fn a_body_stays_for_as_long_as_an_app_of_any_space_is_of_it() {
    let mut ledger = both();
    let body = vec![b'x'; 5000];
    let part = Manifest::of(&body).0.parts()[0];
    let removal = |tenant| within(tenant, Install::Removal(shop()));
    done(&mut ledger, vec![install(SHOP, &body)]);
    let (alone, all) = (bytes(&ledger, SHOP), in_all(&ledger));
    assert!(alone > 5000, "the whole body counts: {alone}");
    assert_eq!(all, alone);
    done(&mut ledger, vec![install(GAME, &body)]);
    assert_eq!(bytes(&ledger, GAME), alone, "for each");
    assert_eq!(in_all(&ledger), 2 * alone);
    assert_eq!(made_of(&ledger, GAME).bytes(), 5000);

    done(&mut ledger, vec![removal(SHOP)]);
    assert!(ledger.part(part).is_some(), "the other has it");
    assert!(bytes(&ledger, SHOP) < 1000);
    assert!(made_of(&ledger, SHOP).is_empty());
    done(&mut ledger, vec![removal(GAME)]);
    assert!(ledger.part(part).is_none());
    assert_eq!(in_all(&ledger), 2 * bytes(&ledger, SHOP));
}

#[test]
fn an_app_that_is_not_taken_leaves_no_body() {
    let mut ledger = both();
    let mark = SHOP.key(b"nothing");
    let trial = Install::Trial {
        app: "other".parse().unwrap(),
        body: b"never".to_vec(),
    };
    let ended = told(&ran(&mut ledger, 0, vec![within(SHOP, trial)]));
    assert!(ended[0].is_some(), "there is no such app");
    let part = Manifest::of(b"never").0.parts()[0];
    assert!(ledger.part(part).is_none());
    assert_eq!(ledger.kv().get(&mark).unwrap(), None);
}

#[test]
fn a_space_that_fills_up_may_still_remove_an_app() {
    let mut ledger = both().ruled(Arc::new(
        Shared::new(ShardId::new(2)).on(Quota::new(1_000_000, 0).holding(4000)),
    ));
    done(&mut ledger, vec![install(SHOP, &[b'x'; 5000])]);
    let commands = vec![
        called(SHOP, "tells", "0"),
        within(SHOP, Install::Removal(shop())),
    ];
    let ended = told(&ran(&mut ledger, 0, commands));
    assert_eq!(ended, [Some(Barred::Full.into()), None]);
    done(&mut ledger, vec![install(SHOP, b"one")]);
}

/// The move of `SHOP` from shard 2 to shard 1.
const NUMBER: u64 = 3;

/// Shard 2, which gives errands and which `SHOP` is about to leave.
fn giver() -> Ledger {
    let from = Move::new(NUMBER, ShardId::new(2));
    leaving_by(&Errand::Expect(SHOP, from))
}

/// The same, whose first errand for shard 1 is `first`.
fn leaving_by(first: &Errand) -> Ledger {
    let to = Move::new(NUMBER, ShardId::new(1));
    let mut expect = Vec::new();
    first.encode(&mut expect).unwrap();
    let mut erase = Vec::new();
    Errand::Erase(SHOP).encode(&mut erase).unwrap();
    let leaving = Residence::Leaving(Leaving::new(to), Tenancy::new([me()]));
    let batch = WriteBatch::new()
        .put(SHOP.fence(), Vec::new())
        .put(Errand::key(ShardId::new(1), 0), expect)
        .put(Errand::key(ShardId::new(1), 1), erase);
    let rules = Shared::new(ShardId::new(2)).on(Quota::new(1_000_000, 0));
    holding(2, rules, leaving.put(SHOP, batch).unwrap())
}

/// What `ledger`, shard `id`, proves of `window`.
fn proof(ledger: &Ledger, id: u64, window: &Window) -> Grounds {
    let proof = ledger.prove_keys_at(window, ledger.kv().version()).unwrap();
    Grounds::new(vec![vouched(ledger, id, proof)]).unwrap()
}

fn awaited(taker: &Ledger) -> Option<Awaited> {
    match Residence::of(taker.kv(), SHOP).unwrap() {
        Some(Residence::Awaited(awaited)) => Some(awaited),
        _ => None,
    }
}

/// Why shard `taker` did not take the next chunk of `SHOP` from `giver`.
fn landed(taker: &mut Ledger, giver: &Ledger) -> String {
    let window = awaited(taker).unwrap().chunk(SHOP).unwrap();
    shown(taker, (SHOP.landing(), proof(giver, 2, &window)))
}

/// Why `ledger` did not take `one`; nothing when it did.
fn shown(ledger: &mut Ledger, one: (Vec<u8>, Grounds)) -> String {
    match &settled(ledger, 0, vec![one])[..] {
        [Settled::Applied(_)] => String::new(),
        [Settled::Disallowed(why)] => why.to_string(),
        other => panic!("{other:?}"),
    }
}

/// Brings `part`, of the shop, to `taker` with what `giver` proves of it.
fn bring(taker: &mut Ledger, giver: &Ledger, part: &[u8]) -> String {
    let command = within(SHOP, Install::Part(Packed::plain(part)));
    let payload = command.encode().unwrap().payload().to_vec();
    let key = Installed::made_of(&SHOP.prefix());
    shown(taker, (payload, proof(giver, 2, &Span::only(&key).into())))
}

#[test]
fn a_space_takes_its_apps_along_and_an_erased_one_leaves_none() {
    let mut giver = giver();
    let rules = Shared::new(ShardId::new(2)).on(Quota::new(1_000_000, 0));
    let mut taker = holding(1, rules, WriteBatch::new());
    let body = vec![b'x'; 5000];
    let commands = vec![install(SHOP, &body), called(SHOP, "note", "a")];
    assert_eq!(told(&ran(&mut giver, 0, commands)), [None, None]);
    let errand = |place| {
        let key = Errand::key(ShardId::new(1), place);
        Window::from(Span::only(&key))
    };
    let begin = (Vec::new(), proof(&giver, 2, &errand(0)));
    assert_eq!(shown(&mut taker, begin), "");

    says(&landed(&mut taker, &giver), "no part");
    says(
        &bring(&mut taker, &giver, b"another's"),
        "no proof shows it is of t7",
    );
    assert_eq!(bring(&mut taker, &giver, &body), "");
    assert_eq!(landed(&mut taker, &giver), "");
    assert!(awaited(&taker).unwrap().is_copied(SHOP));

    // Another version, while it is on its way.
    assert_eq!(
        told(&ran(&mut giver, 0, vec![install(SHOP, b"two")])),
        [None]
    );
    says(&landed(&mut taker, &giver), "no part");
    assert_eq!(bring(&mut taker, &giver, b"two"), "");
    assert_eq!(landed(&mut taker, &giver), "");

    let record = Span::only(&SHOP.record()).into();
    let near = (SHOP.landing(), proof(&taker, 1, &record));
    assert_eq!(shown(&mut giver, near), "", "it lets go");
    assert_eq!(landed(&mut taker, &giver), "");
    assert_eq!(awaited(&taker), None, "it is there");
    says(&bring(&mut taker, &giver, b"two"), "no space on its way");

    assert_eq!(made_of(&taker, SHOP), made_of(&giver, SHOP));
    assert_eq!(in_all(&taker), bytes(&taker, SHOP));
    let ended = told(&ran(&mut taker, 0, vec![called(SHOP, "note", "b")]));
    assert_eq!(ended, [None]);
    let count = kept_by(&taker, SHOP, b"count");
    assert_eq!(count.map(|count| count.len()), Some(2), "it goes on");
    let two = Manifest::of(b"two").0.parts()[0];
    assert!(taker.part(two).is_some());

    let erase = (Vec::new(), proof(&giver, 2, &errand(1)));
    assert_eq!(shown(&mut taker, erase), "");
    assert!(taker.part(two).is_none());
    assert_eq!(in_all(&taker), 0);
}

#[test]
fn a_ledger_taken_from_the_others_has_the_apps_of_its_spaces() {
    let mut ledger = both();
    let body = [b'y'; 3000];
    let commands = vec![install(SHOP, &body), install(GAME, &body)];
    assert_eq!(told(&ran(&mut ledger, 0, commands)), [None, None]);
    let digest = Digest::component(&body);
    let bodies = made_of(&ledger, GAME);
    assert!(bodies.manifests().any(|made| made.body() == digest));
    let app = shop();
    let kept = ledger.kv().installed(&GAME.prefix()).unwrap();
    assert!(kept.apps().any(|(name, _)| *name == app));
}
