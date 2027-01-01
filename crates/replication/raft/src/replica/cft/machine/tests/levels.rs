//! A shard goes from one release to the next by its log, and back.

use oleaph_cft::{FastId, Index, Machine as _};
use oleaph_levels::{Course, Release, Step};
use oleaph_shard::{Applied, ShardId};

use super::super::{Held, ShardMachine};
use super::{Keys, Replica, SHARD, fast_of, filled, keys, put, split};
use crate::layout::Layout;
use crate::replica::cft::order::Order;

const FIRST: Course = Course::first(Release::OURS);

/// The release after this one.
fn next() -> Release {
    Release::of(FIRST.level().next())
}

/// A replica that runs the release after this one.
fn replica(keys: Keys) -> Replica {
    let replica = Replica::new(keys);
    let layout = replica.layout.clone().of(next());
    Replica { layout, ..replica }
}

fn take(machine: &mut ShardMachine, index: u64, course: Course) {
    let order = Order::Course(course).encode().unwrap();
    assert!(machine.apply(Index::new(index), &order).is_ok());
}

/// A command as the level after the first would write it: what comes after
/// its first byte is of this one.
fn later(key: &[u8]) -> Vec<u8> {
    let mut order = put(key);
    order[9] = order[9].checked_add(1).unwrap();
    order
}

#[test]
fn a_shard_takes_each_course_once_and_none_that_comes_late() {
    let replica = replica(Keys::InMemory);
    let mut machine = filled(&replica, 1);
    let raised = FIRST.then(Step::Raise).unwrap();
    let lowered = raised.then(Step::Lower).unwrap();
    take(&mut machine, 4, raised);
    assert_eq!(machine.course(), raised);
    take(&mut machine, 5, lowered);
    take(&mut machine, 6, raised);
    assert_eq!(machine.course(), lowered, "the raise came late");
    assert_eq!(machine.applied(), Index::new(6), "it goes on");
}

#[test]
fn a_replica_of_the_release_before_stops_ahead_of_a_raise() {
    let replica = Replica::new(Keys::InPages);
    let mut machine = filled(&replica, 2);
    let raise = Order::Course(FIRST.then(Step::Raise).unwrap())
        .encode()
        .unwrap();
    assert!(machine.apply(Index::new(5), &raise).is_err());
    assert_eq!(
        (machine.applied(), machine.course()),
        (Index::new(4), FIRST)
    );
    assert_eq!(keys(&machine).kv().len(), Ok(2), "what it held is there");
}

#[test]
fn a_command_of_a_later_form_changes_nothing_until_the_level_has_it() {
    let replica = replica(Keys::InMemory);
    let mut machine = filled(&replica, 1);
    let id = FastId::new(1, 1);
    let refused = machine.apply(Index::new(4), &later(b"x"));
    assert!(matches!(refused, Ok(Applied::Misrouted(_))), "{refused:?}");
    let fast = machine.apply_fast(Index::new(5), &fast_of(id, &later(b"x")));
    assert!(matches!(fast, Ok(Applied::Misrouted(_))), "{fast:?}");
    assert!(!machine.holds(id));
    assert_eq!(keys(&machine).kv().len(), Ok(1));
    take(&mut machine, 6, FIRST.then(Step::Raise).unwrap());
    let applied = machine.apply(Index::new(7), &later(b"x"));
    assert!(matches!(applied, Ok(Applied::Data(_))), "{applied:?}");
    assert_eq!(keys(&machine).kv().len(), Ok(2));
}

#[test]
fn a_shard_that_a_split_makes_is_on_the_course_of_its_parent() {
    let replica = replica(Keys::InMemory);
    let mut machine = filled(&replica, 4);
    let raised = FIRST.then(Step::Raise).unwrap();
    take(&mut machine, 7, raised);
    let applied = machine.apply(Index::new(8), &split(9).encode().unwrap());
    assert!(matches!(applied, Ok(Applied::Split(_))), "{applied:?}");
    replica.nursery.sown(ShardId::new(9)).unwrap();
    let seed = replica.layout.seed_snapshot(ShardId::new(9)).unwrap();
    let (held, _) = seed.decode::<Held>(next()).unwrap();
    assert_eq!(held.into_applied().1.course(), raised);
    assert!(seed.decode::<Held>(Release::OURS).is_err());
}

/// Its pages, as `release` opens them again.
fn reopened(replica: &Replica, release: Release) -> Option<Course> {
    let layout = Layout::open(replica.root.path()).unwrap().of(release);
    let ground = super::Ground::new(
        layout.home(SHARD),
        replica.nursery.clone(),
        replica.heralds.clone(),
    );
    let machine = ShardMachine::open(ground, SHARD).ok()?;
    Some(machine.course())
}

#[test]
fn a_state_opens_only_on_a_release_that_knows_its_level() {
    for kind in [Keys::InMemory, Keys::InPages] {
        let replica = replica(kind);
        let mut machine = filled(&replica, 2);
        let raised = FIRST.then(Step::Raise).unwrap();
        take(&mut machine, 5, raised);
        super::taken(&mut machine);
        drop(machine);
        assert_eq!(reopened(&replica, Release::OURS), None);
        assert_eq!(reopened(&replica, next()), Some(raised), "nothing is lost");
        let after = Release::of(next().newest().next());
        assert_eq!(reopened(&replica, after), None, "it is not settled");
        let mut again = replica.open();
        take(&mut again, 6, raised.then(Step::Lower).unwrap());
        super::taken(&mut again);
        drop(again);
        let back = reopened(&replica, Release::OURS);
        assert_eq!(back.map(Course::level), Some(FIRST.level()));
    }
}
