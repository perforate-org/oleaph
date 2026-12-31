//! Leaders that answer past their shards' clocks.

use std::sync::Arc;
use std::time::Duration;

use oleaph_consensus::{Accepted, FastId, FastPath as _, GivenUp, Replicated as _, Wait};
use oleaph_shard::{Reading, ShardId};
use oleaph_storage::{Deadline, Unsettled, WriteBatch};
use openraft_rt::AsyncRuntime as _;
use openraft_rt_sim::SimRuntime;

use super::{BARE, MOMENT, Posts, Test, holds, id, leader, member, open_with, peer, settings};
use crate::backup::archive::Archive;
use crate::backup::archive::audit::{Audit, Checkup, Verdict};
use crate::replica::cft::Replica;
use crate::replica::cft::store::Store;

/// The moment every node's clock shows, unless a test moves it.
const NOW: Deadline = Deadline::from_millis(1_000);

/// As far as a leader pledges at [`NOW`].
const PLEDGED: Deadline = Deadline::from_millis(1_100);

fn at(moment: Deadline) {
    MOMENT.set(Some(moment));
}

async fn founded(root: &tempfile::TempDir, posts: &Posts) -> Vec<Store<Test, Posts>> {
    at(NOW);
    let settings = settings().trailing(std::num::NonZeroU64::new(1 << 20).unwrap());
    let stores: Vec<_> = (1..=3)
        .map(|node| open_with(root, posts, member(node), settings))
        .collect();
    let voters = (1..=3).map(|node| (id(node), peer(node)));
    stores[0].found(voters).unwrap();
    for store in &stores {
        holds(store, ShardId::FIRST).await;
        holds(store, ShardId::META).await;
    }
    stores
}

fn stop(stores: Vec<Store<Test, Posts>>) {
    for store in stores {
        store.shutdown().unwrap();
    }
}

async fn put(replica: &Replica<Test>, key: &str, value: &str) {
    let written = replica.write(WriteBatch::new().put(key, value)).await;
    let _index = written.unwrap();
}

/// The time the simulation keeps, which [`MOMENT`] does not follow.
fn now() -> <SimRuntime as openraft_rt::AsyncRuntime>::Instant {
    openraft_rt::Instant::now()
}

/// What the clock of `replica`'s shard shows.
fn clock(replica: &Replica<Test>) -> Deadline {
    replica.read_local(|state| state.kv().now())
}

/// What `key` held as of `moment`, once `replica` pledged as much.
async fn as_of(
    replica: &Replica<Test>,
    moment: Deadline,
    key: &str,
) -> Result<Option<Vec<u8>>, Unsettled> {
    let pledged = replica.pledge(moment).await.unwrap();
    let read = |state: Reading<'_, _>| {
        let view = state.pledged(pledged).as_of(moment)?;
        Ok(view.get(key.as_bytes()).unwrap().map(Into::into))
    };
    replica.read(read).await.unwrap()
}

/// Has another node lead the first shard than `former`.
async fn another(stores: &[Store<Test, Posts>], former: &Replica<Test>) -> Arc<Replica<Test>> {
    let next = stores
        .iter()
        .map(Store::id)
        .find(|node| *node != former.id());
    let next = next.unwrap();
    former.hand_over(next).await.unwrap();
    for _ in 0..500 {
        let led = leader(stores, ShardId::FIRST).await;
        if led.id() == next {
            return led;
        }
        SimRuntime::sleep(Duration::from_millis(10)).await;
    }
    panic!("{next} does not lead");
}

#[test]
fn a_leader_answers_as_of_now_and_writes_past_it() {
    SimRuntime::with_seed(21).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let stores = founded(&root, &Posts::default()).await;
        let led = leader(&stores, ShardId::FIRST).await;
        put(&led, "k", "one").await;
        assert_eq!(as_of(&led, NOW, "k").await, Ok(Some("one".into())));
        assert_eq!(clock(&led), NOW, "the clock did not move");
        let log = led.status().last_log;
        assert_eq!(as_of(&led, NOW, "k").await, Ok(Some("one".into())));
        assert_eq!(led.status().last_log, log, "nothing written for it");

        put(&led, "k", "two").await;
        assert_eq!(clock(&led), NOW.next(), "past the answer");
        assert_eq!(as_of(&led, NOW, "k").await, Ok(Some("one".into())), "still");
        assert_eq!(as_of(&led, NOW.next(), "k").await, Ok(Some("two".into())));

        // A write on the fast path is stamped past it too.
        let batch = WriteBatch::new().put("k", "three");
        let write = led.accept(FastId::new(9, 1), GivenUp::default(), batch, Wait::Appended);
        assert!(matches!(write.await, Ok(Accepted::Appended { .. })));
        assert_eq!(as_of(&led, NOW.next(), "k").await, Ok(Some("two".into())));
        let third = NOW.next().next();
        assert_eq!(as_of(&led, third, "k").await, Ok(Some("three".into())));
        drop(led);
        stop(stores);
    });
}

#[test]
fn a_leader_waits_for_a_moment_a_little_ahead_and_for_none_further() {
    SimRuntime::with_seed(22).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let stores = founded(&root, &Posts::default()).await;
        let led = leader(&stores, ShardId::FIRST).await;
        let started = now();
        assert_eq!(led.pledge(PLEDGED).await.unwrap(), PLEDGED);
        assert!(now() >= started + Duration::from_millis(100));
        let none = led.pledge(PLEDGED.next()).await.unwrap();
        assert_eq!(none, Deadline::ZERO);
        let next = id(led.id().get() % 3);
        let other = stores
            .iter()
            .find(|store| store.id() != led.id() && store.id() != next);
        let follower = other.unwrap().replica(ShardId::FIRST).unwrap().unwrap();
        assert!(follower.pledge(NOW).await.is_err(), "it does not lead");
        drop((led, follower));
        stop(stores);
    });
}

#[test]
fn the_next_leader_writes_past_what_the_last_may_have_answered() {
    SimRuntime::with_seed(23).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let stores = founded(&root, &Posts::default()).await;
        let archive = Archive::new(root.path().join("archive"));
        let sent = |now| {
            for store in &stores {
                let _sent = archive
                    .round(store.id(), &store.replicas(), || now)
                    .unwrap();
            }
        };
        let former = leader(&stores, ShardId::FIRST).await;
        put(&former, "k", "one").await;
        sent(NOW);
        assert_eq!(as_of(&former, NOW, "k").await, Ok(Some("one".into())));

        let led = another(&stores, &former).await;
        let started = now();
        put(&led, "k", "two").await;
        assert!(
            now() >= started + Duration::from_millis(100),
            "answered only once its clock is there"
        );
        assert_eq!(clock(&led), PLEDGED.next());
        assert_eq!(as_of(&led, PLEDGED, "k").await, Ok(Some("one".into())));

        // What the archive holds says so too.
        let day = Deadline::from_millis(100_000_000);
        at(day);
        for shard in [ShardId::META, ShardId::FIRST] {
            let last = leader(&stores, shard).await;
            put(
                &last,
                if shard == ShardId::META {
                    "\u{0}"
                } else {
                    "last"
                },
                "",
            )
            .await;
        }
        sent(day);
        for (to, value) in [(PLEDGED, "one"), (PLEDGED.next(), "two")] {
            let backup = archive.rewind(to, BARE).unwrap();
            let state = backup
                .shards()
                .find(|state| state.shard().id() == ShardId::FIRST);
            let held = state.unwrap().kv().get(b"k").unwrap();
            assert_eq!(held.as_deref(), Some(value.as_bytes()), "{to}");
        }
        let audit = Audit::of(archive.clone());
        let Checkup::Checked(check) = audit.check(ShardId::FIRST, BARE).unwrap() else {
            panic!("two bases");
        };
        assert!(
            matches!(check.verdict, Verdict::Sound),
            "{:?}",
            check.verdict
        );
        drop((former, led));
        stop(stores);
    });
}

#[test]
fn a_shard_split_off_starts_past_what_was_answered() {
    SimRuntime::with_seed(24).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let stores = founded(&root, &Posts::default()).await;
        let led = leader(&stores, ShardId::FIRST).await;
        put(&led, "z", "one").await;
        assert_eq!(as_of(&led, NOW, "z").await, Ok(Some("one".into())));
        let right = ShardId::new(7);
        let store = stores.iter().find(|store| store.id() == led.id()).unwrap();
        let _halves = store.split(ShardId::FIRST, b"m", right).await.unwrap();
        let new = leader(&stores, right).await;
        put(&new, "z", "two").await;
        assert_eq!(clock(&new), NOW.next(), "short of what was pledged");
        assert_eq!(as_of(&new, NOW, "z").await, Ok(Some("one".into())));
        drop((led, new));
        stop(stores);
    });
}

/// The leader answers nothing past the moment it stamped a split with before
/// it applied it: the right half writes from that moment on.
#[test]
fn a_leader_that_splits_answers_nothing_later_until_it_did() {
    SimRuntime::with_seed(25).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let stores = founded(&root, &Posts::default()).await;
        let led = leader(&stores, ShardId::FIRST).await;
        put(&led, "z", "one").await;
        assert_eq!(as_of(&led, NOW, "z").await, Ok(Some("one".into())));
        let store = stores.iter().find(|store| store.id() == led.id()).unwrap();
        let split = store.split(ShardId::FIRST, b"m", ShardId::new(7));
        let asked = async {
            let pledged = led.pledge(NOW.next()).await.unwrap();
            assert_eq!(pledged, NOW.next());
            led.read(|state| state.shard().keys().contains(b"z")).await
        };
        let (halves, holds) = futures_util::future::join(split, asked).await;
        assert!(halves.is_ok(), "{halves:?}");
        assert!(!holds.unwrap(), "the right half has it by then");
        drop(led);
        stop(stores);
    });
}
