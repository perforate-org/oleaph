//! When a replica takes images of its state, and puts them in place of its log.

use super::*;
use crate::node::Clock;

#[test]
fn a_replica_takes_a_snapshot_when_told_to() {
    let cluster = Cluster::new();
    let handle = |of: &Cluster| of.handles.lock().unwrap()[&node(1)].clone();
    let snapshotted = |of: &Cluster| handle(of).status().unwrap().snapshotted();
    let mut attempts = 0..ATTEMPTS;
    // Its imager takes the image, then the core the snapshot.
    while snapshotted(&cluster) == Index::ZERO {
        assert!(attempts.next().is_some(), "n1 never took a snapshot");
        let _at = cluster.commit(b"one");
        handle(&cluster).compact();
    }
}

#[test]
fn a_replica_told_to_renews_the_image_of_a_snapshot_that_holds_all_it_applied() {
    let cluster = Cluster::new();
    let handle = cluster.handles.lock().unwrap()[&node(1)].clone();
    let machine = &cluster.machines[&node(1)];
    let images = || machine.images.load(Ordering::SeqCst);
    // Its imager takes an image while it goes on: whether `came` holds,
    // asked now and then until it does.
    let within_a_while = |came: &dyn Fn() -> bool| {
        (0..ATTEMPTS).any(|_| {
            handle.renew();
            came() || {
                let _applied = machine.applied_within(HEARSAY / 10, |_| came());
                came()
            }
        })
    };
    let snapshotted = || handle.status().unwrap().snapshotted();
    let at = cluster.commit(b"one");
    assert!(within_a_while(&|| snapshotted() >= at), "never a snapshot");
    let taken = images();
    assert!(within_a_while(&|| images() > taken), "never another image");
    let next = cluster.commit(b"two");
    assert!(snapshotted() < next, "the image was of the same entries");
    assert!(
        within_a_while(&|| snapshotted() >= next),
        "no more snapshots"
    );
}

#[test]
fn compaction_waits_for_its_entries_and_then_for_its_state() {
    let base = Index::new(10);
    let at = |entries: u64| Index::new(10 + entries);
    let every = Compaction::every(4);
    assert!(!every.due(base, at(3), (u64::MAX, 0)), "too few entries");
    assert!(every.due(base, at(4), (0, u64::MAX)), "enough entries");
    let state = Compaction::with_state(4, 100);
    assert!(!state.due(base, at(3), (u64::MAX, 0)), "too few entries");
    assert!(
        !state.due(base, at(4), (49, 50)),
        "fewer bytes than the image"
    );
    assert!(
        state.due(base, at(4), (50, 50)),
        "as many bytes as the image"
    );
    assert!(state.due(base, at(4), (100, 1000)), "the most bytes");
    assert!(!state.due(base, at(4), (99, 1000)), "below the most bytes");
    let enough = state.enough(30);
    assert!(!enough.due(base, at(3), (29, 0)), "too few, and too small");
    assert!(enough.due(base, at(3), (30, 0)), "few, but large enough");
    assert!(
        !enough.due(base, at(3), (49, 50)),
        "large, but smaller than the image"
    );
    assert!(enough.due(base, at(4), (1, 1)), "small, but enough of them");
    let within = state.within(200);
    assert!(!within.due(base, at(3), (199, 0)), "short of the limit");
    assert!(within.due(base, at(3), (200, 1000)), "at the limit");
    assert!(!Compaction::never().due(base, at(u64::MAX - 10), (u64::MAX, 0)));
}

#[test]
fn what_was_logged_counts_from_the_last_image() {
    let (base, applied) = (Index::new(10), Index::new(11));
    let mut backlog = Backlog::new(Compaction::with_state(1, 100));
    backlog.applied(&[0; 50]);
    assert!(backlog.due(base, applied, 50), "as much as the image");
    backlog.imaging();
    backlog.applied(&[0; 49]);
    assert!(backlog.due(base, applied, 50), "it has yet to take it");
    backlog.imaged();
    assert!(!backlog.due(base, applied, 50), "less than the image");
    backlog.applied(&[0; 1]);
    assert!(backlog.due(base, applied, 50), "what came meanwhile counts");
    backlog.restored();
    assert!(!backlog.due(base, applied, 1), "another's holds all of it");
}

#[test]
fn what_is_applied_while_an_image_is_taken_counts_for_the_next() {
    let (base, applied) = (Index::new(10), Index::new(11));
    let at = Time::from_millis;
    let by_bytes = Compaction::with_state(1, 100);
    let mut backlog = Backlog::new(by_bytes.applied_in(Duration::from_millis(30)));
    backlog.applied(&[0; 50]);
    backlog.imaging();
    backlog.applied(&[0; 40]);
    backlog.spent(at(100), at(120));
    backlog.imaged();
    assert!(
        !backlog.due(base, applied, 50),
        "40 bytes, applied in 20 ms"
    );
    let mut longer = backlog.clone();
    backlog.applied(&[0; 10]);
    assert!(backlog.due(base, applied, 50), "as much as the image");
    longer.spent(at(120), at(130));
    assert!(longer.due(base, applied, 50), "it took the longest");
}

#[test]
fn a_replica_rests_once_nothing_came_for_long_enough() {
    let at = Time::from_millis;
    let rest = Duration::from_millis(100);
    let mib = 1_u64 << 20;
    let mut backlog = Backlog::new(Compaction::never().at_rest(rest));
    backlog.applied(&vec![0; (1 << 20) - 1]);
    backlog.spent(at(5), at(10));
    assert!(!backlog.rests(at(1_000), 0), "little");
    backlog.applied(&[0; 1]);
    backlog.spent(at(1_000), at(1_010));
    assert!(!backlog.rests(at(1_109), 0), "it came just now");
    assert!(backlog.rests(at(1_110), mib << 3));
    assert!(!backlog.rests(at(1_110), (mib << 3) + 1), "a large state");
    backlog.restored();
    assert!(!backlog.rests(at(2_000), 0), "nothing is left");

    // One that starts again rests since then.
    let mut again = Backlog::new(Compaction::never().at_rest(rest));
    again.applied(&vec![0; 1 << 20]);
    assert!(!again.rests(at(7_000), 0));
    assert!(again.rests(at(7_100), 0));
    let mut never = Backlog::new(Compaction::never());
    never.applied(&vec![0; 1 << 20]);
    assert!(!never.rests(at(0), 0) && !never.rests(at(u64::MAX), 0));
}

#[test]
fn a_replica_takes_images_as_its_commands_catch_up_with_its_state() {
    // Each command takes 2 bytes, and 14 in the image.
    let images = |compaction| {
        let cluster = Cluster::compacting(compaction);
        for n in 0..60_u8 {
            let _at = cluster.commit(&[b'c', n]);
        }
        cluster.machines[&cluster.leader()]
            .images
            .load(Ordering::SeqCst)
    };
    let growing = images(Compaction::with_state(1, u64::MAX));
    assert!(
        (1..=5).contains(&growing),
        "{growing} images as its state grew"
    );
    let capped = images(Compaction::with_state(1, 4));
    // Every 2 commands, but for those it skips while it takes one.
    assert!(capped >= 10, "{capped} images every 4 bytes of commands");
}

#[test]
fn a_replica_takes_no_image_the_core_could_not_put_in_place() {
    let mut driver = bare_driver();
    assert!(
        driver.core.compactable(driver.applied).is_err(),
        "nothing applied"
    );
    driver.compact().unwrap();
    driver.renew().unwrap();
    assert_eq!(driver.machine.images.load(Ordering::SeqCst), 0);
}

#[test]
fn compaction_waits_no_longer_than_its_commands_may_take_to_apply() {
    let (base, applied) = (Index::new(10), Index::new(11));
    let at = Time::from_millis;
    let slow = Compaction::never().applied_in(Duration::from_millis(30));
    let mut backlog = Backlog::new(slow);
    backlog.applied(&[0; 10]);
    backlog.spent(at(100), at(129));
    assert!(!backlog.due(base, applied, 80), "short of the longest");
    backlog.spent(at(200), at(201));
    assert!(backlog.due(base, applied, 80), "it took the longest");
    assert!(
        !backlog.due(base, applied, 81),
        "less than an eighth of the image"
    );
    backlog.imaging();
    backlog.imaged();
    assert!(!backlog.due(base, applied, 0), "the image holds all of it");
    let mut unbounded = Backlog::new(Compaction::never());
    unbounded.spent(at(0), at(u64::MAX));
    assert!(!unbounded.due(base, applied, 0), "it may take however long");
}

/// A clock that is a millisecond later each time it is read.
#[derive(Debug)]
struct Ticking(AtomicU64);

impl Clock for Ticking {
    fn now(&self) -> Time {
        Time::from_millis(self.0.fetch_add(1, Ordering::SeqCst))
    }
}

#[test]
fn a_replica_counts_how_long_it_applies() {
    let images = |compaction| {
        let mut driver = bare_driver();
        driver.disk = instant_disk();
        driver.clock = Box::new(Ticking(AtomicU64::new(10)));
        driver.backlog = Backlog::new(compaction);
        let elected = driver.core.handle(Event::Tick(Time::from_millis(10)));
        driver.carry(elected).unwrap();
        let committed = driver.core.handle(Event::Synced(WriteId::first()));
        driver.carry(committed).unwrap();
        assert!(driver.applied > Index::ZERO, "nothing applied");
        driver.machine.images.load(Ordering::SeqCst)
    };
    let short = Duration::from_millis(1);
    assert_eq!(images(Compaction::never()), 0);
    assert_eq!(images(Compaction::never().applied_in(short)), 1);
    assert_eq!(images(Compaction::never().applied_in(short * 1000)), 0);
}

#[test]
fn a_replica_that_comes_back_gets_the_log_from_the_leaders_shelf() {
    let flow = Flow::USUAL.shelving(1_000, 2_000).keeping(5_000);
    // A busy machine may elect another leader meanwhile, which has no more
    // than its own log: try again, with others, as a leader puts images off
    // for a while after one was fetched.
    let from_the_shelf = (0..10).any(|_| {
        let mut cluster = Cluster::flowing(Compaction::every(2), flow);
        let _first = cluster.commit(b"first");
        let away = after(cluster.leader());
        cluster.stop(away);
        for n in 0..60 {
            let _at = cluster.commit(&[n; 500]);
        }
        cluster.start(away);
        assert!(cluster.catches_up(away, &[&[59; 500]]));
        cluster.machines[&away].restores.load(Ordering::SeqCst) == 0
    });
    assert!(from_the_shelf, "it took an image each time");
}

#[test]
fn the_log_past_an_image_has_as_much_room_as_it_may_be_long() {
    assert_eq!(Compaction::every(1).within(5).room(), 5);
    assert_eq!(Compaction::every(1).room(), u64::MAX);
    // Those that an image is taken of, and as many that come meanwhile.
    let state = Compaction::with_state(1, 3);
    assert_eq!(state.enough(2).room(), 6);
    assert_eq!(state.enough(4).room(), 8);
    assert_eq!(state.enough(2).within(5).room(), 5);
    assert_eq!(state.within(50).room(), 50, "it waits for more entries");
}
