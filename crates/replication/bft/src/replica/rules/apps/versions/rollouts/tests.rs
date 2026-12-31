//! The scenarios of `specs/rollout/ledgers.qnt`, on a ledger.

use oleaph_changes::Entry;
use oleaph_crypto::Principal;
use oleaph_data::Format;
use oleaph_rollout::Elsewhere;
use oleaph_shard::Applied;
use oleaph_storage::{Command, Debut, FieldedState, Manifest, Outcome, Packed};

use super::super::super::super::fixture::{ANEW, FOR_GOOD, controlled, shop};
use super::*;
use crate::committee::Endorsement;
use crate::fixture::{DOMAIN, Tick, caller, committee, ingress, key, order, vouchers};
use crate::order::Order;
use crate::replica::ledger::{Ledger, Settled};
use crate::view::Time;

const LIVE: &[u8] = b"live";
const NEXT: &[u8] = b"next";
const OTHER: &[u8] = b"other";

/// A ledger, the second it is at, and how many commands its controller
/// signed.
struct Space {
    ledger: Ledger,
    second: u64,
    nonce: u8,
}

fn at(second: u64) -> Time {
    Time::new(second.checked_mul(1_000_000_000).unwrap())
}

fn digest(body: &[u8]) -> Digest {
    Digest::component(body)
}

impl Space {
    /// One that runs `LIVE`, and keeps `NEXT` and `OTHER` to try.
    fn new() -> Self {
        let mut space = Self {
            ledger: controlled(Ledger::new(oleaph_shard::ShardState::default())),
            second: 1,
            nonce: 0,
        };
        let app = shop();
        space.installs(Install::App {
            app,
            body: LIVE.to_vec(),
        });
        for body in [NEXT, OTHER] {
            space.tries(body);
        }
        space
    }

    /// One where everybody has `ANEW`, some of them first.
    fn through() -> Self {
        let mut space = Self::new();
        space.tries(ANEW);
        space.steers(begin(1, ANEW));
        for nth in [0, 1] {
            space.steers(Steer::Next { turn: 1, nth });
        }
        assert_eq!(space.phase(), Phase::Through);
        space
    }

    /// Keeps `body` to try.
    fn tries(&mut self, body: &[u8]) {
        self.installs(Install::Part(Packed::plain(body)));
        self.installs(Install::Assembly {
            app: shop(),
            debut: Debut::Trial,
            manifest: Manifest::of(body).0,
        });
    }

    /// The number of the format that the app writes its data in.
    fn writes(&self) -> Format {
        self.editions().writing().format()
    }

    /// What becomes of `order` at the next height, in the same second.
    fn applies(&mut self, order: Vec<u8>) -> Settled {
        let tick = Tick::at(at(self.second), vec![order]);
        self.ledger.apply(&tick, &vouchers()).remove(0)
    }

    /// Passes a height without a command, `seconds` later.
    fn passes(&mut self, seconds: u64) {
        self.second = self.second.checked_add(seconds).unwrap();
        let _none = self
            .ledger
            .apply(&Tick::at(at(self.second), Vec::new()), &vouchers());
    }

    /// The controller says `install`.
    fn asks(&mut self, install: Install) -> Settled {
        self.nonce = self.nonce.checked_add(1).unwrap();
        let command = Command::Install(install).encode().unwrap();
        let expiry = at(self.second.checked_add(60).unwrap()).get();
        let signed = ingress(expiry, self.nonce, command.payload().to_vec());
        self.applies(order(&signed))
    }

    fn installs(&mut self, install: Install) {
        let settled = self.asks(install);
        assert!(
            matches!(
                settled,
                Settled::Applied(Applied::Data(Outcome::Committed(_)))
            ),
            "{settled:?}"
        );
    }

    fn steers(&mut self, steer: Steer) {
        self.installs(Install::Steer { app: shop(), steer });
    }

    fn refuses(&mut self, steer: Steer) {
        let had = (self.rollout(), self.editions());
        let settled = self.asks(Install::Steer { app: shop(), steer });
        assert!(matches!(settled, Settled::Disallowed(_)), "{settled:?}");
        assert_eq!((self.rollout(), self.editions()), had, "nothing changed");
    }

    /// `NEXT` sets out in turn `turn`.
    fn begins(&mut self, turn: u64) {
        self.steers(begin(turn, NEXT));
    }

    /// `member` reports `finding` of turn 1.
    fn reports(&mut self, member: u64, finding: Finding) -> Settled {
        let report = Report::new(shop(), 1, finding).encode();
        self.applies(signed(member, member, &report))
    }

    /// Members 1 and 2 report `finding` of turn 1, and a height passes.
    fn agrees(&mut self, finding: Finding) {
        for member in [1, 2] {
            assert_eq!(self.reports(member, finding), Settled::Reported);
        }
        self.passes(0);
    }

    fn rollout(&self) -> Option<Rollout> {
        self.ledger.rollouts(None).unwrap().of(&shop()).cloned()
    }

    /// What a member of this shard sees of `other`, the only other one.
    fn compared(&self, other: &Self) -> Option<Elsewhere> {
        self.rollout()?.compared(&[other.rollout()])
    }

    /// What it tells of the app's versions since `NEXT` and `OTHER` were kept to
    /// try, the newest first, without the times.
    fn told(&self) -> Vec<String> {
        let history = self.ledger.apps().publishing().history(&shop());
        let whom = format!(" {}", Principal::of(&caller().verifying_key()));
        let entries = history.iter().map(|entry| {
            let (change, version) = (entry.change(), entry.version());
            let known = [LIVE, NEXT, OTHER, ANEW].into_iter();
            let mut known = known.filter(|body| Edition::of(digest(body)) == version);
            let body = String::from_utf8_lossy(known.next().unwrap()).into_owned();
            let by = entry.by().to_string().replace(&whom, "");
            format!("{change} {body} {by}")
        });
        let mut told: Vec<_> = entries.collect();
        told.truncate(told.len().checked_sub(3).unwrap());
        told
    }

    fn phase(&self) -> Phase {
        self.rollout().unwrap().phase().clone()
    }

    /// The step that the version is at, from 0.
    fn step(&self) -> Option<u8> {
        match self.phase() {
            Phase::Underway(underway) => Some(underway.nth()),
            Phase::Through | Phase::Stopped => None,
        }
    }

    fn editions(&self) -> Editions {
        Lineups::OfShard(self.ledger.kv())
            .of(&shop())
            .unwrap()
            .clone()
    }

    fn runs(&self, body: &[u8]) -> bool {
        self.editions().live() == digest(body) && self.editions().candidate().is_none()
    }
}

/// `body` sets out in turn `turn`, from `LIVE`.
fn begin(turn: u64, body: &[u8]) -> Steer {
    begin_from(turn, body, LIVE)
}

fn begin_from(turn: u64, body: &[u8], base: &[u8]) -> Steer {
    Steer::Begin {
        turn,
        digest: digest(body),
        base: digest(base),
        plan: "5% 10s, 50% 20s".parse().unwrap(),
    }
}

/// `report`, as `member` makes it, signed with the key of `signer`.
fn signed(member: u64, signer: u64, report: &[u8]) -> Vec<u8> {
    let signature = key(signer).sign(&Report::statement(report, DOMAIN));
    let by = Endorsement::new(NodeId::new(member), signature);
    Order::Report(report.to_vec(), by).encode()
}

//= docs/apps.md#in-a-bft-space
//# A shard takes a step, or goes back, once `f + 1` of its members say so.
//= docs/apps.md#see-who-published-what
//# In a `bft` space, what a version did by itself says
//# `committee` and what the members found: `onward` for the next step, `failing` when it failed too
//# many people, and `elsewhere` when another shard had stopped it.
#[test]
fn a_version_goes_on_once_its_time_is_over_and_enough_members_say_so() {
    let mut space = Space::new();
    assert_eq!(space.rollout(), None);
    space.begins(1);
    let candidate = space.editions().candidate().unwrap();
    assert_eq!(candidate.digest(), digest(NEXT));
    assert_eq!(candidate.cohort(), Cohort::new(1, "5%".parse().unwrap()));
    space.passes(10);
    assert_eq!(space.step(), Some(0), "nobody said so");
    assert_eq!(space.ledger.errand(&committee()), None, "nor wakes it");
    assert_eq!(space.reports(1, Finding::Onward(0)), Settled::Reported);
    space.passes(1);
    assert_eq!(space.step(), Some(0), "one alone may lie");
    assert_eq!(space.reports(2, Finding::Onward(0)), Settled::Reported);
    assert!(
        space
            .ledger
            .errand(&committee())
            .is_some_and(|due| { due == Deadline::from_millis(11_000) })
    );
    space.passes(0);
    assert_eq!(space.step(), Some(1));
    let share = space.editions().candidate().unwrap().cohort().share();
    assert_eq!(share, "50%".parse().unwrap());

    let late = space.reports(3, Finding::Onward(0));
    assert!(matches!(late, Settled::Disallowed(_)), "of the step before");
    space.agrees(Finding::Onward(1));
    assert_eq!(space.step(), Some(1), "before its time");
    space.passes(19);
    assert_eq!(space.step(), Some(1), "before its time");
    space.passes(1);
    assert_eq!(space.phase(), Phase::Through);
    assert!(space.runs(NEXT));
    assert_eq!(space.editions().before(), [digest(LIVE)]);
    let told = [
        "100% next committee onward",
        "50% next committee onward",
        "5% next controller",
    ];
    assert_eq!(space.told(), told);
    let history = space.ledger.apps().publishing().history(&shop());
    let times: Vec<_> = history.iter().map(Entry::at).take(3).collect();
    assert_eq!(times, [32, 12, 1]);
}

//= docs/apps.md#in-a-bft-space
//# A shard takes a step, or goes back, once `f + 1` of its members say so.
//= docs/apps.md#see-who-published-what
//# In a `bft` space, what a version did by itself says
//# `committee` and what the members found: `onward` for the next step, `failing` when it failed too
//# many people, and `elsewhere` when another shard had stopped it.
#[test]
fn a_version_that_enough_members_say_fails_goes_to_nobody() {
    let mut space = Space::new();
    space.begins(1);
    assert_eq!(space.reports(4, Finding::Failing), Settled::Reported);
    space.passes(0);
    assert_eq!(space.step(), Some(0), "one alone may lie");
    let again = space.reports(4, Finding::Failing);
    assert!(matches!(again, Settled::Disallowed(_)), "{again:?}");
    // One saw it fail here, and another that it did elsewhere.
    assert_eq!(space.reports(1, Finding::Stopped), Settled::Reported);
    assert_eq!(space.ledger.errand(&committee()), Some(Deadline::ZERO));
    space.passes(0);
    assert_eq!(space.phase(), Phase::Stopped);
    assert!(space.runs(LIVE));
    assert_eq!(space.editions().tried().first(), Some(&digest(NEXT)));
    let late = space.reports(2, Finding::Stopped);
    assert!(matches!(late, Settled::Disallowed(_)), "{late:?}");
    space.refuses(begin(1, NEXT));
    let told = ["stopped next committee failing", "5% next controller"];
    assert_eq!(space.told(), told);
    space.begins(2);
    assert_eq!(space.step(), Some(0), "a later turn is another");
}

//= docs/apps.md#in-a-bft-space
//# also those that gave the version to everybody already
//= docs/apps.md#see-who-published-what
//# In a `bft` space, what a version did by itself says
//# `committee` and what the members found: `onward` for the next step, `failing` when it failed too
//# many people, and `elsewhere` when another shard had stopped it.
#[test]
fn one_that_everybody_has_goes_back_only_for_what_another_shard_did() {
    let through = || {
        let mut space = Space::new();
        space.begins(1);
        for nth in [0, 1] {
            space.steers(Steer::Next { turn: 1, nth });
        }
        assert_eq!(space.phase(), Phase::Through);
        space
    };
    let mut space = through();
    let late = space.reports(1, Finding::Failing);
    assert!(matches!(late, Settled::Disallowed(_)), "{late:?}");
    space.agrees(Finding::Stopped);
    assert_eq!(space.phase(), Phase::Stopped);
    assert!(space.runs(LIVE));
    let told = [
        "stopped next committee elsewhere",
        "100% next controller",
        "50% next controller",
        "5% next controller",
    ];
    assert_eq!(space.told(), told);

    let mut switched = through();
    let app = shop();
    let digest = digest(OTHER);
    switched.installs(Install::Switch { app, digest });
    assert_eq!(switched.phase(), Phase::Through);
    switched.agrees(Finding::Stopped);
    assert_eq!(switched.phase(), Phase::Stopped);
    assert!(switched.runs(OTHER), "a controller chose it since");
    assert_eq!(switched.told()[0], "switched other controller");
}

//= docs/apps.md#in-a-bft-space
//# a shard writes the new format
//# only once every shard gave the version to everybody.
#[test]
fn an_app_goes_on_to_the_format_of_a_version_once_every_shard_has_it() {
    let second = Format::new(2);
    let mut begun = Space::new();
    begun.tries(ANEW);
    begun.steers(begin(1, ANEW));
    let early = begun.reports(1, Finding::Everywhere);
    assert!(matches!(early, Settled::Disallowed(_)), "{early:?}");

    let mut space = Space::through();
    assert_eq!(space.writes(), Format::FIRST);
    assert_eq!(space.reports(1, Finding::Everywhere), Settled::Reported);
    assert_eq!(space.ledger.errand(&committee()), None);
    space.passes(0);
    assert_eq!(space.writes(), Format::FIRST, "one alone may lie");
    let report = |finding| Report::new(shop(), 1, finding);
    let knows = |of: &Space, member, finding| {
        let rollouts = of.ledger.rollouts(None).unwrap();
        rollouts.knows(NodeId::new(member), &report(finding))
    };
    assert!(!knows(&space, 3, Finding::Everywhere));
    assert_eq!(space.reports(2, Finding::Everywhere), Settled::Reported);
    assert_eq!(space.ledger.errand(&committee()), Some(Deadline::ZERO));
    let told = space.told();
    space.passes(0);
    assert_eq!(space.told(), told, "nobody gets another version");
    assert_eq!(space.writes(), second);
    assert!(space.runs(ANEW));
    assert_eq!(space.ledger.errand(&committee()), None, "it is done");

    // The others need not say so, and none has it go back any more.
    assert!(knows(&space, 3, Finding::Everywhere));
    assert!(!knows(&space, 3, Finding::Stopped));
    for finding in [Finding::Everywhere, Finding::Stopped] {
        let late = space.reports(3, finding);
        assert!(matches!(late, Settled::Disallowed(_)), "{late:?}");
    }
}

#[test]
fn a_version_that_goes_back_leaves_the_format_as_it_was() {
    let mut space = Space::through();
    assert_eq!(space.reports(1, Finding::Everywhere), Settled::Reported);
    space.agrees(Finding::Stopped);
    assert!(space.runs(LIVE));
    assert_eq!(space.writes(), Format::FIRST);

    let mut switched = Space::through();
    let (app, digest) = (shop(), digest(OTHER));
    switched.installs(Install::Switch { app, digest });
    switched.agrees(Finding::Everywhere);
    assert!(switched.runs(OTHER));
    assert_eq!(switched.writes(), Format::FIRST, "that says itself");
}

#[test]
fn some_people_get_no_version_that_does_not_go_with_the_other() {
    let mut before = Space::new();
    before.tries(FOR_GOOD);
    before.refuses(begin(1, FOR_GOOD));

    let mut space = Space::through();
    let format = |with| Install::Format {
        app: shop(),
        with: digest(with),
    };
    space.steers(begin_from(2, NEXT, ANEW));
    let refused = Outcome::Aborted(Abort::Outdated(Format::FIRST));
    let settled = space.asks(format(ANEW));
    assert_eq!(settled, Settled::Applied(Applied::Data(refused)));
    space.steers(Steer::Stop(2));
    space.installs(format(ANEW));
    assert_eq!(space.writes(), Format::new(2));
    space.refuses(begin_from(3, NEXT, ANEW));
}

#[test]
fn what_failed_at_one_step_counts_at_the_next() {
    let mut space = Space::new();
    space.begins(1);
    assert_eq!(space.reports(1, Finding::Failing), Settled::Reported);
    space.steers(Steer::Next { turn: 1, nth: 0 });
    assert_eq!(space.reports(2, Finding::Failing), Settled::Reported);
    space.passes(0);
    assert_eq!(space.phase(), Phase::Stopped);
}

#[test]
fn a_controller_moves_holds_and_stops_the_one_it_names() {
    let mut space = Space::new();
    space.refuses(Steer::Stop(1));
    space.refuses(begin(1, LIVE));
    space.refuses(begin(1, b"unknown"));
    space.begins(1);
    space.refuses(Steer::Next { turn: 1, nth: 1 });
    space.refuses(Steer::Next { turn: 2, nth: 0 });
    space.refuses(Steer::Stop(2));
    space.steers(Steer::Hold(1));
    space.steers(Steer::Hold(1));
    space.passes(10);
    space.agrees(Finding::Onward(0));
    assert_eq!(space.step(), Some(0), "held");
    assert_eq!(space.ledger.errand(&committee()), None);
    space.steers(Steer::Resume(1));
    space.passes(0);
    assert_eq!(space.step(), Some(1), "it kept its time");
    space.steers(Steer::Stop(1));
    assert_eq!(space.phase(), Phase::Stopped);
    assert!(space.runs(LIVE));
    for steer in [
        Steer::Stop(1),
        Steer::Hold(1),
        Steer::Resume(1),
        Steer::Next { turn: 1, nth: 1 },
    ] {
        space.refuses(steer);
    }
    let told = [
        "stopped next controller",
        "50% next committee onward",
        "resumed next controller",
        "held next controller",
        "5% next controller",
    ];
    assert_eq!(space.told(), told, "each once, and none that was refused");
}

#[test]
fn another_version_for_everybody_ends_it() {
    let mut space = Space::new();
    space.begins(1);
    let app = shop();
    let body = b"newest".to_vec();
    space.installs(Install::App { app, body });
    assert_eq!(space.phase(), Phase::Stopped);
    assert!(space.runs(b"newest"));
    // So does another that some get first.
    space.steers(begin_from(2, NEXT, b"newest"));
    space.steers(begin_from(3, OTHER, b"newest"));
    assert_eq!(space.rollout().unwrap().turn(), 3);
    assert_eq!(space.rollout().unwrap().version(), digest(OTHER));
    assert_eq!(space.step(), Some(0));
    space.installs(Install::Removal(shop()));
    assert_eq!(space.rollout(), None);
}

/// Two shards of a space. The first gave `NEXT` to everybody by itself, which
/// the second had yet to do as a controller put `OTHER` on its way there, from
/// `base`.
fn cut_short(base: &[u8]) -> [Space; 2] {
    let mut spaces = [Space::new(), Space::new()];
    for space in &mut spaces {
        space.begins(1);
        space.steers(Steer::Next { turn: 1, nth: 0 });
    }
    let [first, second] = &mut spaces;
    first.passes(20);
    assert_eq!(first.compared(second), Some(Elsewhere::There));
    first.agrees(Finding::Onward(1));
    assert!(first.runs(NEXT));
    assert_eq!(first.compared(second), None);
    second.steers(begin_from(2, OTHER, base));
    spaces
}

//= docs/apps.md#in-a-bft-space
//# also when `begin` puts another version on its way before this one is over
#[test]
fn a_shard_goes_back_when_the_next_version_cut_this_one_short_elsewhere() {
    let [mut first, second] = cut_short(LIVE);
    assert_eq!(first.compared(&second), Some(Elsewhere::Stopped));
    first.agrees(Finding::Stopped);
    assert!(first.runs(LIVE));
    assert_eq!(second.editions().live(), digest(LIVE));
    first.steers(begin(2, OTHER));
    assert_eq!(
        first.editions().candidate().unwrap().digest(),
        digest(OTHER)
    );
}

//= docs/apps.md#in-a-bft-space
//# All go back to the same version, however far each was.
#[test]
fn shards_go_back_to_the_same_version_after_the_next_one() {
    let mut spaces = cut_short(LIVE);
    spaces[0].steers(begin(2, OTHER));
    for space in &mut spaces {
        assert_eq!(space.editions().live(), digest(LIVE));
        assert_eq!(space.rollout().unwrap().base(), digest(LIVE));
        space.steers(Steer::Stop(2));
        assert!(space.runs(LIVE));
    }
    let [first, second] = spaces.map(|space| space.told());
    let next = ["stopped other controller", "5% other controller"];
    assert_eq!(first[..2], next);
    assert_eq!(second[..2], next);
    assert_eq!(first[2], "switched live controller", "it went back first");
    assert_eq!(second[2], "50% next controller");
}

#[test]
fn the_next_version_may_set_out_from_this_one() {
    let [mut first, mut second] = cut_short(NEXT);
    assert_eq!(first.compared(&second), Some(Elsewhere::There));
    first.agrees(Finding::Everywhere);
    assert_eq!(second.editions().live(), digest(NEXT));
    second.steers(Steer::Stop(2));
    assert!(first.runs(NEXT) && second.runs(NEXT));

    // The version before may not read what the app writes from now on.
    first.refuses(begin(2, OTHER));
    first.steers(begin_from(2, OTHER, NEXT));
}

#[test]
fn a_version_sets_out_from_no_other_than_a_controller_chose() {
    let mut space = Space::new();
    space.refuses(begin_from(1, NEXT, OTHER));
    space.refuses(begin_from(1, NEXT, b"unknown"));
    space.begins(1);
    space.refuses(begin_from(2, OTHER, b"unknown"));
    let (app, chosen) = (shop(), digest(OTHER));
    space.installs(Install::Switch {
        app,
        digest: chosen,
    });
    space.refuses(begin(2, NEXT));
    assert!(
        space.runs(OTHER),
        "a plan that comes late takes nothing back"
    );

    // Nor from one that does not read what the app keeps by now.
    let mut written = Space::through();
    written.installs(Install::Format {
        app: shop(),
        with: digest(ANEW),
    });
    written.refuses(begin(2, NEXT));
}

#[test]
fn a_member_signs_what_it_reports() {
    let mut space = Space::new();
    space.begins(1);
    let report = Report::new(shop(), 1, Finding::Failing);
    let forged = space.applies(signed(1, 2, &report.encode()));
    assert!(matches!(forged, Settled::Refused(_)), "{forged:?}");
    let garbled = space.applies(signed(1, 1, b"report"));
    assert!(matches!(garbled, Settled::Disallowed(_)), "{garbled:?}");
    assert!(
        !space
            .ledger
            .rollouts(None)
            .unwrap()
            .knows(NodeId::new(1), &report)
    );
    assert_eq!(space.reports(1, Finding::Failing), Settled::Reported);
    assert!(
        space
            .ledger
            .rollouts(None)
            .unwrap()
            .knows(NodeId::new(1), &report)
    );
    assert!(
        !space
            .ledger
            .rollouts(None)
            .unwrap()
            .knows(NodeId::new(2), &report)
    );
    let another = Report::new(shop(), 2, Finding::Failing);
    assert!(
        !space
            .ledger
            .rollouts(None)
            .unwrap()
            .knows(NodeId::new(1), &another)
    );
}

#[test]
fn what_a_member_signed_says_nothing_else() {
    let mut space = Space::new();
    space.begins(1);
    let report = |finding| Report::new(shop(), 1, finding).encode();
    let signature = key(1).sign(&Report::statement(&report(Finding::Onward(0)), DOMAIN));
    let by = Endorsement::new(NodeId::new(1), signature);
    let forged = Order::Report(report(Finding::Failing), by).encode();
    assert!(matches!(space.applies(forged), Settled::Refused(_)));
    // Nor is it a statement of anything else that members sign.
    let statement = Report::statement(&report(Finding::Failing), DOMAIN);
    assert!(statement.starts_with(DOMAIN.as_bytes()));
    assert!(statement.ends_with(&report(Finding::Failing)));
}

#[test]
fn the_word_of_a_member_that_left_counts_no_more() {
    let said = Said {
        failing: [1, 9].map(NodeId::new).into(),
        ..Said::default()
    };
    assert!(!said.stops(&committee()));
}

#[test]
fn a_shard_split_off_goes_on_with_it() {
    let mut space = Space::new();
    space.begins(1);
    let apps = space.ledger.apps().split_off();
    assert_eq!(
        apps.rollouts(&FieldedState::default(), None)
            .unwrap()
            .of(&shop()),
        space.rollout().as_ref()
    );
}

#[test]
fn rollouts_and_reports_read_as_they_are_written() {
    let mut space = Space::new();
    space.begins(1);
    let _onward = space.reports(1, Finding::Onward(0));
    let _failing = space.reports(2, Finding::Failing);
    let _stopped = space.reports(3, Finding::Stopped);
    let mut rollouts = space.ledger.apps().rollouts.clone();
    let mut settled = rollouts.0[&shop()].clone();
    let _new = settled.said.everywhere.insert(NodeId::new(4));
    settled.outlook = Outlook::Settled;
    let _none = rollouts.0.insert("other".parse().unwrap(), settled);
    for _phase in 0..2 {
        let mut out = Vec::new();
        rollouts.encode(&mut out).unwrap();
        let mut reader = Reader::new(&out);
        assert_eq!(Rollouts::decode(&mut reader).as_ref(), Ok(&rollouts));
        assert!(reader.finish().is_ok());
        for short in 0..out.len() {
            assert!(Rollouts::decode(&mut Reader::new(&out[..short])).is_err());
        }
        let _was = rollouts.0.get_mut(&shop()).unwrap().rollout.stop();
    }
    for finding in [
        Finding::Onward(3),
        Finding::Failing,
        Finding::Stopped,
        Finding::Everywhere,
    ] {
        let report = Report::new(shop(), 7, finding);
        assert_eq!(Report::decode(&report.encode()), Ok(report.clone()));
        let longer = [report.encode(), vec![0]].concat();
        assert!(Report::decode(&longer).is_err());
    }
    let members = [&2_u32.to_le_bytes()[..], &[1; 8], &[1; 8], &[0; 8]].concat();
    assert_eq!(
        Said::decode(&mut Reader::new(&members)),
        Err(DecodeError::Invalid),
        "one member twice"
    );
}

#[test]
fn a_member_is_heard_from_the_moment_that_a_step_is_over() {
    let mut space = Space::new();
    space.begins(1);
    let mut rollouts = space.ledger.apps().rollouts.clone();
    let Some(Phase::Underway(underway)) = rollouts.of(&shop()).map(Rollout::phase) else {
        panic!("it is on its way");
    };
    let over = underway.over().unwrap().millis();
    let report = Report::new(shop(), 1, Finding::Onward(underway.nth()));
    let mut hears = |at| {
        let heard = rollouts.hear_at((NodeId::new(1), &report), Deadline::from_millis(at));
        heard.is_ok()
    };
    assert_eq!([over - 1, over].map(&mut hears), [false, true]);
}

#[test]
fn two_apps_are_written_in_order() {
    let mut space = Space::new();
    space.begins(1);
    let tracked = space.ledger.apps().rollouts.0[&shop()].clone();
    let one = |app: &str| {
        let mut out = Vec::new();
        Rollouts([(app.parse().unwrap(), tracked.clone())].into())
            .encode(&mut out)
            .unwrap();
        out.split_off(4)
    };
    let both = |first: &str, second: &str| {
        let out = [2_u32.to_le_bytes().to_vec(), one(first), one(second)].concat();
        Rollouts::decode(&mut Reader::new(&out)).map(|rollouts| rollouts.iter().count())
    };
    assert_eq!(both("a", "b"), Ok(2));
    assert_eq!(both("b", "a"), Err(DecodeError::Invalid));
    assert_eq!(both("a", "a"), Err(DecodeError::Invalid));
}
