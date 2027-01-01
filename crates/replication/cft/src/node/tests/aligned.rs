//! Replicas that take their images at the same index, so that one that lacks
//! it has it from all of them.

use super::fetching::{Stopped, leading};
use super::*;
use crate::image::Chunk;
use crate::log::Base;
use crate::message::Append;
use crate::node::compaction::{Backlog, LEADS, Plan};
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
        size: 8,
        parts: (1..8).map(mark).collect(),
    };
    driver.transfer(node(2), offer).unwrap();
    let asked = || {
        let asked = posts.try_iter().filter_map(|(to, _, mail)| match mail {
            Mail::Image(Transfer::Want { .. }) => Some(to),
            Mail::Image(_) | Mail::Core(_) => None,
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
