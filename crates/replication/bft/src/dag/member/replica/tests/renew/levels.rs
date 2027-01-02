//! When a committee that goes on under other keys goes on to the next level too.

use oleaph_levels::{Course, Heading, Level, Pace, Release, Step, Turn};

use super::*;
use crate::committee::Running;
use crate::replica::Terms;

const RAISE: Turn = Turn::Step(Step::Raise);

/// Members that run the release which brought the second level.
const SECOND: Shape = (
    |ledger| ledger.running(Running::new(Release::of(Level::FIRST.next()))),
    |config| config,
);

/// The same, where the level stays until told otherwise.
const HELD: Shape = (
    |ledger| {
        let first = Heading::new(Course::settled_on(Level::FIRST));
        SECOND.0(ledger.on(Terms::first().on(first.at(Pace::Held))))
    },
    |config| config,
);

/// The same as [`SECOND`], of members that run it only since now.
const LATELY: Shape = (
    |ledger| {
        let running = Running::new(Release::of(Level::FIRST.next()));
        ledger.running(running.told_from(Time::new(1_000_000)))
    },
    |config| config,
);

/// `cluster`, whose fourth member starts again as `shape` has it.
fn but_for_the_fourth(mut cluster: Cluster, shape: Shape) -> Cluster {
    drop(cluster.replicas.pop());
    let fourth = open(&cluster.dirs[3], 4, &cluster.net, shape);
    cluster.replicas.push(fourth);
    cluster.carry();
    cluster
}

//= docs/bft.md#levels
//# Once every member told that it knows the next one, `renew` prints `level raise`
#[test]
fn a_committee_whose_members_all_know_the_next_level_goes_on_to_it() {
    let cluster = Cluster::shaped(SECOND);
    let next = cluster.renewed(&[1, 2, 3, 4]);
    assert_eq!(next, change(&[1, 2, 3, 4]).turning(RAISE));
    let runs = |member| cluster.replica(1).runs(NodeId::new(member));
    let second = Release::of(Level::FIRST.next());
    assert_eq!([1, 4, 5].map(runs), [Some(second), Some(second), None]);
    made(&cluster, &[1, 2, 3], &next);
    for node in 1..=4 {
        let replica = cluster.replica(node);
        assert_eq!(replica.epoch(), Epoch::new(1), "{node}");
        let course = replica.terms().course();
        assert_eq!(course.level(), Level::FIRST.next(), "{node}");
        assert!(course.is_trying(), "nothing settles it by itself");
    }
    let mut waited = cluster.put(1, put(9, "after", b"1"));
    let became = cluster.settle(&mut waited, &[1, 2, 3]);
    assert!(matches!(became, Settled::Applied(_)), "{became:?}");
}

#[test]
fn the_level_stays_unless_every_member_of_the_next_committee_knows_the_next() {
    let plain = change(&[1, 2, 3, 4]);
    let old = but_for_the_fourth(Cluster::shaped(SECOND), PLAIN);
    assert_eq!(old.renewed(&[1, 2, 3, 4]), plain, "one runs the one before");
    let level = Level::FIRST.next();
    let raise = plain.clone().turning(RAISE);
    let unknown = Rejection::Unknown(level);
    assert_eq!(old.replica(4).endorse(&raise), Err(unknown), "nor says so");
    assert!(
        old.replica(1).endorse(&raise).is_ok(),
        "as its operator does"
    );
    let lately = but_for_the_fourth(Cluster::shaped(SECOND), LATELY);
    assert_eq!(lately.renewed(&[1, 2, 3, 4]), plain, "it may still go back");
    // One that joins said nothing yet.
    let joined = Cluster::shaped(SECOND).renewed(&[1, 2, 3, 5]);
    assert_eq!(joined.turn(), None, "{joined:?}");
    assert_eq!(
        Cluster::new().renewed(&[1, 2, 3, 4]),
        plain,
        "none knows it"
    );
}

#[test]
fn a_level_that_is_held_goes_up_only_as_the_operators_say() {
    let cluster = Cluster::shaped(HELD);
    let plain = change(&[1, 2, 3, 4]);
    assert_eq!(cluster.renewed(&[1, 2, 3, 4]), plain);
    let raise = plain.clone().turning(RAISE);
    assert_eq!(cluster.replica(1).renewed(&raise), Some(raise.clone()));
    let replica = cluster.replica(1);
    let heading = replica.terms().heading();
    for turn in [
        Turn::Step(Step::Settle),
        Turn::Step(Step::Lower),
        Turn::Pace(Pace::Held),
    ] {
        let refused = replica.endorse(&plain.clone().turning(turn));
        assert_eq!(refused, Err(Rejection::OffCourse(heading)), "{turn}");
    }
    made(&cluster, &[1, 2, 3], &raise);
    let after = cluster.replica(1).terms().heading();
    assert_eq!(after, heading.turned(RAISE).unwrap());
}
