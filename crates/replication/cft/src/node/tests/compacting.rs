//! When a replica takes images of its state, and puts them in place of its log.

use super::*;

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
    backlog.imaged();
    assert!(!backlog.due(base, applied, 50), "the image holds all of it");
    backlog.applied(&[0; 49]);
    assert!(!backlog.due(base, applied, 50), "less than the image");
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
