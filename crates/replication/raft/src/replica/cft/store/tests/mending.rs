//! Stores whose disks lose what they held, or fail.

use oleaph_levels::{Course, Release};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fs;
use std::ops::Bound;
use std::path::{Path, PathBuf};
use std::time::Duration;

use oleaph_consensus::{Replicated as _, Route};
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_storage::WriteBatch;
use openraft_rt::AsyncRuntime as _;
use openraft_rt_sim::SimRuntime;

use super::{Posts, Test, holds, id, leader, member, open, open_as, settings};
use crate::error::Error;
use crate::replica::Stop;
use crate::replica::cft::Replica;
use crate::replica::cft::store::{Notice, Store};
use crate::types::Recall;
use crate::types::testing::peer;

/// Three stores, each on a disk of its own, that hold [`ShardId::META`] and
/// [`ShardId::FIRST`].
struct Cluster {
    root: tempfile::TempDir,
    posts: Posts,
    stores: Vec<Store<Test, Posts>>,
}

impl Cluster {
    async fn founded() -> Self {
        let root = tempfile::tempdir().unwrap();
        let posts = Posts::default();
        let stores = open(&root, &posts, &[1, 2, 3]);
        stores[0]
            .found((1..=3).map(|node| (id(node), peer(node))))
            .unwrap();
        for store in &stores {
            holds(store, ShardId::META).await;
            holds(store, ShardId::FIRST).await;
        }
        Self {
            root,
            posts,
            stores,
        }
    }

    /// The directory of `node`'s replica of `shard`.
    fn home(&self, node: u64, shard: ShardId) -> PathBuf {
        let shards = self.root.path().join(node.to_string()).join("shards");
        shards.join(shard.get().to_string())
    }

    /// Leaves the disk of `node`, which is stopped, as it was before the
    /// split that made [`RIGHT`] was applied.
    fn unsplit(&self, node: u64) {
        let root = self.root.path().join(node.to_string());
        for held in ["shards", "seeds", "ran"] {
            let held = root.join(held).join(RIGHT.get().to_string());
            if held.exists() {
                fs::remove_dir_all(held).unwrap();
            }
        }
    }

    fn stop(&mut self, node: u64) {
        let at = self.stores.iter().position(|store| store.id() == id(node));
        let _inbox = self.posts.0.lock().inboxes.remove(&id(node));
        self.stores.remove(at.unwrap()).shutdown().unwrap();
    }

    fn start(&mut self, node: u64) {
        let store = open_as(&self.root, &self.posts, member(node));
        self.stores.push(store);
    }

    fn store(&self, node: u64) -> &Store<Test, Posts> {
        let mut stores = self.stores.iter();
        stores.find(|store| store.id() == id(node)).unwrap()
    }

    /// Writes `keys`, each its own value, to [`ShardId::FIRST`].
    async fn write(&self, keys: &[&str]) {
        for key in keys {
            let leads = leader(&self.stores, ShardId::FIRST).await;
            let _index = leads
                .write(WriteBatch::new().put(*key, *key))
                .await
                .unwrap();
        }
    }

    /// The keys that the leader of [`ShardId::FIRST`] holds, once one leads
    /// and wrote `last`.
    async fn keys_with(&self, last: &str) -> Vec<String> {
        self.write(&[last]).await;
        let leads = leader(&self.stores, ShardId::FIRST).await;
        leads.read_local(|state| {
            let entries = state.kv().range(Bound::Unbounded, Bound::Unbounded);
            entries
                .map(|entry| String::from_utf8(entry.unwrap().0.into_owned()).unwrap())
                .collect()
        })
    }

    /// Whether `shard` has a leader within seconds.
    async fn is_led(&self, shard: ShardId) -> bool {
        for _ in 0..500 {
            let mut held = self
                .stores
                .iter()
                .filter_map(|store| store.inbox().replica(shard));
            if held.any(|replica| replica.route() == Route::Here) {
                return true;
            }
            SimRuntime::sleep(Duration::from_millis(10)).await;
        }
        false
    }

    /// What `node`'s store tells of [`ShardId::FIRST`] until it is mended.
    async fn mended(&self, node: u64) -> Vec<Notice> {
        let mut told = Vec::new();
        for _ in 0..500 {
            told.extend(self.store(node).inbox().mend().unwrap());
            if told.last() == Some(&MENDED) {
                return told;
            }
            SimRuntime::sleep(Duration::from_millis(100)).await;
        }
        panic!("n{node} was not mended: {told:?}");
    }

    /// Waits until `node`'s replica of [`ShardId::FIRST`], which failed,
    /// runs again.
    async fn runs_again(&self, node: u64) {
        let inbox = self.store(node).inbox();
        for _ in 0..500 {
            let told = inbox.mend().unwrap();
            assert_eq!(told, [], "its disk lost nothing");
            if inbox.replica(ShardId::FIRST).is_some_and(|it| it.runs()) {
                assert_eq!(inbox.down(), BTreeMap::new());
                return;
            }
            assert!(inbox.down().contains_key(&ShardId::FIRST));
            SimRuntime::sleep(Duration::from_millis(100)).await;
        }
        panic!("n{node} does not run it again");
    }
}

const MENDED: Notice = Notice::Mended {
    shard: ShardId::FIRST,
};

/// Where `word` is in `held`.
fn word(held: &[u8], word: &[u8]) -> Option<usize> {
    held.windows(word.len()).position(|bytes| bytes == word)
}

/// Changes a byte where `find` says in the first file in `dir` that it finds
/// a place in.
fn damage(dir: &Path, find: impl Fn(&[u8]) -> Option<usize>) {
    for file in fs::read_dir(dir).unwrap() {
        let path = file.unwrap().path();
        let mut held = fs::read(&path).unwrap();
        if let Some(at) = find(&held) {
            held[at] ^= 1;
            fs::write(&path, held).unwrap();
            return;
        }
    }
    panic!("no file in {} holds it", dir.display());
}

/// Two of three nodes hold what was written. One of them comes back from
/// `lose`, which has its disk lose something, while the other is gone: the
/// two left cannot tell what was written, and wait for the third.
fn nothing_written_is_lost_as(seed: u64, lose: impl FnOnce(&Cluster)) {
    SimRuntime::with_seed(seed).block_on(async {
        let mut cluster = Cluster::founded().await;
        cluster.stop(3);
        cluster.write(&["k0", "k1", "k2", "k3"]).await;
        cluster.stop(2);
        lose(&cluster);
        cluster.stop(1);
        cluster.start(3);
        cluster.start(2);
        assert!(
            !cluster.is_led(ShardId::FIRST).await,
            "nobody knows what was written"
        );
        cluster.start(1);
        assert_eq!(
            cluster.keys_with("k4").await,
            ["k0", "k1", "k2", "k3", "k4"]
        );
        holds(cluster.store(2), ShardId::FIRST).await;
        // The one that lost it counts again: any two hold all that is written.
        cluster.stop(1);
        assert_eq!(cluster.keys_with("k5").await.len(), 6);
        for store in cluster.stores {
            store.shutdown().unwrap();
        }
    });
}

//= docs/cluster.md#when-a-disk-loses-data
//# no write that `sync` or `fast` answered is lost as long as the disks of a
//# majority hold what they held.
#[test]
fn a_replica_whose_disk_lost_a_part_of_its_log_has_nobody_lose_what_was_written() {
    nothing_written_is_lost_as(5, |cluster| {
        damage(&cluster.home(2, ShardId::FIRST).join("log"), |held| {
            word(held, b"k1")
        });
    });
}

//= docs/cluster.md#when-a-disk-loses-data
//# no write that `sync` or `fast` answered is lost as long as the disks of a
//# majority hold what they held.
//= docs/cluster.md#when-a-disk-loses-data
//# the replica takes what it lacks from the other nodes.
#[test]
fn a_node_whose_disk_is_new_has_nobody_lose_what_was_written() {
    nothing_written_is_lost_as(6, |cluster| {
        fs::remove_dir_all(cluster.root.path().join("2")).unwrap();
    });
}

//= docs/cluster.md#when-a-disk-loses-data
//# the replica takes what it lacks from the other nodes.
//= docs/cluster.md#when-a-disk-loses-data
//# A state that did not read, or that was not the others', is kept in
//# `shards/<n>/damaged` until the replica is whole.
#[test]
fn a_replica_whose_state_does_not_read_takes_it_from_the_others() {
    SimRuntime::with_seed(5).block_on(async {
        let mut cluster = Cluster::founded().await;
        cluster.write(&["k0", "k1"]).await;
        let follower = cluster.store(2).inbox().replica(ShardId::FIRST).unwrap();
        while follower.read_local(|state| state.kv().len().unwrap()) < 2 {
            SimRuntime::sleep(Duration::from_millis(10)).await;
        }
        follower.compact();
        SimRuntime::sleep(Duration::from_millis(100)).await;
        drop(follower);
        cluster.stop(2);
        let home = cluster.home(2, ShardId::FIRST);
        damage(&home.join("snapshot"), |held| {
            held.starts_with(b"OLRS").then_some(held.len() >> 1)
        });
        cluster.start(2);
        assert!(home.join("damaged").is_dir(), "whoever looks finds it");
        let told = cluster.mended(2).await;
        assert!(
            matches!(told.as_slice(), [Notice::Lost { what, .. }, _] if what.contains("snapshot")),
            "{told:?}"
        );
        assert!(!home.join("damaged").exists(), "nobody needs it");
        cluster.stop(3);
        assert_eq!(cluster.keys_with("k2").await, ["k0", "k1", "k2"]);
    });
}

//= docs/cluster.md#when-a-node-or-a-disk-fails
//# The replicas on it stop, and the others go on.
#[test]
fn a_replica_that_does_not_open_keeps_no_other_from_it_and_opens_once_it_can() {
    SimRuntime::with_seed(5).block_on(async {
        let mut cluster = Cluster::founded().await;
        cluster.stop(2);
        let log = cluster.home(2, ShardId::FIRST).join("log");
        let away = log.with_extension("away");
        fs::rename(&log, &away).unwrap();
        fs::write(&log, "no directory").unwrap();
        cluster.start(2);
        let store = cluster.store(2);
        assert!(store.inbox().replica(ShardId::FIRST).is_none());
        assert!(store.inbox().replica(ShardId::META).is_some(), "the other");
        assert!(store.metrics().contains("oleaph_replicas_down 1\n"));
        let again = store.found([(id(2), peer(2))]);
        assert!(matches!(again, Err(Error::Initialized)), "it holds two");
        let shard = Shard::whole(SpaceId::new(4), ShardId::FIRST);
        let founded = store.found_shard(shard, [(id(2), peer(2))], Course::first(Release::OURS));
        assert!(matches!(founded, Err(Error::Down { .. })), "{founded:?}");
        cluster.write(&["k0"]).await;
        fs::remove_file(&log).unwrap();
        fs::rename(&away, &log).unwrap();
        cluster.runs_again(2).await;
        assert!(store.metrics().contains("oleaph_replicas_down 0\n"));
    });
}

#[test]
fn a_store_none_of_whose_replicas_opens_does_not_open() {
    SimRuntime::with_seed(5).block_on(async {
        let mut cluster = Cluster::founded().await;
        cluster.stop(2);
        for shard in [ShardId::META, ShardId::FIRST] {
            let log = cluster.home(2, shard).join("log");
            fs::remove_dir_all(&log).unwrap();
            fs::write(&log, "no directory").unwrap();
        }
        let dir = cluster.root.path().join("2");
        let opened = Store::<Test, _>::open(member(2), &dir, settings(), cluster.posts.clone());
        assert!(opened.is_err());
    });
}

#[test]
fn a_replica_that_stopped_is_opened_again() {
    SimRuntime::with_seed(5).block_on(async {
        let cluster = Cluster::founded().await;
        cluster.write(&["k0"]).await;
        let leads = leader(&cluster.stores, ShardId::FIRST).await;
        let node = leads.id().get();
        leads.shutdown(Stop::Cleanly).unwrap();
        cluster.runs_again(node).await;
        assert_eq!(cluster.keys_with("k1").await, ["k0", "k1"]);
    });
}

//= docs/cluster.md#when-a-disk-loses-data
//# the replica takes what it lacks from the other nodes.
#[test]
fn a_replica_that_finds_a_page_damaged_as_it_runs_takes_its_state_from_the_others() {
    SimRuntime::with_seed(5).block_on(async {
        let mut cluster = Cluster::founded().await;
        cluster.write(&["k0", "k1"]).await;
        let leads = leader(&cluster.stores, ShardId::FIRST).await;
        let node = leads.id().get();
        drop(leads);
        let pages = cluster.home(node, ShardId::FIRST).join("pages");
        fs::create_dir_all(&pages).unwrap();
        oleaph_wal::loss::spoil(&pages.join("1.overlay"));
        let told = cluster.mended(node).await;
        assert!(
            matches!(told.as_slice(), [Notice::Lost { .. }, _]),
            "{told:?}"
        );
        let still: Vec<_> = cluster.store(node).inbox().mend().unwrap();
        assert!(still.is_empty(), "{still:?}");
        let other = (1..=3).find(|other| *other != node).unwrap();
        cluster.stop(other);
        assert_eq!(cluster.keys_with("k2").await, ["k0", "k1", "k2"]);
    });
}

/// The keys that `replica` holds.
fn held_by(replica: &Replica<Test>) -> Vec<Vec<u8>> {
    replica.read_local(|state| {
        let entries = state.kv().range(Bound::Unbounded, Bound::Unbounded);
        entries.map(|entry| entry.unwrap().0.into_owned()).collect()
    })
}

/// Waits until the replica of [`ShardId::FIRST`] on each of `nodes` holds just
/// `keys`, one after another.
async fn hold_just(cluster: &Cluster, nodes: [u64; 3], keys: &[&str]) {
    for node in nodes {
        let mut held = Vec::new();
        for _ in 0..1_000 {
            let replica = cluster.store(node).inbox().replica(ShardId::FIRST);
            held = replica.map_or_else(Vec::new, |replica| held_by(&replica));
            if held.iter().eq(keys.iter().map(|key| key.as_bytes())) {
                break;
            }
            SimRuntime::sleep(Duration::from_millis(10)).await;
        }
        let expected: Vec<_> = keys.iter().map(|key| key.as_bytes().to_vec()).collect();
        assert_eq!(held, expected, "n{node}");
    }
}

/// The replica on the node that `picks` says, of the leader and another, comes
/// to hold what nobody wrote: it takes the others' state for its own.
fn a_replica_that_went_astray_is_right_again(picks: impl FnOnce(u64, u64) -> u64) {
    SimRuntime::with_seed(5).block_on(async {
        let mut cluster = Cluster::founded().await;
        cluster.write(&["k0", "k1"]).await;
        let leads = leader(&cluster.stores, ShardId::FIRST).await.id().get();
        let follows = (1..=3).find(|it| *it != leads).unwrap();
        let node = picks(leads, follows);
        hold_just(&cluster, [1, 2, 3], &["k0", "k1"]).await;
        let wrong = cluster.store(node).inbox().replica(ShardId::FIRST).unwrap();
        let other = WriteBatch::new().put("k0", "k0").put("k1", "wrong");
        wrong.errs(other).unwrap();
        drop(wrong);
        cluster.write(&["k2"]).await;
        let told = cluster.mended(node).await;
        assert!(
            matches!(told.as_slice(), [Notice::Lost { what, .. }, _] if what.contains("most of the others")),
            "{told:?}"
        );
        hold_just(&cluster, [1, 2, 3], &["k0", "k1", "k2"]).await;
        let right = cluster.store(node).inbox().replica(ShardId::FIRST).unwrap();
        let held = right.read_local(|state| {
            let held = state.kv().get(b"k1").unwrap();
            held.map(Cow::into_owned)
        });
        assert_eq!(held.as_deref(), Some(&b"k1"[..]), "as it was written");
        drop(right);
        for shared in ["damaged", "astray"] {
            let left = cluster.home(node, ShardId::FIRST).join(shared);
            assert!(!left.exists(), "nobody needs {shared}");
        }
        // It counts again, and stays.
        cluster.stop((1..=3).find(|it| *it != node).unwrap());
        cluster.write(&["k3"]).await;
        SimRuntime::sleep(Duration::from_secs(5)).await;
        for store in &cluster.stores {
            assert_eq!(store.inbox().mend().unwrap(), [], "all are alike");
            assert_eq!(store.inbox().down(), BTreeMap::new());
        }
    });
}

//= docs/cluster.md#when-a-node-or-a-disk-fails
//# One that came to something else than most of the others stops, and takes
//# what it lacks from them
#[test]
fn a_follower_that_went_astray_takes_its_state_from_the_others() {
    a_replica_that_went_astray_is_right_again(|_, other| other);
}

//= docs/cluster.md#when-a-node-or-a-disk-fails
//# One that came to something else than most of the others stops, and takes
//# what it lacks from them
#[test]
fn a_leader_that_went_astray_takes_its_state_from_the_others() {
    a_replica_that_went_astray_is_right_again(|leads, _| leads);
}

#[test]
fn a_leader_tells_who_differs_while_nobody_can_tell_who_is_right() {
    SimRuntime::with_seed(5).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let posts = Posts::default();
        let stores = open(&root, &posts, &[1, 2]);
        let voters = [1, 2].map(|node| (id(node), peer(node)));
        stores[0].found(voters).unwrap();
        for store in &stores {
            holds(store, ShardId::FIRST).await;
        }
        let leads = leader(&stores, ShardId::FIRST).await;
        let _index = leads
            .write(WriteBatch::new().put("k0", "k0"))
            .await
            .unwrap();
        SimRuntime::sleep(Duration::from_secs(2)).await;
        assert_eq!(leads.unlike(), [].into(), "they are alike");
        let other = stores.iter().find(|store| store.id() != leads.id());
        let other = other.unwrap().inbox().replica(ShardId::FIRST).unwrap();
        other.errs(WriteBatch::new().put("k0", "wrong")).unwrap();
        let _later = leads
            .write(WriteBatch::new().put("k1", "k1"))
            .await
            .unwrap();
        SimRuntime::sleep(Duration::from_secs(2)).await;
        assert_eq!(leads.unlike(), [other.id()].into());
        assert!(leads.runs() && other.runs(), "either may be right");
        assert_eq!(other.unlike(), [].into(), "only the leader compares");
    });
}

#[test]
fn a_damaged_page_stops_nobody_while_no_other_can_replace_it() {
    SimRuntime::with_seed(5).block_on(async {
        let mut cluster = Cluster::founded().await;
        cluster.write(&["k0"]).await;
        cluster.stop(2);
        cluster.stop(3);
        SimRuntime::sleep(Duration::from_secs(10)).await;
        let pages = cluster.home(1, ShardId::FIRST).join("pages");
        fs::create_dir_all(&pages).unwrap();
        oleaph_wal::loss::spoil(&pages.join("1.overlay"));
        assert!(cluster.store(1).inbox().mend().unwrap().is_empty());
        let held = cluster.store(1).inbox().replica(ShardId::FIRST);
        assert!(held.is_some_and(|replica| replica.runs()), "all there is");
    });
}

//= docs/cluster.md#when-a-disk-loses-data
//# Once a majority runs again, the replica that holds the most leads.
//= docs/cluster.md#when-a-disk-loses-data
//# a replica that the others can still help refuses.
#[test]
fn a_shard_that_lost_most_of_its_disks_goes_on_once_its_operator_gives_them_up() {
    SimRuntime::with_seed(7).block_on(async {
        let mut cluster = Cluster::founded().await;
        cluster.write(&["k0", "k1"]).await;
        let refused = cluster.stores[0].forfeit(ShardId::FIRST);
        assert!(matches!(refused, Err(Error::Unlost { .. })), "{refused:?}");
        for node in [1, 2, 3] {
            cluster.stop(node);
        }
        for node in ["2", "3"] {
            fs::remove_dir_all(cluster.root.path().join(node)).unwrap();
        }
        for node in [1, 2, 3] {
            cluster.start(node);
        }
        assert!(!cluster.is_led(ShardId::FIRST).await, "most disks are gone");
        for node in [2, 3] {
            let store = cluster.store(node);
            store.forfeit(ShardId::FIRST).unwrap();
            let again = store.forfeit(ShardId::FIRST);
            assert!(matches!(again, Err(Error::NoReplica { .. })), "{again:?}");
        }
        for _ in 0..50 {
            for store in &cluster.stores {
                let _notices = store.inbox().mend().unwrap();
            }
            SimRuntime::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(cluster.keys_with("k2").await, ["k0", "k1", "k2"]);
        for node in [2, 3] {
            holds(cluster.store(node), ShardId::FIRST).await;
        }
        cluster.stop(1);
        assert_eq!(cluster.keys_with("k3").await.len(), 4, "all is well");
    });
}

/// The shard that [`split`] makes.
const RIGHT: ShardId = ShardId::new(7);

/// Has [`ShardId::FIRST`] split off [`RIGHT`] at `m`.
async fn split(cluster: &Cluster) {
    cluster.write(&["a", "z"]).await;
    let leads = leader(&cluster.stores, ShardId::FIRST).await;
    let _halves = leads.split(b"m", RIGHT).await.unwrap();
}

/// A node that restarts applies the split of a shard again. Its replica of
/// the new shard, which ran before and is gone from its disk as `lose` says,
/// is not taken for one that the split just made: it may have voted.
fn a_half_that_ran_is_not_new(seed: u64, lose: impl FnOnce(PathBuf)) {
    SimRuntime::with_seed(seed).block_on(async {
        let mut cluster = Cluster::founded().await;
        split(&cluster).await;
        for store in &cluster.stores {
            holds(store, RIGHT).await;
        }
        for node in 1..=3 {
            cluster.stop(node);
        }
        lose(cluster.home(2, RIGHT));
        cluster.start(1);
        cluster.start(2);
        assert!(cluster.is_led(ShardId::FIRST).await, "it lost nothing");
        assert!(!cluster.is_led(RIGHT).await, "the third may know more");
        cluster.start(3);
        assert!(cluster.is_led(RIGHT).await, "two hold all there is");
        for store in cluster.stores {
            store.shutdown().unwrap();
        }
    });
}

#[test]
fn a_half_whose_log_is_gone_is_not_taken_for_a_new_one() {
    a_half_that_ran_is_not_new(20, |home| {
        fs::remove_dir_all(home.join("log")).unwrap();
    });
}

#[test]
fn a_half_whose_home_is_gone_is_not_taken_for_a_new_one() {
    a_half_that_ran_is_not_new(21, |home| fs::remove_dir_all(home).unwrap());
}

/// All nodes lose their power once a split committed, before the shard that it
/// makes ran anywhere: nobody lost anything of it, and it starts.
#[test]
fn a_half_that_ran_nowhere_before_all_stopped_starts() {
    SimRuntime::with_seed(22).block_on(async {
        let mut cluster = Cluster::founded().await;
        split(&cluster).await;
        for store in cluster.stores.drain(..) {
            store.crash().unwrap();
        }
        cluster.posts.0.lock().inboxes.clear();
        for node in 1..=3 {
            cluster.unsplit(node);
        }
        for node in 1..=3 {
            cluster.start(node);
        }
        let leads = leader(&cluster.stores, RIGHT).await;
        let _index = leads.write(WriteBatch::new().put("y", "y")).await.unwrap();
        for store in cluster.stores {
            holds(&store, RIGHT).await;
            let recall = store.inbox().replica(RIGHT).unwrap().recall();
            assert_eq!(recall, Recall::Whole, "n{}", store.id());
            store.shutdown().unwrap();
        }
    });
}
