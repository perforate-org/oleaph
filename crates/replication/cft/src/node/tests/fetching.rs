//! A replica whose image another fetches.

use super::*;
use crate::image::Transfer;
use crate::node::Clock;
use crate::node::compaction::{Backlog, FETCHES};
use crate::node::imager::{self, Busy, Imager};

/// A clock that stands still.
#[derive(Debug)]
struct Stopped(Time);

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
    let held = leaders_image();
    let size = held.size();
    driver.held = Some(held);
    driver.applied = Index::new(9);
    assert!(driver.due(), "nobody fetches it");
    let want = Transfer::Want {
        term: Term::new(4),
        at: crate::position::Position::new(Index::new(5), Term::new(4)),
        lacks: vec![1],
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
    let base = crate::log::Base::default();
    driver.offer(node(2), Term::new(4), &base).unwrap();
    driver.offer(node(3), Term::new(4), &base).unwrap();
    assert!(transfers(&posts).is_empty(), "it has none yet");
    driver.imager.close();
    let mut taken = Vec::new();
    imager::serve(&handed, |imaged| taken.push(imaged.unwrap()));
    assert_eq!(taken.len(), 1, "one image does for both");
    driver.imaged(taken.remove(0)).unwrap();
    driver.offer(node(2), Term::new(4), &base).unwrap();
    assert!(matches!(
        transfers(&posts).as_slice(),
        [Transfer::Offer { .. }]
    ));
}
