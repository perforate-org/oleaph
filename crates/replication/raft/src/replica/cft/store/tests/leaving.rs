//! A store whose replica the members left out removes its state, keeps
//! what the replica must not forget, and takes the shard again only from
//! its leader.

use oleaph_release::{Course, Release};
use std::borrow::Cow;
use std::path::PathBuf;

use super::*;
use crate::types::Progress;

/// Nodes 1 to 4, of which 1 to 3 founded the first shard, "k" written.
async fn founded(root: &tempfile::TempDir, posts: &Posts) -> Vec<Store<Test, Posts>> {
    let stores = open(root, posts, &[1, 2, 3, 4]);
    let voters = (1..=3).map(|node| (id(node), peer(node)));
    stores[0].found(voters).unwrap();
    for store in &stores[..3] {
        holds(store, ShardId::FIRST).await;
    }
    let first = leader(&stores, ShardId::FIRST).await;
    let _written = first.write(WriteBatch::new().put("k", "v")).await.unwrap();
    stores
}

/// Has `node` join the first shard, and waits until it caught up. Returns
/// the leader it caught up with.
async fn joins(stores: &[Store<Test, Posts>], node: u64) -> Arc<Replica<Test>> {
    for _ in 0..500 {
        let leads = leader(stores, ShardId::FIRST).await;
        match leads.progress(id(node)) {
            Progress::CaughtUp => return leads,
            Progress::Stranger => {
                let _joined = leads.add_learner(id(node), peer(node)).await;
            }
            Progress::Voter => panic!("n{node} votes"),
            Progress::Behind { .. } | Progress::Unknown => {}
        }
        SimRuntime::sleep(Duration::from_millis(10)).await;
    }
    panic!("n{node} never caught up");
}

/// Has node 4 vote in place of a follower of the first shard, and that
/// follower ask whether it is left out, until its store let it go: its
/// place among the stores.
async fn replaced(stores: &[Store<Test, Posts>]) -> usize {
    let leads = joins(stores, 4).await;
    let gone = (1..=3).find(|&node| id(node) != leads.id()).unwrap();
    let _changed = leads.replace(id(gone), id(4)).await.unwrap();
    let members = leads.settled_members().unwrap();
    assert!(members.peer(id(gone)).is_none(), "n{gone} left");
    assert!(members.votes(id(4)), "n4 joined");
    let place = usize::try_from(gone).unwrap().saturating_sub(1);
    let left = stores[place].replica(ShardId::FIRST).unwrap().unwrap();
    // It heard of the change that left it out, or did not: who asks for it
    // knows the members.
    for _ in 0..500 {
        left.inquire([1, 2, 3, 4].map(|node| (id(node), peer(node))));
        SimRuntime::sleep(Duration::from_millis(10)).await;
        if stores[place].replica(ShardId::FIRST).unwrap().is_none() {
            return place;
        }
    }
    panic!("n{gone} never heard that it was left out");
}

/// What the home of the first shard on `store` holds besides its log and
/// the mark that it is gone.
fn state(store: &Store<Test, Posts>) -> Vec<PathBuf> {
    let home = store.shared.layout.home(ShardId::FIRST);
    assert!(home.is_cleared(), "it says so");
    let log = home.log();
    assert!(log.is_dir(), "what it must not forget");
    std::fs::read_dir(log.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| *path != log && !path.ends_with("left"))
        .collect()
}

#[test]
fn a_replica_left_out_goes_with_its_state_and_joins_again() {
    SimRuntime::with_seed(21).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let posts = Posts::default();
        let mut stores = founded(&root, &posts).await;
        let gone = replaced(&stores).await;
        assert_eq!(state(&stores[gone]), Vec::<PathBuf>::new(), "all removed");
        let node = stores[gone].id().get();
        // Nor does it come back by itself: the other shard alone does.
        stores.remove(gone).shutdown().unwrap();
        stores.insert(gone, open_as(&root, &posts, member(node)));
        let held = stores[gone].replicas();
        assert_eq!(held.len(), 1, "{held:?}");
        assert_eq!(held[0].shard_id(), ShardId::META);
        drop(held);
        let _caught_up = joins(&stores, node).await;
        let again = stores[gone].replica(ShardId::FIRST).unwrap().unwrap();
        let state = again.copied().unwrap();
        assert_eq!(state.kv().get(b"k").unwrap().as_deref(), Some(&b"v"[..]));
        for store in stores {
            store.shutdown().unwrap();
        }
    });
}

/// A crash may come once the replica dropped its log and before the store
/// removed its state: the state goes as it opens again.
#[test]
fn a_state_left_behind_by_a_crash_goes_as_its_replica_opens() {
    SimRuntime::with_seed(22).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let posts = Posts::default();
        let mut stores = founded(&root, &posts).await;
        let gone = replaced(&stores).await;
        let node = stores[gone].id().get();
        let other = usize::from(gone == 0);
        // Another's state, as its own may have been.
        let held = stores[other].replica(ShardId::FIRST).unwrap().unwrap();
        let kept = SnapshotBytes::encode(&Held::default(), &held.copied().unwrap()).unwrap();
        stores.remove(gone).shutdown().unwrap();
        let home = crate::layout::Layout::open(&root.path().join(node.to_string()))
            .unwrap()
            .home(ShardId::FIRST);
        home.enter().unwrap();
        SnapshotDir::open(&home.snapshot())
            .unwrap()
            .store(&kept)
            .unwrap();
        let again = open_as(&root, &posts, member(node));
        let empty = again.replica(ShardId::FIRST).unwrap().unwrap();
        assert!(!empty.is_initialized(), "it holds no state");
        let read = empty.read_local(|state| state.kv().get(b"k").unwrap().map(Cow::into_owned));
        assert_eq!(read, None, "what it held is gone");
        again.shutdown().unwrap();
        for store in stores {
            store.shutdown().unwrap();
        }
    });
}

/// The same seed again changes nothing for a replica that holds a state.
#[test]
fn a_replica_that_holds_a_state_runs_on_as_its_seed_comes_again() {
    SimRuntime::with_seed(24).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let posts = Posts::default();
        let stores = founded(&root, &posts).await;
        let running = stores[0].replica(ShardId::FIRST).unwrap().unwrap();
        let voters = BTreeMap::from([(id(1), peer(1))]);
        stores[0]
            .shared
            .sow_founding(
                &crate::keys::empty(ShardId::FIRST),
                &voters,
                Course::first(Release::OURS),
            )
            .unwrap();
        stores[0].plant().unwrap();
        let after = stores[0].replica(ShardId::FIRST).unwrap().unwrap();
        assert!(Arc::ptr_eq(&running, &after), "it was not opened again");
        drop((running, after));
        for store in stores {
            store.shutdown().unwrap();
        }
    });
}

/// A node that applies the split that made a shard again, as it restarts,
/// sows the shard's first state again: long gone from there.
#[test]
fn a_seed_plants_nothing_where_the_replica_was_left_out() {
    SimRuntime::with_seed(23).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let posts = Posts::default();
        let stores = founded(&root, &posts).await;
        let gone = replaced(&stores).await;
        let left = &stores[gone];
        let voters = BTreeMap::from([(id(1), peer(1))]);
        let sow = || {
            left.shared
                .sow_founding(
                    &crate::keys::empty(ShardId::FIRST),
                    &voters,
                    Course::first(Release::OURS),
                )
                .unwrap();
            left.plant().unwrap();
            left.replica(ShardId::FIRST).unwrap()
        };
        assert!(sow().is_none(), "the seed is discarded");
        // Mail opens the replica, which holds nothing until the leader
        // sends it something.
        drop(left.shared.recipient(ShardId::FIRST).unwrap());
        let waiting = left.replica(ShardId::FIRST).unwrap().unwrap();
        let after = sow().unwrap();
        assert!(!after.is_initialized(), "and is again");
        assert!(Arc::ptr_eq(&waiting, &after), "it waits on");
        drop((waiting, after));
        for store in stores {
            store.shutdown().unwrap();
        }
    });
}
