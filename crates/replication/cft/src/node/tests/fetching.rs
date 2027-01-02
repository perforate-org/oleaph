//! A replica whose image another fetches.

use super::*;
use crate::image::Imaging as _;
use crate::image::{Footprint, Transfer};
use crate::log::Base;
use crate::node::Clock;
use crate::node::compaction::{Backlog, FETCHES};
use crate::node::imager::{Busy, Imager, Job};

/// A clock that stands still.
#[derive(Debug)]
pub(super) struct Stopped(Time);

impl Stopped {
    /// At `now`.
    pub(super) const fn at(now: Time) -> Self {
        Self(now)
    }
}

impl Clock for Stopped {
    fn now(&self) -> Time {
        self.0
    }
}

#[test]
fn a_replica_keeps_its_image_while_another_fetches_it() {
    let (mut driver, _posts) = wired(4);
    let start = Time::from_millis(10_000);
    driver.clock = Box::new(Stopped(start));
    driver.backlog = Backlog::new(Compaction::every(1));
    hold_leaders_image(&mut driver);
    let size = driver.images.size();
    driver.applied = Index::new(9);
    assert!(driver.due(), "nobody fetches it");
    let want = Transfer::Want {
        term: Term::new(4),
        at: crate::position::Position::new(Index::new(5), Term::new(4)),
        footprint: Footprint::NONE,
        span: all(),
        holds: Vec::new(),
    };
    driver.transfer(node(2), want).unwrap();
    assert!(!driver.due(), "the next would take its place");
    // As it stands once so many bytes of commands came since.
    let logging = |compaction, bytes: u64| {
        let mut backlog = Backlog::new(compaction);
        backlog.fetched(start);
        backlog.applied(&vec![0; usize::try_from(bytes).unwrap()]);
        backlog
    };
    let every = Compaction::every(1);
    driver.backlog = logging(every, size - 1);
    assert!(!driver.due(), "fewer bytes than the image");
    driver.backlog = logging(every, size);
    assert!(driver.due(), "it is not fetched as fast as it changes");
    driver.backlog = logging(every.within(2), 1);
    assert!(!driver.due(), "the log may be longer");
    driver.backlog = logging(every.within(1), 1);
    assert!(driver.due(), "the log is as long as it may be");
    driver.backlog = logging(every, 1);
    driver.clock = Box::new(Stopped(start.after(FETCHES - 1)));
    assert!(!driver.due(), "it may ask for more");
    driver.clock = Box::new(Stopped(start.after(FETCHES)));
    assert!(driver.due(), "it gave up");
}

#[test]
fn a_replica_goes_on_while_the_image_it_is_to_offer_is_taken() {
    let (mut driver, posts) = wired(4);
    let (images, handed) = mpsc::channel();
    driver.imager = Imager::Thread(Some(images), Busy::Idle);
    let base = Base::default();
    driver.offer(node(2), Term::new(4), &base).unwrap();
    driver.offer(node(3), Term::new(4), &base).unwrap();
    assert!(transfers(&posts).is_empty(), "it has none yet");
    driver.imager.close();
    let mut taken: Vec<_> = handed
        .try_iter()
        .map(|job| match job {
            Job::Image(imaging) => imaging.take().unwrap(),
            Job::Upkeep(_) => panic!("it has nothing to keep up"),
        })
        .collect();
    assert_eq!(taken.len(), 1, "one image does for both");
    driver.imaged(taken.remove(0)).unwrap();
    driver.offer(node(2), Term::new(4), &base).unwrap();
    assert!(matches!(
        transfers(&posts).as_slice(),
        [Transfer::Offer { .. }]
    ));
}

/// n1 leads, and applied and committed all it proposed. n2 is a learner.
pub(super) fn leading() -> (Driver<Wire, Record>, mpsc::Receiver<Post>) {
    let (mut driver, posts) = wired(1);
    let voters = std::iter::once(node(1)).collect();
    let members = Members::new(voters, std::iter::once(node(2)).collect());
    driver.core = Core::recover(
        Config::new(node(1), Patience::new(1, 2), 1, 1),
        crate::core::Hard::new(Term::new(3), None),
        Base::default(),
        vec![Entry::new(Term::ZERO, Payload::Change(members))],
    );
    driver.step(Event::Tick(Time::from_millis(10))).unwrap();
    (driver, posts)
}

/// Has the replica commit a write and take an image, and returns whose.
fn next(driver: &mut Driver<Wire, Record>) -> Base {
    let (_, step) = driver.core.propose([b"write".to_vec()]).unwrap();
    let written = step.writes().last().unwrap().id();
    driver.carry(step).unwrap();
    driver.step(Event::Synced(written)).unwrap();
    driver.compact().unwrap();
    driver.core.base()
}

/// Has the core send n2 the snapshot `base`, whose first chunk n2 asks for.
fn give(driver: &mut Driver<Wire, Record>, base: &Base) {
    let term = driver.core.term();
    driver.offer(node(2), term, base).unwrap();
    let want = Transfer::Want {
        term,
        at: base.last(),
        footprint: Footprint::NONE,
        span: all(),
        holds: Vec::new(),
    };
    driver.transfer(node(2), want).unwrap();
}

/// Another replica takes an image while the leader takes the next: it is
/// offered the first again, and sent its chunks, until it holds what that
/// stands for.
#[test]
fn a_replica_goes_on_taking_the_image_before_the_last() {
    let (mut driver, posts) = leading();
    let first = next(&mut driver);
    let _before = transfers(&posts);
    give(&mut driver, &first);
    assert_eq!(transfers(&posts).len(), 3, "an offer, a chunk and the end");
    let second = next(&mut driver);
    assert!(second.last().index() > first.last().index());
    let _between = transfers(&posts);
    give(&mut driver, &first);
    assert_eq!(transfers(&posts).len(), 3, "it is there yet");
    let third = next(&mut driver);
    assert!(third.last().index() > second.last().index());
    let term = driver.core.term();
    let holds = Message::Ack {
        term,
        answer: crate::message::Answer::Holds(first.last().index()),
        stamp: None,
        incarnation: crate::position::Incarnation::default(),
        voice: crate::message::Voice::Counts,
    };
    let from = node(2);
    let message = holds;
    driver.step(Event::Received { from, message }).unwrap();
    driver.tick().unwrap();
    assert!(driver.images.at(first.last()).is_none(), "it has it");
}

/// A follower takes its next image while another replica fetches the last: it
/// keeps that until no one has asked for a while, as no one tells it who does.
#[test]
fn a_follower_keeps_the_image_before_while_it_is_fetched() {
    let (mut driver, _posts) = wired(4);
    assert!(!driver.leads());
    let start = Time::from_millis(10_000);
    driver.clock = Box::new(Stopped(start));
    let (base, image) = leaders_state();
    let later = crate::position::Position::new(Index::new(9), Term::new(4));
    driver.images.renew(base.clone(), image.clone());
    driver.images.follow(Base::new(later, None), image);
    driver.backlog.fetched(start);
    driver.clock = Box::new(Stopped(start.after(FETCHES - 1)));
    driver.stow().unwrap();
    assert!(driver.images.at(base.last()).is_some(), "one fetches it");
    driver.clock = Box::new(Stopped(start.after(FETCHES)));
    driver.stow().unwrap();
    assert!(driver.images.at(base.last()).is_none(), "nobody does");
    assert!(driver.images.at(later).is_some());
}
