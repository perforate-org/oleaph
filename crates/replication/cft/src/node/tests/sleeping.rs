//! The thread of a disk sleeps while nobody waits for what it does.

use std::sync::mpsc;
use std::time::Duration;

use oleaph_wal::{Protection, Signer};

use super::{PATIENCE, asleep};
use crate::core::{Hard, Until, Witnessed};
use crate::log::{Base, Fast, FastId, Testimony};
use crate::node::Syncs;
use crate::node::answer::channel;
use crate::node::disk::{self, Disk, Restart};
use crate::position::{Incarnation, Term};

#[test]
fn a_sleeping_disk_wakes_for_a_job_somebody_waits_for_and_not_for_the_rest() {
    let (jobs, queue) = disk::way();
    let mut disk = Disk::Thread(Some(jobs));
    queue.here();
    let restart = Restart::new(
        Hard::new(Term::ZERO, None),
        (Base::default(), Vec::new()),
        Vec::new(),
        Until::Queued,
    );
    assert!(
        disk.write(None, Some(restart), (Vec::new(), Vec::new()))
            .is_ok()
    );
    assert_eq!(queue.wakes(), 0, "a job nobody waits for wakes no one");
    assert!(disk.pace(Syncs::EachWrite).is_ok());
    assert_eq!(queue.wakes(), 1, "a change of pace wakes it");
    let first = queue.sleeping(PATIENCE).map(|job| job.restarts());
    assert_eq!(first, Ok(true), "it takes the jobs in order");
    assert!(queue.queued().is_some(), "the change is queued after it");
    drop(disk);
}

#[test]
fn a_sleeping_disk_wakes_once_its_period_is_up() {
    let (jobs, queue) = disk::way();
    queue.here();
    assert_eq!(
        queue
            .sleeping(Duration::from_millis(30))
            .map(|job| job.restarts()),
        Err(mpsc::RecvTimeoutError::Timeout),
        "with nothing queued, it syncs what it owes"
    );
    drop(jobs);
}

#[test]
fn a_sleeping_disk_woken_for_no_reason_sleeps_on() {
    let (jobs, queue) = disk::way();
    let mut disk = Disk::Thread(Some(jobs));
    let (slept, woke) = mpsc::channel();
    let _sleeper = std::thread::spawn(move || {
        queue.here();
        std::thread::current().unpark();
        let _told = slept.send(queue.sleeping(PATIENCE).map(|job| job.restarts()));
    });
    assert_eq!(
        woke.recv_timeout(Duration::from_millis(100)),
        Err(mpsc::RecvTimeoutError::Timeout),
        "its period is not up"
    );
    assert!(disk.pace(Syncs::EachWrite).is_ok());
    assert_eq!(woke.recv_timeout(PATIENCE), Ok(Ok(false)), "for a job");
    drop(disk);
}

/// Whether the job `wake` queues on a disk wakes its thread, which then
/// takes it without sleeping on.
fn wakes(wake: impl FnOnce(&mut Disk)) -> bool {
    let (jobs, queue) = disk::way();
    let mut disk = Disk::Thread(Some(jobs));
    queue.here();
    wake(&mut disk);
    let woken = queue.wakes() == 1 && queue.sleeping(PATIENCE).is_ok();
    drop(disk);
    woken
}

#[test]
fn a_sleeping_disk_wakes_for_a_witness_record() {
    let fast = Fast::new(FastId::new(1, 1), [b"k".to_vec()], b"set".to_vec());
    let woken = wakes(|disk| {
        let (answer, _ticket) = channel(&asleep());
        assert!(
            disk.witness(
                Testimony::new(fast, Term::new(1)),
                Witnessed::Recorded {
                    term: Term::new(1),
                    incarnation: Incarnation::new(0),
                },
                answer,
            )
            .is_ok()
        );
    });
    assert!(woken, "its writer waits for the record");
}

#[test]
fn a_sleeping_disk_wakes_for_a_change_of_protection() {
    let woken = wakes(|disk| {
        assert!(
            disk.protect(Protection::Signature(Signer::PostQuantum))
                .is_ok()
        );
    });
    assert!(woken, "the records after it are protected anew");
}

#[test]
fn a_sleeping_disk_wakes_once_the_replica_lets_it_go() {
    let (jobs, queue) = disk::way();
    let (ready, named) = mpsc::channel();
    let (slept, woke) = mpsc::channel();
    let _sleeper = std::thread::spawn(move || {
        queue.here();
        ready.send(()).unwrap();
        let period = PATIENCE.saturating_mul(10);
        let woken = queue.sleeping(period).map(|job| job.restarts());
        let _told = slept.send((woken, queue.wakes()));
    });
    named.recv_timeout(PATIENCE).unwrap();
    drop(Disk::Thread(Some(jobs)));
    assert_eq!(
        woke.recv_timeout(PATIENCE),
        Ok((Err(mpsc::RecvTimeoutError::Disconnected), 1)),
        "woken once to learn the way is gone, not sleeping it out"
    );
}

#[test]
fn a_disk_let_go_with_jobs_queued_takes_them_and_sleeps_no_more() {
    let (jobs, queue) = disk::way();
    let mut disk = Disk::Thread(Some(jobs));
    queue.here();
    let restart = Restart::new(
        Hard::new(Term::ZERO, None),
        (Base::default(), Vec::new()),
        Vec::new(),
        Until::Queued,
    );
    assert!(
        disk.write(None, Some(restart), (Vec::new(), Vec::new()))
            .is_ok()
    );
    assert!(disk.close().is_ok());
    let (slept, woke) = mpsc::channel();
    let _sleeper = std::thread::spawn(move || {
        let first = queue.sleeping(PATIENCE).map(|job| job.restarts());
        let then = queue.sleeping(PATIENCE).map(|job| job.restarts());
        let _told = slept.send((first, then));
    });
    assert_eq!(
        woke.recv_timeout(PATIENCE),
        Ok((Ok(true), Err(mpsc::RecvTimeoutError::Disconnected))),
        "it takes what was queued, then learns the way is gone"
    );
}

#[test]
fn a_restart_of_its_own_snapshot_waits_only_until_it_is_queued() {
    // The disk's thread takes one itself, once a sync lets it commit.
    let (jobs, queue) = disk::way();
    let mut disk = Disk::Thread(Some(jobs));
    let restart = Restart::new(
        Hard::new(Term::ZERO, None),
        (Base::default(), Vec::new()),
        Vec::new(),
        Until::Queued,
    );
    assert!(
        disk.write(None, Some(restart), (Vec::new(), Vec::new()))
            .is_ok()
    );
    let job = queue.queued().unwrap();
    assert!(job.restarts(), "the restart is queued");
    assert!(job.durable().is_none(), "and nobody waits for it");
}
