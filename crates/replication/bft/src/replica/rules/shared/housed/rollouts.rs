//! Tests of the new versions of the apps of the spaces that share a shard, on
//! their way to everybody.

use oleaph_consensus::NodeId;
use oleaph_crypto::{Callers, Principal};
use oleaph_jobs::Right;
use oleaph_rollout::{Phase, Rollout};
use oleaph_shard::ShardId;
use oleaph_storage::{
    Command, Debut, Digest, Editions, Install, Installed, Manifest, Packed, Span, Steer, WriteBatch,
};

use super::publishing::Own;
use super::{
    Errand, GAME, Ledger, Quota, SECOND, SHOP, Settled, Shared, Tenant, Tick, Time, both, bring,
    bytes, caller, done, entry_of, giver, holding, in_all, install, landed, proof, ran, recounted,
    refusal, says, shop, shown, told, within,
};
use crate::committee::Endorsement;
use crate::fixture::{DOMAIN, key, vouchers};
use crate::order::Order;
use crate::replica::rules::apps::{Apps, housed};
use crate::replica::rules::fixture::{ANEW, installed};
use crate::replica::rules::shared::timetable;
use crate::replica::{Finding, Report, Step};

const LIVE: &[u8] = b"one";
const NEXT: &[u8] = b"two";

/// Has `ledger` keep the version `body` of the shop of `tenant` to try.
fn tries(tenant: Tenant, body: &[u8]) -> Vec<Command> {
    let assembly = Install::Assembly {
        app: shop(),
        debut: Debut::Trial,
        manifest: Manifest::of(body).0,
    };
    let part = Install::Part(Packed::plain(body));
    vec![within(tenant, part), within(tenant, assembly)]
}

fn steer(tenant: Tenant, steer: Steer) -> Command {
    let app = shop();
    within(tenant, Install::Steer { app, steer })
}

/// `body` sets out, 5% for 10 seconds and 50% for 20.
fn begin(tenant: Tenant, body: &[u8]) -> Command {
    let begin = Steer::Begin {
        turn: 1,
        digest: Digest::component(body),
        base: Digest::component(LIVE),
        plan: "5% 10s, 50% 20s".parse().unwrap(),
    };
    steer(tenant, begin)
}

/// A shard whose spaces both have `LIVE`, and `body` on its way in `SHOP`.
fn underway(body: &[u8]) -> Ledger {
    let mut ledger = both();
    sets_out(&mut ledger, body);
    ledger
}

fn sets_out(ledger: &mut Ledger, body: &[u8]) {
    done(ledger, vec![install(SHOP, LIVE)]);
    done(ledger, tries(SHOP, body));
    assert_eq!(refusal(ledger, begin(SHOP, body)), "");
}

/// What becomes on `ledger`, in `second`, of the word of `member` that it finds
/// `finding` of the version on its way in `tenant`.
fn reports(
    ledger: &mut Ledger,
    second: u64,
    (tenant, member): (Tenant, u64),
    finding: Finding,
) -> Settled {
    let report = Report::new(shop(), 1, finding).of(Some(tenant)).encode();
    let signature = key(member).sign(&Report::statement(&report, DOMAIN));
    let by = Endorsement::new(NodeId::new(member), signature);
    let start = SECOND.saturating_mul(second);
    let time = Time::new(start.saturating_add(ledger.height().get()));
    let tick = Tick::at(time, vec![Order::Report(report, by).encode()]);
    ledger.apply(&tick, &vouchers()).remove(0)
}

/// Members 1 and 2 report `finding` of the version of `SHOP`.
fn agree(ledger: &mut Ledger, second: u64, finding: Finding) {
    for member in [1, 2] {
        let settled = reports(ledger, second, (SHOP, member), finding);
        assert_eq!(settled, Settled::Reported);
    }
}

fn refused(settled: &Settled, word: &str) {
    let Settled::Disallowed(why) = settled else {
        panic!("{settled:?}");
    };
    says(&why.to_string(), word);
}

fn rollout(ledger: &Ledger, tenant: Tenant) -> Option<Rollout> {
    let rollouts = housed::of(ledger.kv(), &tenant.prefix()).unwrap();
    rollouts.of(&shop()).cloned()
}

fn phase(ledger: &Ledger) -> Phase {
    rollout(ledger, SHOP).unwrap().phase().clone()
}

/// The step that the version is at, from 0.
fn step(ledger: &Ledger) -> Option<u8> {
    match phase(ledger) {
        Phase::Underway(underway) => Some(underway.nth()),
        Phase::Through | Phase::Stopped => None,
    }
}

fn editions(ledger: &Ledger, tenant: Tenant) -> Editions {
    let installed = ledger.kv().installed(&tenant.prefix()).unwrap();
    let mut apps = installed.apps();
    apps.find(|(app, _)| **app == shop()).unwrap().1.clone()
}

/// The spaces whose versions the members of `ledger` are to look at.
fn rolling(ledger: &Ledger) -> Vec<Tenant> {
    timetable::rolling(ledger.kv()).unwrap()
}

//= docs/shared-shards.md#run-apps
//# its shard has it go on or back by itself, as in a shard of its own.
#[test]
fn a_version_goes_on_by_itself_in_its_space_alone() {
    let mut ledger = both();
    done(&mut ledger, vec![install(GAME, LIVE)]);
    assert_eq!(rolling(&ledger), []);
    sets_out(&mut ledger, NEXT);
    assert_eq!((step(&ledger), rolling(&ledger)), (Some(0), vec![SHOP]));
    let share = |of: &Ledger| editions(of, SHOP).candidate().unwrap().cohort().share();
    assert_eq!(share(&ledger), "5%".parse().unwrap());

    let onward = Finding::Onward(0);
    refused(&reports(&mut ledger, 9, (SHOP, 1), onward), "not over yet");
    assert_eq!(
        reports(&mut ledger, 11, (SHOP, 1), onward),
        Settled::Reported
    );
    assert_eq!(step(&ledger), Some(0), "one alone may lie");
    refused(&reports(&mut ledger, 11, (SHOP, 1), onward), "already");
    refused(
        &reports(&mut ledger, 11, (GAME, 2), onward),
        "on its way no more",
    );
    assert_eq!(
        reports(&mut ledger, 11, (SHOP, 2), onward),
        Settled::Reported
    );
    assert_eq!(step(&ledger), Some(1));
    assert_eq!(share(&ledger), "50%".parse().unwrap());
    refused(&reports(&mut ledger, 11, (SHOP, 3), onward), "another step");

    agree(&mut ledger, 32, Finding::Onward(1));
    assert_eq!(phase(&ledger), Phase::Through);
    let had = editions(&ledger, SHOP);
    assert_eq!(
        (had.live(), had.candidate()),
        (Digest::component(NEXT), None)
    );
    assert_eq!(rolling(&ledger), [SHOP], "until they say it is everywhere");
    agree(&mut ledger, 32, Finding::Everywhere);
    assert_eq!(rolling(&ledger), []);
    let told = [
        entry_of("100%", NEXT, "committee"),
        entry_of("50%", NEXT, "committee"),
        entry_of("5%", NEXT, "controller"),
        entry_of("tried", NEXT, "controller"),
        entry_of("live", LIVE, "controller"),
    ];
    assert_eq!(recounted(&ledger, SHOP), told);
    assert_eq!(rollout(&ledger, GAME), None);
    assert_eq!(editions(&ledger, GAME).live(), Digest::component(LIVE));
}

#[test]
fn a_version_that_fails_goes_back_in_its_space() {
    let mut ledger = underway(NEXT);
    agree(&mut ledger, 0, Finding::Failing);
    assert_eq!((phase(&ledger), rolling(&ledger)), (Phase::Stopped, vec![]));
    let had = editions(&ledger, SHOP);
    assert_eq!(
        (had.live(), had.candidate()),
        (Digest::component(LIVE), None)
    );
    assert_eq!(had.tried().first(), Some(&Digest::component(NEXT)));
    let told = recounted(&ledger, SHOP);
    assert_eq!(told.first(), Some(&entry_of("stopped", NEXT, "committee")));
}

#[test]
fn an_app_goes_on_to_the_format_of_a_version_that_everybody_has() {
    let mut ledger = underway(ANEW);
    let next = |nth| steer(SHOP, Steer::Next { turn: 1, nth });
    done(&mut ledger, vec![next(0), next(1)]);
    let writes = |of: &Ledger| editions(of, SHOP).writing().format().get();
    assert_eq!((phase(&ledger), writes(&ledger)), (Phase::Through, 1));
    agree(&mut ledger, 1, Finding::Everywhere);
    assert_eq!(writes(&ledger), 2);
}

#[test]
fn a_version_that_is_held_waits_for_its_controller() {
    let mut ledger = underway(NEXT);
    done(&mut ledger, vec![steer(SHOP, Steer::Hold(1))]);
    let onward = Finding::Onward(0);
    refused(&reports(&mut ledger, 20, (SHOP, 1), onward), "not over yet");
    let resume = ran(&mut ledger, 20, vec![steer(SHOP, Steer::Resume(1))]);
    assert_eq!(told(&resume), [None]);
    agree(&mut ledger, 40, onward);
    assert_eq!(step(&ledger), Some(1));
}

#[test]
fn a_controller_steers_the_versions_of_its_own_space() {
    let mut ledger = underway(NEXT);
    let of_none = refusal(&mut ledger, steer(GAME, Steer::Stop(1)));
    says(&of_none, "no app shop is installed");
    let again = refusal(&mut ledger, begin(SHOP, NEXT));
    says(&again, "had a version of that turn");
    // One that a controller chose for everybody ends what was on its way.
    let (app, digest) = (shop(), Digest::component(NEXT));
    done(
        &mut ledger,
        vec![within(SHOP, Install::Switch { app, digest })],
    );
    assert_eq!((phase(&ledger), rolling(&ledger)), (Phase::Stopped, vec![]));
    done(&mut ledger, vec![within(SHOP, Install::Removal(shop()))]);
    let kept = ledger.kv().get(&Installed::rollouts(&SHOP.prefix()));
    assert_eq!(kept.unwrap(), None, "nor is anything left of it");
}

#[test]
fn what_did_not_apply_steers_nothing() {
    let mut ledger = both();
    done(&mut ledger, vec![install(SHOP, LIVE)]);
    done(&mut ledger, tries(SHOP, NEXT));
    // All of a block is judged on its own, so that one refused leaves nothing
    // for the next.
    let commands = vec![
        begin(SHOP, b"unknown"),
        steer(SHOP, Steer::Stop(1)),
        install(SHOP, b"three"),
    ];
    let ended = ran(&mut ledger, 0, commands);
    refused(&ended[0], "keeps no such version");
    refused(&ended[1], "on its way no more");
    assert_eq!(rollout(&ledger, SHOP), None);
}

#[test]
fn a_report_is_of_a_space_that_the_shard_has() {
    let mut ledger = underway(NEXT);
    let absent = reports(&mut ledger, 0, (Tenant::new(9), 1), Finding::Failing);
    refused(&absent, "t9 is not on the shard");
    let mut alone = installed();
    let own = reports(&mut alone, 0, (SHOP, 1), Finding::Failing);
    refused(&own, "spaces do not share the shard");
}

//= docs/shared-shards.md#run-apps
//# How far it is moves with the
//# space, and counts as stored.
#[test]
fn a_version_goes_on_where_its_space_moves() {
    let mut giver = giver();
    let rules = Shared::new(ShardId::new(2)).on(Quota::new(1_000_000, 0));
    let mut taker = holding(1, rules, WriteBatch::new());
    sets_out(&mut giver, NEXT);
    let before = reports(&mut giver, 0, (SHOP, 1), Finding::Failing);
    assert_eq!(before, Settled::Reported);
    let errand = Span::only(&Errand::key(ShardId::new(1), 0));
    let begin = (Vec::new(), proof(&giver, 2, &errand.into()));
    assert_eq!(shown(&mut taker, begin), "");
    assert_eq!(bring(&mut taker, &giver, LIVE), "");
    assert_eq!(bring(&mut taker, &giver, NEXT), "");
    assert_eq!(landed(&mut taker, &giver), "");
    assert_eq!(rolling(&taker), [], "it is not there yet");
    let record = Span::only(&SHOP.record()).into();
    let near = (SHOP.landing(), proof(&taker, 1, &record));
    assert_eq!(shown(&mut giver, near), "", "it lets go");
    assert_eq!(rolling(&giver), []);
    assert_eq!(landed(&mut taker, &giver), "");
    assert_eq!((step(&taker), rolling(&taker)), (Some(0), vec![SHOP]));
    let of = |ledger: &Ledger| housed::of(ledger.kv(), &SHOP.prefix()).unwrap();
    assert_eq!(of(&taker), of(&giver));
    let second = reports(&mut taker, 0, (SHOP, 2), Finding::Failing);
    assert_eq!(second, Settled::Reported);
    assert_eq!(phase(&taker), Phase::Stopped, "they count together");
    assert_eq!(rolling(&taker), []);
}

//= docs/shared-shards.md#run-apps
//# How far it is moves with the
//# space, and counts as stored.
#[test]
fn what_is_kept_of_a_version_counts_for_its_space() {
    let mut ledger = underway(NEXT);
    let kept = |of: &Ledger| {
        let held = of.kv().get(&Installed::rollouts(&SHOP.prefix()));
        u64::try_from(held.unwrap().unwrap().len()).unwrap()
    };
    let before = (bytes(&ledger, SHOP), in_all(&ledger), kept(&ledger));
    // Nobody but the member wrote anything at that height.
    let heard = reports(&mut ledger, 0, (SHOP, 1), Finding::Failing);
    assert_eq!(heard, Settled::Reported);
    let more = kept(&ledger).checked_sub(before.2).unwrap();
    assert!(more > 0);
    let after = (bytes(&ledger, SHOP), in_all(&ledger));
    assert_eq!(after, (before.0 + more, before.1 + more));
}

#[test]
fn what_a_command_that_was_not_applied_was_to_keep_is_forgotten() {
    let ledger = underway(NEXT);
    let sender = Principal::of(&caller().verifying_key());
    let now = Time::new(SECOND);
    let by = (sender, Callers::AnyAlgorithm, now);
    let kept = |taken: &dyn Fn(&mut Apps, Command)| {
        let mut apps = ledger.apps().clone();
        let stop = steer(SHOP, Steer::Stop(1));
        let stopped = apps.read(ledger.kv(), stop, by);
        assert!(stopped.is_ok(), "{stopped:?}");
        let part = within(SHOP, Install::Part(Packed::plain(b"three")));
        taken(&mut apps, part);
        let kept = apps.installed_in(ledger.kv(), (SHOP, None)).unwrap();
        kept.0.len()
    };
    assert_eq!(kept(&|_, _| {}), 2, "how far it is, and what is told");
    let of_a_job = kept(&|apps, part| {
        let step = Own::new().steps((Right::Live, 1), b"three", Step::Version);
        let taken = apps.take_in((part, &step), now);
        assert!(taken.is_ok(), "{taken:?}");
    });
    assert_eq!(of_a_job, 0);
    let on_its_way = kept(&|apps, part| {
        let landed = apps.landed(ledger.kv(), part, by);
        assert!(landed.is_ok(), "{landed:?}");
    });
    assert_eq!(on_its_way, 0);
}
