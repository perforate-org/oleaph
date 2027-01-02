//! Which level a ledger does commands by, as the changes of its committee say.

use oleaph_levels::{Course, Heading, Level, Pace, Release, Step, Turn};
use oleaph_shard::{Shard, ShardId, ShardState};
use oleaph_storage::SpaceId;

use super::put;
use crate::ChangeCertificate;
use crate::committee::Running;
use crate::fixture::{DOMAIN, Tick, change_to, key, vouchers};
use crate::order::Order;
use crate::rejection::{Fault, Rejection};
use crate::replica::terms::Terms;
use crate::replica::{Ledger, Parted, Settled, reunite};
use crate::view::{Epoch, Time};
use crate::{Endorsement, Vouchers};
use oleaph_consensus::NodeId;

const FIRST: Heading = Heading::new(Course::settled_on(Level::FIRST));
const RAISE: Turn = Turn::Step(Step::Raise);

/// The release that brought the second level.
fn second() -> Running {
    Running::new(Release::of(Level::FIRST.next()))
}

fn on(heading: Heading) -> Ledger {
    let terms = Terms::first().on(heading);
    Ledger::new(ShardState::default())
        .on(terms)
        .running(second())
}

/// The change to the next epoch that takes `turn`, which the members `signers`
/// endorsed.
fn turning(turn: Turn, signers: &[u64]) -> Vec<u8> {
    let change = change_to(1, &[1, 2, 3, 4]).change().clone().turning(turn);
    let sign = |node: &u64| Endorsement::sign(&key(*node), DOMAIN, NodeId::new(*node), &change);
    let endorsed: Vec<_> = signers.iter().map(sign).collect();
    Order::Change(ChangeCertificate::new(change, endorsed)).encode()
}

fn next(committee: &Vouchers) -> Settled {
    Settled::Change(committee.epoch().next().unwrap())
}

#[test]
fn a_shard_goes_on_to_the_level_that_the_change_of_its_committee_says() {
    let all = vouchers();
    let raised = FIRST.turned(RAISE).unwrap();
    let back = raised.turned(Turn::Step(Step::Lower)).unwrap();
    let kept = raised.turned(Turn::Step(Step::Settle)).unwrap();
    let held = FIRST.at(Pace::Held);
    for (from, turn, to) in [
        (FIRST, RAISE, raised),
        (raised, Turn::Step(Step::Lower), back),
        (raised, Turn::Step(Step::Settle), kept),
        (FIRST, Turn::Pace(Pace::Held), held),
        (held, Turn::Pace(Pace::ByItself), FIRST),
        // None that the shard could take, so the epoch ends and no more.
        (FIRST, Turn::Step(Step::Lower), FIRST),
        (raised, RAISE, raised),
    ] {
        let mut ledger = on(from);
        let before = ledger.attested();
        let block = Tick::untimed(vec![turning(turn, &[1, 2, 3]), put("a", "1")]);
        let settled = ledger.apply(&block, &all);
        assert_eq!(settled[0], next(&all), "{turn}");
        assert!(matches!(settled[1], Settled::Applied(_)), "{settled:?}");
        assert_eq!(ledger.terms().heading(), to, "{turn} from {from}");
        assert_eq!(ledger.attested(), ledger.afresh(), "its root tells");
        assert_ne!(ledger.attested(), before);
        let ended = ledger.take_ended().and_then(|change| change.turn());
        assert_eq!((ended, ledger.take_ended()), (Some(turn), None), "once");
    }
}

#[test]
fn the_root_tells_the_level() {
    let raised = FIRST.turned(RAISE).unwrap();
    let blank = || Tick::untimed(Vec::new());
    let roots = [FIRST, FIRST.at(Pace::Held), raised].map(|heading| {
        let mut ledger = on(heading);
        let _settled = ledger.apply(&blank(), &vouchers());
        ledger.attested()
    });
    assert!(roots[0] != roots[1] && roots[1] != roots[2] && roots[0] != roots[2]);
}

#[test]
fn only_the_first_change_that_the_committee_made_counts() {
    let all = vouchers();
    let mut ledger = on(FIRST);
    let few = turning(RAISE, &[1, 2]);
    let refused = ledger.apply(&Tick::untimed(vec![few]), &all);
    assert!(
        matches!(refused[..], [Settled::Refused(Rejection::Short { .. })]),
        "{refused:?}"
    );
    assert_eq!(
        (ledger.terms().heading(), ledger.take_ended()),
        (FIRST, None)
    );
    let hold = turning(Turn::Pace(Pace::Held), &[1, 2, 3]);
    let raise = turning(RAISE, &[1, 2, 3]);
    let settled = ledger.apply(&Tick::untimed(vec![hold, raise]), &all);
    let late = Settled::Refused(Rejection::Ended(Epoch::FIRST));
    assert_eq!(settled, [next(&all), late]);
    assert_eq!(ledger.terms().heading(), FIRST.at(Pace::Held));
}

#[test]
fn a_ledger_stops_where_its_release_does_not_know_the_level() {
    let all = vouchers();
    let raise = turning(RAISE, &[1, 2, 3]);
    let old = Running::new(Release::of(Level::FIRST));
    let mut ledger = on(FIRST).running(old);
    let commands = || [raise.as_slice()].into_iter();
    let stopped = ledger.advance(Time::ZERO, commands(), &all).unwrap_err();
    assert!(Fault::is_ahead(&stopped.into()), "at the change");
    let raised = FIRST.turned(RAISE).unwrap();
    let mut above = on(raised).running(old);
    let nothing = std::iter::empty::<&[u8]>();
    let fault = above.advance(Time::ZERO, nothing, &all).unwrap_err();
    assert!(
        fault.to_string().contains(&raised.course().to_string()),
        "{fault}"
    );
    assert!(Fault::is_ahead(&fault.into()), "after it");
}

#[test]
fn a_shard_from_the_state_of_others_starts_no_earlier_than_they_settled() {
    let whole = |id| Shard::whole(SpaceId::DEFAULT, ShardId::new(id));
    let second = Heading::new(Course::settled_on(Level::FIRST.next()));
    let tried = FIRST.turned(RAISE).unwrap();
    for (theirs, own, goes_on) in [
        (FIRST, FIRST, FIRST),
        (second, FIRST, second),
        (second.at(Pace::Held), FIRST, second),
        (FIRST, second, second),
        // What they held while they tried it, the release before reads.
        (tried, FIRST, FIRST),
    ] {
        let parted: Parted = reunite([on(theirs)]).unwrap();
        let renamed = parted.renamed(whole(9), Terms::first().on(own)).unwrap();
        let ledger = Ledger::born(renamed).unwrap();
        assert_eq!(ledger.terms().heading(), goes_on, "{own} from {theirs}");
    }
}
