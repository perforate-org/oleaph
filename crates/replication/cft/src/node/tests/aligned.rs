//! Replicas that take their images at the same index, so that one that lacks
//! it has it from all of them.

use super::fetching::{Stopped, leading};
use super::*;
use crate::image::{Chunk, Footprint};
use crate::log::Base;
use crate::message::Append;
use crate::node::compaction::{Backlog, FOLLOWS, LEADS, Plan};
use crate::position::Position;

/// The leader of term 4 has the replica, n1, apply up to `commit` of a log in
/// which each of `commands` follows the founding entry.
fn told(driver: &mut Driver<Wire, Record>, commands: u64, commit: u64) {
    let entry = |n: u64| {
        let command = n.to_le_bytes();
        Entry::new(Term::new(4), Payload::Command(Arc::from(command)))
    };
    let entries = (0..commands).map(entry).collect();
    let prev = Position::new(Index::new(1), Term::ZERO);
    let append = Append::new(Term::new(4), prev, entries, Index::new(commit));
    let incarnation = driver.core.hard().incarnation();
    let message = Message::Append(append.addressed(Some(incarnation)));
    let from = node(2);
    driver.step(Event::Received { from, message }).unwrap();
}

/// Its disk holds all its log, which came at once.
fn synced(driver: &mut Driver<Wire, Record>) {
    driver.step(Event::Synced(WriteId::first())).unwrap();
}

fn images(driver: &Driver<Wire, Record>) -> u64 {
    driver.machine.images.load(Ordering::SeqCst)
}

fn take(term: u64, at: u64) -> Transfer {
    Transfer::Take {
        term: Term::new(term),
        at: Index::new(at),
    }
}

#[test]
fn a_leader_has_all_take_the_image_where_its_log_ends() {
    let (mut driver, posts) = leading();
    let mut propose = || {
        let (_, step) = driver.core.propose([b"write".to_vec()]).unwrap();
        let written = step.writes().last().unwrap().id();
        driver.carry(step).unwrap();
        Event::Synced(written)
    };
    let first = propose();
    let second = propose();
    driver.step(first).unwrap();
    let (applied, last) = (driver.applied, driver.core.last().index());
    assert!(
        applied < last,
        "its disk does not hold the second write yet"
    );
    let _before = transfers(&posts);
    driver.compact().unwrap();
    let (term, at) = (driver.core.term(), last);
    assert_eq!(transfers(&posts), [Transfer::Take { term, at }]);
    assert_eq!(images(&driver), 0, "it has yet to apply the write");
    driver.compact().unwrap();
    assert_eq!(transfers(&posts), [], "it said so");
    driver.step(second).unwrap();
    assert_eq!(images(&driver), 1);
    assert_eq!(driver.core.snapshotted(), last);
    assert!(driver.images.at(driver.core.base().last()).is_some());
}

/// What comes after in its log may commit only once the other holds it, which
/// takes the image first.
#[test]
fn a_leader_takes_the_image_another_waits_for_of_what_it_applied() {
    let (mut driver, posts) = leading();
    write(&mut driver);
    let applied = driver.applied;
    assert!(applied > driver.core.snapshotted());
    let (_, step) = driver.core.propose([b"write".to_vec()]).unwrap();
    driver.carry(step).unwrap();
    driver.compact().unwrap();
    assert_eq!(images(&driver), 0, "it waits for its log to commit");
    let _before = transfers(&posts);
    let (term, base) = (driver.core.term(), driver.core.base());
    driver.images = Images::default();
    driver.offer(node(2), term, &base).unwrap();
    assert_eq!(images(&driver), 1);
    assert_eq!(driver.core.snapshotted(), applied);
    assert_eq!(transfers(&posts), [Transfer::Take { term, at: applied }]);
}

#[test]
fn a_follower_takes_the_image_where_its_leader_says() {
    let (mut driver, _posts) = wired(4);
    driver.transfer(node(2), take(3, 2)).unwrap();
    told(&mut driver, 5, 2);
    synced(&mut driver);
    assert_eq!(images(&driver), 0, "a leader before");
    driver.transfer(node(2), take(4, 4)).unwrap();
    told(&mut driver, 5, 3);
    assert_eq!(images(&driver), 0, "it is not there yet");
    told(&mut driver, 5, 6);
    assert_eq!(driver.applied, Index::new(6));
    assert_eq!(driver.core.snapshotted(), Index::new(4));
    assert_eq!(images(&driver), 1);
    let had = driver.images.at(driver.core.base().last()).is_some();
    assert!(had, "for others to have");
    driver.transfer(node(2), take(4, 5)).unwrap();
    told(&mut driver, 5, 6);
    assert_eq!(images(&driver), 1, "it went past there");
}

#[test]
fn a_follower_whose_leader_says_nothing_takes_its_image_by_itself() {
    let (mut driver, _posts) = wired(4);
    let start = Time::from_millis(10_000);
    driver.clock = Box::new(Stopped::at(start));
    driver.backlog = Backlog::new(Compaction::every(1));
    told(&mut driver, 3, 4);
    synced(&mut driver);
    assert!(driver.due());
    driver.clock = Box::new(Stopped::at(start.after(LEADS - 1)));
    driver.compact_if_due().unwrap();
    assert_eq!(images(&driver), 0, "its leader may say where");
    driver.clock = Box::new(Stopped::at(start.after(LEADS)));
    driver.compact_if_due().unwrap();
    assert_eq!(images(&driver), 1);
    assert_eq!(driver.core.snapshotted(), Index::new(4));
}

#[test]
fn a_follower_says_when_it_is_done_with_its_image() {
    let (mut driver, posts) = wired(4);
    let free = |at| Transfer::Free {
        term: Term::new(4),
        at: Index::new(at),
    };
    told(&mut driver, 6, 4);
    synced(&mut driver);
    assert_eq!(transfers(&posts), []);
    driver.transfer(node(2), take(4, 6)).unwrap();
    assert_eq!(transfers(&posts), [], "it is not there yet");
    told(&mut driver, 6, 6);
    assert_eq!(images(&driver), 1);
    assert_eq!(transfers(&posts), [free(6)]);
    driver.transfer(node(2), take(4, 5)).unwrap();
    assert_eq!(transfers(&posts), [free(6)], "it went past there");
    told(&mut driver, 6, 7);
    assert_eq!(transfers(&posts), []);
    driver.transfer(node(2), take(4, 7)).unwrap();
    assert_eq!(images(&driver), 2, "it stands there, and takes one");
    assert_eq!(transfers(&posts), [free(7)], "once it is done");
    driver.imaging = Some((Index::new(6), driver.machine.hold(Index::new(6)).unwrap()));
    driver.transfer(node(2), take(4, 5)).unwrap();
    assert_eq!(transfers(&posts), [], "it takes one");
}

#[test]
fn a_leader_waits_for_those_that_take_their_last_image() {
    let mut plan = Plan::default();
    let (start, at) = (Time::from_millis(10_000), Index::new(4));
    let both = BTreeSet::from([node(2), node(3)]);
    let follow = |made: &mut Plan, now| made.all_follow(&both, now);
    assert!(follow(&mut plan, start), "nobody takes one");
    plan.told(at, both.clone());
    assert!(plan.lies_in(Index::new(3), at));
    assert!(!follow(&mut plan, start));
    plan.free(node(2), at);
    plan.free(node(3), Index::new(3));
    assert!(!follow(&mut plan, start), "n3 has yet to take it");
    assert!(
        plan.all_follow(&BTreeSet::from([node(2)]), start),
        "n3 went"
    );
    assert!(!follow(&mut plan, start.after(FOLLOWS - 1)));
    assert!(follow(&mut plan, start.after(FOLLOWS)), "it waited enough");
    plan.free(node(3), Index::new(5));
    assert!(follow(&mut plan, start));
}

/// A leader that takes images as `compaction` says, and had n2 take one.
fn awaiting(compaction: Compaction) -> Driver<Wire, Record> {
    let (mut driver, _posts) = leading();
    driver.clock = Box::new(Stopped::at(driver.clock.now()));
    driver.backlog = Backlog::new(compaction);
    driver.plan.told(Index::ZERO, BTreeSet::from([node(2)]));
    driver
}

fn write(driver: &mut Driver<Wire, Record>) {
    write_all(driver, b"write");
}

fn write_all(driver: &mut Driver<Wire, Record>, command: &[u8]) {
    let (_, step) = driver.core.propose([command.to_vec()]).unwrap();
    let written = step.writes().last().unwrap().id();
    driver.carry(step).unwrap();
    driver.step(Event::Synced(written)).unwrap();
}

#[test]
fn a_leader_goes_on_to_its_next_image_once_the_others_have_the_last() {
    let mut driver = awaiting(Compaction::every(1));
    write(&mut driver);
    assert!(driver.due());
    assert_eq!(images(&driver), 0, "n2 takes the last");
    let (term, at) = (driver.core.term(), Index::ZERO);
    let past = Transfer::Free {
        term: Term::ZERO,
        at,
    };
    driver.transfer(node(2), past).unwrap();
    driver.compact_if_due().unwrap();
    assert_eq!(images(&driver), 0, "it said so in another term");
    let free = Transfer::Free { term, at };
    driver.transfer(node(2), free).unwrap();
    driver.compact_if_due().unwrap();
    assert_eq!(images(&driver), 1);
}

#[test]
fn a_leader_waits_for_no_other_once_its_log_is_as_long_as_it_may_be() {
    let mut driver = awaiting(Compaction::every(1).within(10));
    write(&mut driver);
    assert_eq!(images(&driver), 0, "n2 takes the last");
    write(&mut driver);
    assert_eq!(images(&driver), 1);
}

#[test]
fn a_leader_that_is_written_to_no_more_takes_an_image_of_what_it_holds() {
    let rest = Duration::from_millis(20);
    let (mut driver, _posts) = leading();
    driver.backlog = Backlog::new(Compaction::never().at_rest(rest));
    let start = driver.clock.now();
    driver.clock = Box::new(Stopped::at(start));
    write_all(&mut driver, &vec![7; 1 << 20]);
    driver.clock = Box::new(Stopped::at(start.after(19)));
    driver.tick().unwrap();
    assert_eq!(images(&driver), 0, "more may come");
    driver.clock = Box::new(Stopped::at(start.after(20)));
    driver.tick().unwrap();
    assert_eq!(images(&driver), 1);
    driver.tick().unwrap();
    assert_eq!(images(&driver), 1, "nothing came since");
}

/// The image comes from the leader and from the other members that the
/// snapshot names, whom the replica may not know yet.
#[test]
fn a_replica_asks_every_member_for_parts_of_an_image() {
    let (mut driver, posts) = wired(4);
    let members = Members::new([1, 2, 3].map(node).into_iter().collect(), BTreeSet::new());
    let at = Position::new(Index::new(5), Term::new(4));
    let term = Term::new(4);
    let mark = |n: u32| Mark::new(n.to_be_bytes().to_vec());
    let offer = Transfer::Offer {
        term,
        base: Base::new(at, Some((Index::new(1), members))),
        footprint: Footprint::NONE,
        size: 8,
        parts: (1..8).map(mark).collect(),
    };
    driver.transfer(node(2), offer).unwrap();
    let asked = || {
        let asked = posts.try_iter().filter_map(|(to, _, mail)| match mail {
            Mail::Image(Transfer::Want { .. }) => Some(to),
            Mail::Image(_) | Mail::Core(_) | Mail::Likeness(_) | Mail::Strain(_) => None,
        });
        asked.collect::<BTreeSet<NodeId>>()
    };
    assert_eq!(asked(), BTreeSet::from([node(2)]), "how it begins");
    let first = Transfer::Chunk {
        term,
        at,
        after: Mark::START,
        next: Next::Chunk(Chunk::new(mark(1), vec![0]), Rest::Waits),
    };
    driver.transfer(node(2), first).unwrap();
    assert_eq!(asked(), BTreeSet::from([node(2), node(3)]));
}

/// Nor does it ask for more of an image that it went past itself.
#[test]
fn a_replica_lets_go_of_an_image_once_it_takes_a_later_one() {
    let (mut driver, posts) = wired(4);
    let (at, term) = (Position::new(Index::new(5), Term::new(4)), Term::new(4));
    let mark = |n: u32| Mark::new(n.to_be_bytes().to_vec());
    let offer = Transfer::Offer {
        term,
        base: Base::new(at, None),
        footprint: Footprint::NONE,
        size: 8,
        parts: (1..8).map(mark).collect(),
    };
    driver.transfer(node(2), offer).unwrap();
    assert!(!transfers(&posts).is_empty(), "it asks for it");
    told(&mut driver, 5, 6);
    synced(&mut driver);
    driver.compact().unwrap();
    assert_eq!(images(&driver), 1);
    let _before = transfers(&posts);
    let first = Transfer::Chunk {
        term,
        at,
        after: Mark::START,
        next: Next::Chunk(Chunk::new(mark(1), vec![0]), Rest::Waits),
    };
    driver.transfer(node(2), first).unwrap();
    assert_eq!(transfers(&posts), []);
}

#[test]
fn a_plan_is_for_entries_that_the_log_has_and_the_machine_lacks() {
    let mut plan = Plan::default();
    let lies_in = |made: &Plan, applied, last| made.lies_in(Index::new(applied), Index::new(last));
    assert!(!lies_in(&plan, 0, 9), "there is none");
    plan.agreed(Index::new(4));
    assert!(lies_in(&plan, 3, 4));
    assert!(!lies_in(&plan, 4, 5), "it is applied");
    assert!(!lies_in(&plan, 2, 3), "another leader's log is shorter");
}

#[test]
fn a_replica_waits_for_its_leader_anew_for_each_image() {
    let mut plan = Plan::default();
    let start = Time::from_millis(10_000);
    assert!(!plan.ripe(start));
    plan.done();
    let later = start.after(LEADS);
    assert!(!plan.ripe(later), "for the next one");
    assert!(plan.ripe(later.after(LEADS)));
}
