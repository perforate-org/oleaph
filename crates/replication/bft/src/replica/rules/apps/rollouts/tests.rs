//! The scenarios of `specs/rollout/ledgers.qnt`, on a ledger.

use oleaph_shard::Applied;
use oleaph_storage::{Command, Debut, Manifest, Outcome, Packed};

use super::super::super::fixture::{controlled, shop};
use super::*;
use crate::committee::Endorsement;
use crate::fixture::{DOMAIN, Tick, committee, ingress, key, order, vouchers};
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
    Time::new(second * 1_000_000_000)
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
        let body = LIVE.to_vec();
        space.installs(Install::App { app, body });
        for body in [NEXT, OTHER] {
            space.installs(Install::Part(Packed::plain(body)));
            space.installs(Install::Assembly {
                app: shop(),
                debut: Debut::Trial,
                manifest: Manifest::of(body).0,
            });
        }
        space
    }

    /// What becomes of `order` at the next height, in the same second.
    fn applies(&mut self, order: Vec<u8>) -> Settled {
        let tick = Tick::at(at(self.second), vec![order]);
        self.ledger.apply(&tick, &vouchers()).remove(0)
    }

    /// Passes a height without a command, `seconds` later.
    fn passes(&mut self, seconds: u64) {
        self.second += seconds;
        let _none = self
            .ledger
            .apply(&Tick::at(at(self.second), Vec::new()), &vouchers());
    }

    /// The controller says `install`.
    fn asks(&mut self, install: Install) -> Settled {
        self.nonce += 1;
        let command = Command::Install(install).encode().unwrap();
        let expiry = at(self.second + 60).get();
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
        self.ledger.rollout(&shop()).cloned()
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
        editions(self.ledger.kv(), &shop()).unwrap().clone()
    }

    fn runs(&self, body: &[u8]) -> bool {
        self.editions().live() == digest(body) && self.editions().candidate().is_none()
    }
}

fn begin(turn: u64, body: &[u8]) -> Steer {
    Steer::Begin {
        turn,
        digest: digest(body),
        plan: "5% 10s, 50% 20s".parse().unwrap(),
    }
}

/// `report`, as `member` makes it, signed with the key of `signer`.
fn signed(member: u64, signer: u64, report: &[u8]) -> Vec<u8> {
    let signature = key(signer).sign(&Report::statement(report, DOMAIN));
    let by = Endorsement::new(NodeId::new(member), signature);
    Order::Report(report.to_vec(), by).encode()
}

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
}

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
    space.begins(2);
    assert_eq!(space.step(), Some(0), "a later turn is another");
}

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

    let mut space = through();
    let app = shop();
    let digest = digest(OTHER);
    space.installs(Install::Switch { app, digest });
    assert_eq!(space.phase(), Phase::Through);
    space.agrees(Finding::Stopped);
    assert_eq!(space.phase(), Phase::Stopped);
    assert!(space.runs(OTHER), "a controller chose it since");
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
    space.begins(2);
    space.steers(begin(3, OTHER));
    assert_eq!(space.rollout().unwrap().turn(), 3);
    assert_eq!(space.rollout().unwrap().version(), digest(OTHER));
    assert_eq!(space.step(), Some(0));
    space.installs(Install::Removal(shop()));
    assert_eq!(space.rollout(), None);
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
    assert!(!space.ledger.knows(NodeId::new(1), &report));
    assert_eq!(space.reports(1, Finding::Failing), Settled::Reported);
    assert!(space.ledger.knows(NodeId::new(1), &report));
    assert!(!space.ledger.knows(NodeId::new(2), &report));
    let another = Report::new(shop(), 2, Finding::Failing);
    assert!(!space.ledger.knows(NodeId::new(1), &another));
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
    assert_eq!(apps.rollout(&shop()), space.rollout().as_ref());
}

#[test]
fn members_compare_how_far_the_shards_are() {
    let underway = |nth| {
        let mut underway =
            Underway::new("5% 10s, 25% 10s, 50% 10s".parse().unwrap(), Deadline::ZERO).unwrap();
        for nth in 0..nth {
            let _next = underway.go_on(nth, Deadline::ZERO).unwrap();
        }
        Phase::Underway(underway)
    };
    let of = |turn, body: &[u8], phase| Rollout {
        turn,
        version: digest(body),
        phase,
    };
    let here = of(1, NEXT, underway(1));
    let there = |other: Rollout| here.compared(&[Some(other)]);
    let as_far = Some(Elsewhere::There);
    assert_eq!(here.compared(&[]), as_far, "there is no other shard");
    assert_eq!(there(of(1, NEXT, underway(0))), None);
    assert_eq!(there(of(1, NEXT, underway(1))), as_far);
    assert_eq!(there(of(1, NEXT, underway(2))), as_far);
    assert_eq!(there(of(1, NEXT, Phase::Through)), as_far);
    assert_eq!(there(of(1, NEXT, Phase::Stopped)), Some(Elsewhere::Stopped));
    assert_eq!(here.compared(&[None]), None, "nobody told it");
    for phase in [underway(1), Phase::Through, Phase::Stopped] {
        assert_eq!(there(of(2, NEXT, phase.clone())), None, "of another turn");
        assert_eq!(there(of(1, OTHER, phase)), None, "another version");
    }
    let one = Some(of(1, NEXT, underway(1)));
    assert_eq!(here.compared(&[one.clone(), None]), None, "one of two");
    let stopped = Some(of(1, NEXT, Phase::Stopped));
    let either = here.compared(&[one, None, stopped]);
    assert_eq!(either, Some(Elsewhere::Stopped));

    let here = of(1, NEXT, Phase::Through);
    let there = |phase| here.compared(&[Some(of(1, NEXT, phase))]);
    assert_eq!(there(underway(2)), None, "that one may stop it yet");
    assert_eq!(there(Phase::Through), as_far);
    assert_eq!(there(Phase::Stopped), Some(Elsewhere::Stopped));
}

#[test]
fn rollouts_and_reports_read_as_they_are_written() {
    let mut space = Space::new();
    space.begins(1);
    let _onward = space.reports(1, Finding::Onward(0));
    let _failing = space.reports(2, Finding::Failing);
    let _stopped = space.reports(3, Finding::Stopped);
    let mut rollouts = space.ledger.apps().rollouts.clone();
    let mut check = |phase: Phase| {
        rollouts.0.get_mut(&shop()).unwrap().rollout.phase = phase;
        let mut out = Vec::new();
        rollouts.encode(&mut out).unwrap();
        let mut reader = Reader::new(&out);
        assert_eq!(Rollouts::decode(&mut reader).as_ref(), Ok(&rollouts));
        assert!(reader.finish().is_ok());
        for short in 0..out.len() {
            assert!(Rollouts::decode(&mut Reader::new(&out[..short])).is_err());
        }
    };
    for phase in [space.phase(), Phase::Through, Phase::Stopped] {
        check(phase);
    }
    for finding in [Finding::Onward(3), Finding::Failing, Finding::Stopped] {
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
