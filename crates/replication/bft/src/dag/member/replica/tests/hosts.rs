//! What a host does unless it says otherwise, and what the replica tells it.

use std::cell::RefCell;
use std::sync::mpsc;
use std::thread;

use oleaph_hands::Patience;

use super::*;

/// A host with the clock every host has unless it brings its own.
#[derive(Debug)]
struct Idle(SigningKey);

impl Host for Idle {
    fn send(&self, _to: NodeId, _message: &Message) {}

    fn meet(&self, _node: NodeId, _peer: &Peer) {}

    fn parting(&self) -> Parting {
        Parting::new(|parted| parted.tell(Fate::Kept))
    }

    fn post(&self, _space: SpaceId, _posted: &Posted) {}

    fn wake(&self, _round: Round, _after: Duration) {}

    fn caller(&self) -> &SigningKey {
        &self.0
    }
}

#[test]
fn a_host_tells_the_time_of_its_nodes_clock() {
    // The first of December 2026, before this test was written.
    let written = Time::of(SystemTime::UNIX_EPOCH + Duration::from_secs(1_796_083_200));
    let now = Idle(caller()).now();
    assert!(
        now > written,
        "{now} is the present, not {written} or before"
    );
}

thread_local! {
    /// Whom this thread tells of a long wait.
    static TELL: RefCell<Option<mpsc::Sender<()>>> = const { RefCell::new(None) };
}

#[test]
fn whoever_reads_a_ledger_says_that_the_wait_is_long() {
    let cluster = Cluster::new();
    let patience = Patience::new(|wait| {
        TELL.with_borrow(|whom| whom.iter().for_each(|tell| tell.send(()).unwrap()));
        wait();
    });
    let holding = cluster.replica(2).holding.clone().with(patience);
    let (held, holds) = mpsc::channel();
    let (tell, told) = mpsc::channel();
    let heard = thread::scope(|scope| {
        let holding = &holding;
        let holder = scope.spawn(move || {
            let changing = holding.runner();
            held.send(()).unwrap();
            let heard = told.recv_timeout(Duration::from_secs(10));
            drop(changing);
            heard
        });
        holds.recv().unwrap();
        TELL.set(Some(tell));
        assert_eq!(holding.height(), Height::ZERO);
        holder.join().unwrap()
    });
    assert!(heard.is_ok());
}

#[test]
fn a_host_has_a_thread_wait_where_it_is() {
    let mut waits = 0;
    Idle::stall(&mut || waits += 1);
    assert_eq!(waits, 1);
}

#[test]
fn what_learns_of_the_shards_split_off_says_what_it_is() {
    let parting = Idle(caller()).parting();
    assert_eq!(format!("{parting:?}"), "Parting");
}
