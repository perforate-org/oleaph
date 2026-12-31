//! Tests of the publishers of the apps of the spaces that share a shard, who
//! have no key of one that writes there.

use oleaph_consensus::NodeId;
use oleaph_crypto::{Algorithm, ResistantKey, SigningKey};
use oleaph_jobs::{
    Grant, Issuer, Machine, Publisher, PublisherId, Reach, Right, Service, Trigger, Work,
};
use oleaph_shard::ShardId;
use oleaph_storage::{Command, Digest, Install, Manifest, Packed, Span, WriteBatch};

use super::{
    Awaited, Errand, GAME, Ledger, Quota, SECOND, SHOP, Settled, Shared, Tenant, Tick, Time,
    awaited, both, bring, done, entry_of, giver, holding, install, landed, proof, ran, recounted,
    refusal, says, shop, shown, tenancy, told, within,
};
use crate::committee::Endorsement;
use crate::fixture::{DOMAIN, committee, key, vouchers};
use crate::order::Order;
use crate::replica::rules::fixture::installed;
use crate::replica::rules::fixture::jobs::{START, ask, jobs, main, modulus, service_key, token};
use crate::replica::rules::roster::Roster;
use crate::replica::{Arrival, Commission, Consignment, Sighting, Step};

const CI: PublisherId = PublisherId::new([1; 16]);
const BOX: PublisherId = PublisherId::new([2; 16]);

/// A machine with a key of its own.
pub(super) struct Own {
    machine: Machine,
    key: ResistantKey,
}

impl Own {
    pub(super) fn new() -> Self {
        let secret = SigningKey::from_seed(Algorithm::MlDsa65Ed25519, [3; 32]);
        let key = ResistantKey::new(secret.verifying_key()).unwrap();
        let code = Trigger::Branch("main".to_owned());
        let work = Work::new("ours".to_owned(), code, "a".to_owned()).unwrap();
        let machine = Machine::new(secret, work).unwrap();
        Self { machine, key }
    }

    fn publisher(&self, reach: Reach) -> Publisher {
        Publisher::machine(self.machine.principal(), reach)
    }

    /// `step` in putting the version `body` with `right`, after `turn` changes.
    pub(super) fn steps(
        &self,
        (right, turn): (Right, u64),
        body: &[u8],
        step: Step,
    ) -> Consignment {
        let ask = ask(BOX, (right, turn), body);
        let token = self.machine.token(&ask, [1; 16], START);
        let manifest = Manifest::of(body).0;
        Consignment::new(
            Commission::new(token, Some(self.key.clone()), ask, manifest),
            step,
        )
    }

    /// Brings all of the version `body`, and has it put in place: what became
    /// of that.
    fn puts(&self, ledger: &mut Ledger, asked: (Right, u64), body: &[u8]) -> Settled {
        for part in Manifest::of(body).1 {
            let part = Step::Part(Packed::plain(part));
            let settled = brings(ledger, SHOP, self.steps(asked, body, part));
            assert_eq!(settled, Settled::Delivered);
        }
        brings(ledger, SHOP, self.steps(asked, body, Step::Version))
    }
}

fn enrolment(id: PublisherId, publisher: &Publisher) -> Install {
    Install::Enrolment {
        app: shop(),
        publisher: *id.as_bytes(),
        bucket: None,
        line: publisher.to_string().into(),
    }
}

/// Has `ledger` run `commands` when the tokens hold, each of which does what it
/// is to.
fn does(ledger: &mut Ledger, commands: Vec<Command>) {
    for (place, abort) in told(&ran(ledger, START, commands)).into_iter().enumerate() {
        assert_eq!(abort, None, "{place}");
    }
}

/// What becomes of `order` alone on `ledger` when the tokens hold.
fn settles(ledger: &mut Ledger, order: &Order) -> Settled {
    settles_at(ledger, START, order)
}

/// The same in `second`.
fn settles_at(ledger: &mut Ledger, second: u64, order: &Order) -> Settled {
    let now = Time::new(SECOND.saturating_mul(second));
    let tick = Tick::at(now, vec![order.encode()]);
    ledger.apply(&tick, &vouchers()).remove(0)
}

/// What becomes of `consignment` for `tenant`.
fn brings(ledger: &mut Ledger, tenant: Tenant, consignment: Consignment) -> Settled {
    brings_at(ledger, (tenant, START), consignment)
}

/// The same in `second`.
fn brings_at(
    ledger: &mut Ledger,
    (tenant, second): (Tenant, u64),
    consignment: Consignment,
) -> Settled {
    let arrival = Arrival::Of(tenant, Box::new(consignment));
    let bytes = arrival.encode().unwrap();
    assert_eq!(Arrival::decode(&bytes).as_ref(), Ok(&arrival));
    let now = Time::new(SECOND.saturating_mul(second));
    let would = ledger.awaits(&arrival, (&committee(), now));
    let settled = settles_at(ledger, second, &Order::Deliver(bytes));
    if would.is_err() {
        assert!(matches!(settled, Settled::Disallowed(_)), "{settled:?}");
    }
    settled
}

/// What becomes of the word of `member` that the service has the tests' key.
fn sees(ledger: &mut Ledger, member: u64) -> Settled {
    let now = Time::new(SECOND.saturating_mul(START));
    let sighting = Sighting::new(Issuer::github(), service_key("k", modulus()), now).encode();
    let signature = key(member).sign(&Sighting::statement(&sighting, DOMAIN));
    let by = Endorsement::new(NodeId::new(member), signature);
    settles(ledger, &Order::Seen(sighting, by))
}

#[track_caller]
fn refused(settled: &Settled, word: &str) {
    let Settled::Disallowed(why) = settled else {
        panic!("{settled:?}, not {word}");
    };
    says(&why.to_string(), word);
}

#[track_caller]
fn applied(settled: &Settled) {
    assert_eq!(told(std::slice::from_ref(settled)), [None]);
}

/// The live version of the shop of `tenant`, and the publishers' count of its
/// changes.
fn live(ledger: &Ledger, tenant: Tenant) -> (Option<Digest>, u64) {
    let area = tenant.prefix();
    let installed = ledger.kv().installed(&area).unwrap();
    let mut apps = installed.apps();
    let live = apps.find_map(|(app, kept)| (*app == shop()).then(|| kept.live()));
    (live, roster(ledger, tenant).turn(&shop()))
}

fn roster(ledger: &Ledger, tenant: Tenant) -> Roster {
    let read = Roster::of(ledger.kv(), &tenant.prefix());
    read.unwrap_or_else(|_| panic!("the roster of {tenant} reads"))
}

//= docs/shared-shards.md#run-apps
//# A publisher puts versions of one app of the space in place without the owner's key.
#[test]
fn a_machine_puts_versions_of_an_app_of_a_space_in_place() {
    let mut ledger = both();
    let own = Own::new();
    done(
        &mut ledger,
        vec![within(SHOP, enrolment(BOX, &own.publisher(Reach::Live)))],
    );
    let version = |turn, body: &[u8], step| own.steps((Right::Live, turn), body, step);
    refused(
        &brings(&mut ledger, SHOP, version(0, b"one", Step::Format)),
        "does not run the version",
    );
    applied(&own.puts(&mut ledger, (Right::Live, 0), b"one"));
    let [one, two] = [b"one", b"two"].map(|body| Digest::component(body));
    assert_eq!(live(&ledger, SHOP), (Some(one), 1));

    // The same again changes nothing, and counts for nothing.
    let used = |of: &Ledger| tenancy(of, SHOP).usage().total();
    let before = used(&ledger);
    let again = own.steps((Right::Live, 0), b"one", Step::Version);
    assert_eq!(brings(&mut ledger, SHOP, again), Settled::Delivered);
    assert_eq!(used(&ledger), before);
    applied(&brings(&mut ledger, SHOP, version(0, b"one", Step::Format)));
    assert!(used(&ledger) > before, "a step that does something counts");

    let late = brings(&mut ledger, SHOP, version(0, b"two", Step::Ready));
    refused(&late, "changed 1 times");
    applied(&own.puts(&mut ledger, (Right::Live, 1), b"two"));
    assert_eq!(live(&ledger, SHOP), (Some(two), 2));
    assert_eq!(live(&ledger, GAME), (None, 0));
    let elsewhere = version(0, b"one", Step::Version);
    refused(&brings(&mut ledger, GAME, elsewhere), "no such publisher");
}

#[test]
fn a_candidate_waits_until_the_owner_has_the_app_run_it() {
    let mut ledger = both();
    let own = Own::new();
    let enrolled = within(SHOP, enrolment(BOX, &own.publisher(Reach::Candidates)));
    does(&mut ledger, vec![enrolled]);
    let candidate = |body| own.steps((Right::Candidate, 0), body, Step::Version);
    refused(
        &brings(&mut ledger, SHOP, candidate(b"two")),
        "an app that has a live version",
    );
    refused(
        &brings(
            &mut ledger,
            SHOP,
            own.steps((Right::Live, 0), b"two", Step::Ready),
        ),
        "no right",
    );
    does(&mut ledger, vec![install(SHOP, b"one")]);
    applied(&own.puts(&mut ledger, (Right::Candidate, 0), b"two"));
    let [one, two] = [b"one", b"two"].map(|body| Digest::component(body));
    assert_eq!(live(&ledger, SHOP), (Some(one), 1), "to be tried");
    let again = brings(&mut ledger, SHOP, candidate(b"two"));
    assert_eq!(again, Settled::Delivered);
    let format = own.steps((Right::Candidate, 0), b"one", Step::Format);
    refused(&brings(&mut ledger, SHOP, format), "does not run");

    let switch = Install::Switch {
        app: shop(),
        digest: two,
    };
    does(&mut ledger, vec![within(SHOP, switch)]);
    assert_eq!(live(&ledger, SHOP), (Some(two), 2));
    let told = [
        entry_of("switched", b"two", "controller"),
        entry_of("tried", b"two", "publisher"),
        entry_of("live", b"one", "controller"),
    ];
    assert_eq!(recounted(&ledger, SHOP), told);
}

//= docs/shared-shards.md#run-apps
//# A step that a CI job takes costs the space what the owner's own would.
#[test]
fn a_step_that_the_shard_took_counts_once() {
    let mut ledger = both();
    let own = Own::new();
    let enrolled = within(SHOP, enrolment(BOX, &own.publisher(Reach::Live)));
    done(&mut ledger, vec![enrolled]);
    let body = vec![b'x'; 200_000];
    let asked = (Right::Live, 0);
    let used = |of: &Ledger| tenancy(of, SHOP).usage().total();
    let part = Manifest::of(&body).1[0];
    let step = |step| own.steps(asked, &body, step);
    let brought = || step(Step::Part(Packed::plain(part)));
    let before = used(&ledger);
    assert_eq!(brings(&mut ledger, SHOP, brought()), Settled::Delivered);
    let after = used(&ledger);
    assert!(after > before, "it counts");
    assert_eq!(brings(&mut ledger, SHOP, brought()), Settled::Delivered);
    let foreign = step(Step::Part(Packed::plain(b"another")));
    refused(&brings(&mut ledger, SHOP, foreign), "no such part");
    assert_eq!(used(&ledger), after);
}

#[test]
fn what_the_setup_of_a_version_burns_counts() {
    let costs = |body: &[u8]| {
        let mut ledger = both();
        let own = Own::new();
        let enrolled = within(SHOP, enrolment(BOX, &own.publisher(Reach::Live)));
        done(&mut ledger, vec![enrolled]);
        applied(&own.puts(&mut ledger, (Right::Live, 0), body));
        tenancy(&ledger, SHOP).usage().total()
    };
    assert_eq!(costs(b"thirsty"), costs(b"content").saturating_add(100));
}

#[test]
fn a_version_is_got_ready_again_only_after_a_while() {
    let mut ledger = both();
    let own = Own::new();
    let enrolled = within(SHOP, enrolment(BOX, &own.publisher(Reach::Live)));
    done(&mut ledger, vec![enrolled]);
    let step = |step| own.steps((Right::Live, 0), b"one", step);
    let part = Step::Part(Packed::plain(b"one"));
    assert_eq!(brings(&mut ledger, SHOP, step(part)), Settled::Delivered);
    let used = |of: &Ledger| tenancy(of, SHOP).usage().total();
    let mut readied = |second| {
        let before = used(&ledger);
        let settled = brings_at(&mut ledger, (SHOP, second), step(Step::Ready));
        assert_eq!(settled, Settled::Delivered);
        used(&ledger) > before
    };
    // The part came less than a minute ago, which will do.
    assert!(!readied(START.saturating_add(59)));
    assert!(readied(START.saturating_add(60)));
    assert!(!readied(START.saturating_add(61)));
}

//= docs/shared-shards.md#run-apps
//# jobs of GitHub Actions on github.com or GitLab CI on gitlab.com
#[test]
fn a_ci_job_publishes_once_the_members_saw_its_service_s_key() {
    let mut ledger = both();
    refused(&sees(&mut ledger, 1), "no publisher");
    let releases = jobs(Grant::Candidates(main()));
    let enrolled = within(SHOP, enrolment(CI, &releases));
    does(&mut ledger, vec![install(SHOP, b"one"), enrolled]);
    assert_eq!(ledger.services().unwrap(), [Issuer::github()]);
    let ask = ask(CI, (Right::Candidate, 1), b"two");
    let token = token("a", &ask, START);
    let step = |step| {
        let commission = Commission::new(token.clone(), None, ask.clone(), Manifest::of(b"two").0);
        Consignment::new(commission, step)
    };
    let part = || step(Step::Part(Packed::plain(b"two")));
    for member in 1..=3 {
        refused(&brings(&mut ledger, SHOP, part()), "too few");
        assert_eq!(sees(&mut ledger, member), Settled::Seen);
    }
    assert_eq!(brings(&mut ledger, SHOP, part()), Settled::Delivered);
    applied(&brings(&mut ledger, SHOP, step(Step::Version)));
    assert_eq!(live(&ledger, SHOP).1, 1);

    // The members look at the service for as long as one of a space's is.
    let also = within(GAME, enrolment(CI, &releases));
    let gone = |tenant| within(tenant, Install::Dismissal(*CI.as_bytes()));
    assert_eq!(
        told(&ran(&mut ledger, START, vec![also, gone(SHOP)])),
        [None, None]
    );
    refused(
        &brings(&mut ledger, SHOP, step(Step::Ready)),
        "no such publisher",
    );
    assert_eq!(ledger.services().unwrap(), [Issuer::github()]);
    assert_eq!(told(&ran(&mut ledger, START, vec![gone(GAME)])), [None]);
    assert_eq!(ledger.services().unwrap(), []);
    refused(&sees(&mut ledger, 1), "no publisher");
}

#[test]
fn a_space_takes_in_the_publishers_that_the_shard_can_check() {
    let mut ledger = both();
    let own = Own::new().publisher(Reach::Live);
    let main = main();
    let on = |url: &str, service| {
        let issuer = Issuer::new(url, service).unwrap();
        let workflow = ".gitlab-ci.yml".to_owned();
        Publisher::new(issuer, 74, 65, workflow, Grant::Candidates(main.clone())).unwrap()
    };
    let gitlab = on("https://gitlab.com", Service::GitLab);
    let elsewhere = on("https://gitlab.example", Service::GitLab);
    let files = Install::Enrolment {
        app: shop(),
        publisher: *BOX.as_bytes(),
        bucket: Some("site".parse().unwrap()),
        line: own.to_string().into(),
    };
    for (install, word) in [
        (enrolment(CI, &elsewhere), "gitlab.com"),
        (files, "in a bucket"),
        (
            enrolment(CI, &jobs(Grant::PullRequests)),
            "no app runs for a pull request",
        ),
        (enrolment(CI, &jobs(Grant::Live(main.clone()))), "quantum"),
        (Install::Dismissal(*BOX.as_bytes()), "no such publisher"),
    ] {
        says(&refusal(&mut ledger, within(SHOP, install)), word);
    }
    assert_eq!(ledger.kv().get(&SHOP.key(b"app.publishers")).unwrap(), None);
    done(&mut ledger, vec![within(SHOP, enrolment(CI, &gitlab))]);
    let services = ledger.services().unwrap();
    assert_eq!(
        services.iter().map(Issuer::url).collect::<Vec<_>>(),
        ["https://gitlab.com"]
    );
    says(
        &refusal(&mut ledger, within(SHOP, enrolment(CI, &own))),
        "another",
    );
    let more = (2..=16).map(|number| enrolment(PublisherId::new([number; 16]), &own));
    done(&mut ledger, more.map(|more| within(SHOP, more)).collect());
    let one_more = enrolment(PublisherId::new([17; 16]), &own);
    says(
        &refusal(&mut ledger, within(SHOP, one_more)),
        "16 publishers",
    );
    assert_eq!(roster(&ledger, SHOP).publishers().iter().count(), 16);
}

#[test]
fn a_step_is_for_a_space_that_the_shard_has() {
    let own = Own::new();
    let step = |right| own.steps((right, 0), b"one", Step::Ready);
    let mut ledger = both();
    let absent = brings(&mut ledger, Tenant::new(9), step(Right::Live));
    refused(&absent, "t9 is not on the shard");
    let enrolled = within(SHOP, enrolment(BOX, &own.publisher(Reach::Live)));
    does(&mut ledger, vec![enrolled]);
    let pull = brings(&mut ledger, SHOP, step(Right::PullRequest(7)));
    refused(&pull, "no app runs for a pull request");
    let mut alone = installed();
    let own_shard = brings(&mut alone, SHOP, step(Right::Live));
    refused(&own_shard, "spaces do not share the shard");
}

#[test]
fn a_publisher_goes_with_its_app_and_with_its_space() {
    let mut giver = giver();
    let rules = Shared::new(ShardId::new(2)).on(Quota::new(1_000_000, 0));
    let mut taker = holding(1, rules, WriteBatch::new());
    let own = Own::new();
    let jobs = jobs(Grant::Candidates(main()));
    let commands = vec![
        within(SHOP, enrolment(BOX, &own.publisher(Reach::Live))),
        within(SHOP, enrolment(CI, &jobs)),
        install(SHOP, b"one"),
    ];
    done(&mut giver, commands);
    let errand = Span::only(&Errand::key(ShardId::new(1), 0));
    let begin = (Vec::new(), proof(&giver, 2, &errand.into()));
    assert_eq!(shown(&mut taker, begin), "");
    assert_eq!(bring(&mut taker, &giver, b"one"), "");
    assert_eq!(landed(&mut taker, &giver), "");
    let record = Span::only(&SHOP.record()).into();
    let near = (SHOP.landing(), proof(&taker, 1, &record));
    assert_eq!(shown(&mut giver, near), "", "it lets go");
    refused(
        &brings(
            &mut giver,
            SHOP,
            own.steps((Right::Live, 1), b"two", Step::Ready),
        ),
        "is not on the shard",
    );
    assert_eq!(landed(&mut taker, &giver), "");
    assert_eq!(awaited(&taker), None::<Awaited>);
    assert_eq!(taker.services().unwrap(), [Issuer::github()]);
    applied(&own.puts(&mut taker, (Right::Live, 1), b"two"));
    assert_eq!(live(&taker, SHOP), (Some(Digest::component(b"two")), 2));

    let removal = within(SHOP, Install::Removal(shop()));
    assert_eq!(told(&ran(&mut taker, START, vec![removal])), [None]);
    assert_eq!(roster(&taker, SHOP), Roster::default());
    assert_eq!(taker.services().unwrap(), []);
}
