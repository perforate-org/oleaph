//! Stores on `oleaph-cft` under the deterministic simulator, each
//! reached through its inbox as the network would reach it.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use oleaph_cft::{Ballot, Hard, Incarnation, Journal, Record, Term};
use oleaph_consensus::{Replicated as _, Role, Route};
use oleaph_crypto::NodeSecret;
use oleaph_graph::{Change, Partitions, Vgp};
use oleaph_release::{Course, Release};
use oleaph_shard::{Shard, ShardId, ShardState, SpaceId};
use oleaph_storage::{Command, Deadline, KvState, WriteBatch};
use openraft_rt::AsyncRuntime as _;
use openraft_rt_sim::SimRuntime;
use parking_lot::Mutex;

mod archive;
mod leaving;
mod mending;
mod pledge;

use super::{Inbox, Memberships, Replica, Store};
use crate::backup::Backup;
use crate::backup::archive::library::Find;
use crate::config::Settings;
use crate::error::Error;
use crate::layout::Origin;
use crate::network::rpc::{Message, Response};
use crate::network::{Connection, Failure, Transport};
use crate::replica::Member;
use crate::replica::cft::machine::Held;
use crate::replica::cft::machine::herald::testing::{Heard, install, say};
use crate::snapshot::{SnapshotBytes, SnapshotDir};
use crate::types::testing::peer;
use crate::types::{Flush, NodeId, Peer, Recall};

crate::declare_config!(Test, SimRuntime, moment);

/// Finds no body: the shards of these tests call no app.
const BARE: Find = |_, _| None;

thread_local! {
    /// The moment proposals are stamped with, when a test sets it.
    static MOMENT: Cell<Option<Deadline>> = const { Cell::new(None) };
}

/// The moment the test set, or the wall clock's.
fn moment() -> Deadline {
    MOMENT.get().unwrap_or_else(crate::wall)
}

/// The inboxes of the stores that are up, by node, and every connection
/// made: to whom, reached where.
#[derive(Debug, Clone, Default)]
struct Posts(Arc<Mutex<Wired>>);

#[derive(Debug, Default)]
struct Wired {
    inboxes: BTreeMap<NodeId, Inbox<Test, Posts>>,
    connections: Vec<(NodeId, Peer)>,
}

impl Posts {
    fn connections(&self) -> Vec<(NodeId, Peer)> {
        self.0.lock().connections.clone()
    }
}

impl Transport for Posts {
    type Connection = Post;

    fn connect(&self, target: NodeId, peer: &Peer) -> Post {
        self.0.lock().connections.push((target, peer.clone()));
        Post {
            to: target,
            posts: self.clone(),
        }
    }
}

#[derive(Debug)]
struct Post {
    to: NodeId,
    posts: Posts,
}

impl Connection for Post {
    async fn call(&mut self, message: Message, _deadline: Duration) -> Result<Response, Failure> {
        let message = Message::decode(&message.encode().unwrap()).unwrap();
        let inbox = self.posts.0.lock().inboxes.get(&self.to).cloned();
        let Some(inbox) = inbox else {
            return Err(Failure::Unreachable(io::Error::other("down")));
        };
        Ok(inbox.handle(message))
    }
}

fn id(id: u64) -> NodeId {
    NodeId::new(id)
}

fn member(node: u64) -> Member {
    member_at(node, u16::try_from(node).unwrap())
}

/// `node`, listening on `port`.
fn member_at(node: u64, port: u16) -> Member {
    let addr = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port);
    Member::new(
        id(node),
        NodeSecret::from_seed([u8::try_from(node).unwrap(); 32]),
    )
    .at(addr)
}

fn settings() -> Settings {
    Settings::timed(
        Duration::from_millis(20),
        Duration::from_millis(100)..Duration::from_millis(200),
    )
    .unwrap()
}

/// Stores of `nodes`, each in a directory of its own under `root`.
fn open(root: &tempfile::TempDir, posts: &Posts, nodes: &[u64]) -> Vec<Store<Test, Posts>> {
    let mut stores = Vec::new();
    for &node in nodes {
        stores.push(open_as(root, posts, member(node)));
    }
    stores
}

/// The store of `member`, under `root`.
fn open_as(root: &tempfile::TempDir, posts: &Posts, member: Member) -> Store<Test, Posts> {
    open_with(root, posts, member, settings())
}

/// The store of `member`, under `root`, as `settings` say.
fn open_with(
    root: &tempfile::TempDir,
    posts: &Posts,
    member: Member,
    settings: Settings,
) -> Store<Test, Posts> {
    let dir = root.path().join(member.id().get().to_string());
    let node = member.id();
    let store = Store::open(member, &dir, settings, posts.clone()).unwrap();
    let _former = posts.0.lock().inboxes.insert(node, store.inbox());
    store
}

/// The replica of `shard` that leads, once one does.
async fn leader(stores: &[Store<Test, Posts>], shard: ShardId) -> Arc<Replica<Test>> {
    for _ in 0..500 {
        let leader = stores
            .iter()
            .filter_map(|store| store.inbox().replica(shard))
            .find(|replica| replica.route() == Route::Here);
        if let Some(leader) = leader {
            return leader;
        }
        SimRuntime::sleep(Duration::from_millis(10)).await;
    }
    panic!("nobody leads {shard:?}");
}

/// The value `metrics` gives `name` of shard `shard`.
fn gauge(metrics: &str, name: &str, shard: ShardId) -> Option<u64> {
    let prefix = format!("{name}{{shard=\"{}\"}} ", shard.get());
    metrics
        .lines()
        .find_map(|line| line.strip_prefix(&prefix)?.parse().ok())
}

/// Waits until `store` holds a state of `shard`.
async fn holds(store: &Store<Test, Posts>, shard: ShardId) {
    for _ in 0..500 {
        let held = store.inbox().replica(shard);
        if held.is_some_and(|replica| replica.recall() != Recall::Lost) {
            return;
        }
        SimRuntime::sleep(Duration::from_millis(10)).await;
    }
    panic!("{} never held {shard:?}", store.id());
}

#[test]
fn a_founded_cluster_spreads_its_shards_and_takes_writes() {
    SimRuntime::with_seed(3).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let posts = Posts::default();
        let stores = open(&root, &posts, &[1, 2, 3]);
        let [one, two, three] = stores.as_slice() else {
            panic!("three stores");
        };
        one.keep_in_pages(ShardId::FIRST).unwrap();
        assert!(
            one.replica(ShardId::FIRST).unwrap().is_none(),
            "nothing before the founding"
        );
        let voters = || (1..=3).map(|node| (id(node), peer(node)));
        assert!(matches!(
            one.found(std::iter::empty()),
            Err(Error::NoVoters)
        ));
        one.found(voters()).unwrap();
        assert!(matches!(one.found(voters()), Err(Error::Initialized)));
        let first = one.replica(ShardId::FIRST).unwrap().unwrap();
        assert!(first.is_initialized(), "its seed holds the shard");
        assert_eq!(
            first.status().snapshot(),
            Some(1),
            "the seed is its snapshot"
        );
        assert!(one.replica(ShardId::META).unwrap().is_some());
        assert_eq!(one.replicas().len(), 2);
        for store in [two, three] {
            holds(store, ShardId::FIRST).await;
            holds(store, ShardId::META).await;
        }
        let first_leader = leader(&stores, ShardId::FIRST).await;
        let written = first_leader
            .write(WriteBatch::new().put("k", "v").put("l", "w"))
            .await
            .unwrap();
        assert!(written > 1, "after the seed: {written}");
        let leading = stores
            .iter()
            .find(|store| store.id() == first_leader.id())
            .unwrap();
        let metrics = leading.metrics();
        assert_eq!(
            gauge(&metrics, "oleaph_shard_leader", ShardId::FIRST),
            Some(1),
            "{metrics}"
        );
        assert_eq!(
            gauge(&metrics, "oleaph_shard_keys", ShardId::FIRST),
            Some(2),
            "{metrics}"
        );
        assert!(gauge(&metrics, "oleaph_shard_footprint_bytes", ShardId::FIRST) > Some(2));
        let follows = stores
            .iter()
            .find(|store| store.id() != first_leader.id())
            .unwrap();
        assert_eq!(
            gauge(&follows.metrics(), "oleaph_shard_leader", ShardId::FIRST),
            Some(0)
        );
        let backup = Backup::of(leading).unwrap();
        assert_eq!(backup.shards().count(), 2, "both shards");
        let kept = backup
            .shards()
            .find(|state| state.shard().id() == ShardId::FIRST)
            .unwrap();
        assert_eq!(kept.kv().get(b"k").unwrap().as_deref(), Some(&b"v"[..]));
        assert!(
            one.inbox()
                .replica(ShardId::FIRST)
                .unwrap()
                .read_local(|state| state.kv().checkpointed().is_some()),
            "n1 keeps the first shard in pages"
        );
        assert!(format!("{one:?}").contains("replicas"), "{one:?}");
        lists_each_by_its_own_key(&one.inbox().memberships());
        // A courier connects once to each peer it sends a shard's mail to.
        assert!(posts.connections().len() <= 12, "{:?}", posts.connections());
        for store in stores {
            store.shutdown().unwrap();
        }
        assert_eq!(first.status().role(), Role::Stopped, "its replicas stop");
        drop(first);
        drop(first_leader);
        posts.0.lock().inboxes.clear();
        SimRuntime::sleep(Duration::from_millis(100)).await;
        assert_eq!(Arc::strong_count(&posts.0), 1, "the couriers end");
    });
}

/// Checks that `memberships` holds nodes 1 to 3, and lists each by its own
/// key alone.
fn lists_each_by_its_own_key(memberships: &Memberships<Test>) {
    let nodes = memberships.nodes();
    assert_eq!(
        nodes.keys().copied().collect::<Vec<_>>(),
        [id(1), id(2), id(3)]
    );
    for (node, listed) in &nodes {
        assert!(
            memberships.lists(*node, listed.key().key()),
            "{node} by its key"
        );
    }
    let third = nodes[&id(3)].key().key();
    assert!(!memberships.lists(id(2), third), "by the key of another");
    assert!(!memberships.lists(id(4), third), "a stranger");
}

#[test]
fn a_store_splits_a_shard_it_leads_and_opens_the_new_one() {
    SimRuntime::with_seed(4).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let posts = Posts::default();
        let stores = open(&root, &posts, &[1, 2, 3]);
        let voters = (1..=3).map(|node| (id(node), peer(node)));
        stores[0].found(voters).unwrap();
        let first_leader = leader(&stores, ShardId::FIRST).await;
        let _written = first_leader
            .write(WriteBatch::new().put("a", "1").put("z", "2"))
            .await
            .unwrap();
        let store = stores
            .iter()
            .find(|store| store.id() == first_leader.id())
            .unwrap();
        let right = ShardId::new(7);
        let halves = store.split(ShardId::FIRST, b"m", right).await.unwrap();
        assert_eq!(halves.right().id(), right);
        let new = store
            .replica(right)
            .unwrap()
            .expect("the new shard's replica");
        assert!(new.is_initialized(), "its seed holds the right half");
        assert_eq!(
            new.copied().unwrap().kv().get(b"z").unwrap().as_deref(),
            Some(&b"2"[..])
        );
        let _leads = leader(&stores, right).await;
        for each in stores {
            each.shutdown().unwrap();
        }
    });
}

#[test]
fn a_node_that_moves_is_reached_where_it_moved() {
    SimRuntime::with_seed(5).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let posts = Posts::default();
        let mut stores = open(&root, &posts, &[1, 2, 3]);
        let voters = (1..=3).map(|node| (id(node), peer(node)));
        stores[0].found(voters).unwrap();
        for store in &stores {
            holds(store, ShardId::FIRST).await;
        }
        stores.remove(2).shutdown().unwrap();
        let moved = open_as(&root, &posts, member_at(3, 300));
        let there = moved.inbox();
        let at = member_at(3, 300).reached().unwrap();
        for _ in 0..500 {
            let reached = posts
                .connections()
                .iter()
                .any(|(to, peer)| *to == id(3) && *peer == at);
            if reached {
                break;
            }
            SimRuntime::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            posts
                .connections()
                .iter()
                .any(|(to, peer)| *to == id(3) && *peer == at),
            "the others reach n3 where it listens now"
        );
        drop(there);
        stores.push(moved);
        for store in stores {
            store.shutdown().unwrap();
        }
    });
}

#[test]
fn a_store_founds_a_shard_once() {
    SimRuntime::with_seed(6).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let posts = Posts::default();
        let stores = open(&root, &posts, &[1]);
        let shard = Shard::whole(SpaceId::new(4), ShardId::new(9));
        let store = stores.first().unwrap();
        store
            .found_shard(
                shard.clone(),
                [(id(1), peer(1))],
                Course::first(Release::OURS),
            )
            .unwrap();
        let replica = store.replica(shard.id()).unwrap().expect("its replica");
        assert!(replica.is_initialized());
        assert!(matches!(
            store.found_shard(shard, [(id(1), peer(1))], Course::first(Release::OURS)),
            Err(Error::Initialized)
        ));
        drop(replica);
        for each in stores {
            each.shutdown().unwrap();
        }
    });
}

#[test]
fn a_backup_holds_the_graph_of_a_shard() {
    SimRuntime::with_seed(9).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let posts = Posts::default();
        let stores = open(&root, &posts, &[1]);
        stores[0].found([(id(1), peer(1))]).unwrap();
        let first = leader(&stores, ShardId::FIRST).await;
        let vertex = Change::AddNode {
            vgp: Vgp::new(3),
            labels: Vec::new(),
        };
        let _added = first.replicate(Command::Graph(vertex)).await.unwrap();
        let held = first.machine.read(|state| state.graph().clone());
        assert!(held != Partitions::default(), "the vertex");

        let to = root.path().join("monday");
        Backup::of(&stores[0]).unwrap().write(&to).unwrap();
        let read = Backup::read(&to).unwrap();
        let backed = read
            .shards()
            .find(|state| state.shard().id() == ShardId::FIRST);
        assert!(
            backed.is_some_and(|state| *state.graph() == held),
            "the graph as the replica held it"
        );

        let copy = Backup::copy(&first).unwrap();
        let mut added = Backup::default();
        added.add(&copy).unwrap();
        assert!(
            added.shards().eq(read
                .shards()
                .filter(|state| state.shard().id() == ShardId::FIRST)),
            "a node that holds none of it adds a copy"
        );
        added.add(&copy).unwrap();
        assert_eq!(added.shards().count(), 1, "in the place of the last");
        let short = copy.split_last().unwrap().1;
        assert!(added.add(short).is_err(), "a damaged copy");
        drop(first);
        for store in stores {
            store.shutdown().unwrap();
        }
    });
}

#[test]
fn a_replica_that_crashes_while_it_syncs_every_so_often_comes_back_forgetful() {
    SimRuntime::with_seed(7).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let posts = Posts::default();
        let mut stores = open(&root, &posts, &[1]);
        let shard = Shard::whole(SpaceId::new(4), ShardId::new(9));
        let store = stores.remove(0);
        store
            .found_shard(
                shard.clone(),
                [(id(1), peer(1))],
                Course::first(Release::OURS),
            )
            .unwrap();
        let replica = leader(std::slice::from_ref(&store), shard.id()).await;
        replica.set_flush(Flush::Every(Duration::from_secs(3600)));
        SimRuntime::sleep(Duration::from_millis(100)).await;
        assert_eq!(replica.recall(), Recall::Whole, "it forgot nothing yet");
        drop(replica);
        store.crash().unwrap();
        let again = open_as(&root, &posts, member(1));
        holds(&again, shard.id()).await;
        let back = again.replica(shard.id()).unwrap().unwrap();
        assert_eq!(
            back.recall(),
            Recall::Forgetful,
            "it may have lost what it acknowledged"
        );
        drop(back);
        again.shutdown().unwrap();
    });
}

#[test]
fn a_seed_whose_home_holds_a_snapshot_opens_on_that_snapshot() {
    SimRuntime::with_seed(8).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let posts = Posts::default();
        let stores = open(&root, &posts, &[1]);
        stores[0].found([(id(1), peer(1))]).unwrap();
        let first = leader(&stores, ShardId::FIRST).await;
        let _written = first
            .write(WriteBatch::new().put("a", "1").put("z", "2"))
            .await
            .unwrap();
        // The new shard's home holds a snapshot of its own already, without z.
        let right = ShardId::new(7);
        let shared = &stores[0].shared;
        let own = Shard::whole(SpaceId::new(4), right);
        let own = ShardState::new(own, KvState::default());
        let home = shared.layout.home(right);
        home.enter().unwrap();
        SnapshotDir::open(&home.snapshot())
            .unwrap()
            .store(&SnapshotBytes::encode(&Held::default(), &own).unwrap())
            .unwrap();
        let _halves = first.split(b"m", right).await.unwrap();
        shared.plant().unwrap();
        shared.nursery.sown(right).unwrap();
        let seed = shared.layout.seed_snapshot(right).unwrap();
        let (_, sown) = seed.decode::<Held>(Release::OURS).unwrap();
        assert!(sown.kv().get(b"z").unwrap().is_some(), "the seed holds z");
        let planted = stores[0].replica(right).unwrap().unwrap();
        let state = planted.copied().unwrap();
        assert_eq!(state.kv().get(b"z").unwrap(), None, "its own, not the seed");
        for store in stores {
            store.shutdown().unwrap();
        }
    });
}

/// A lone store whose replica of the first shard split at `m`, "a" on its
/// left and "z" in the shard it returns, whose seed is not planted yet.
async fn split_unplanted(
    root: &tempfile::TempDir,
    posts: &Posts,
) -> (Vec<Store<Test, Posts>>, ShardId) {
    let stores = open(root, posts, &[1]);
    let right = found_and_split(&stores).await;
    (stores, right)
}

/// Founds the lone store of `stores`, and splits its first shard so.
async fn found_and_split(stores: &[Store<Test, Posts>]) -> ShardId {
    stores[0].found([(id(1), peer(1))]).unwrap();
    let first = leader(stores, ShardId::FIRST).await;
    let writes = WriteBatch::new().put("a", "1").put("z", "2");
    let _written = first.write(writes).await.unwrap();
    let right = ShardId::new(7);
    let _halves = first.split(b"m", right).await.unwrap();
    right
}

/// That the lone store's `shard` holds "z" and takes a write, and does
/// both again after a crash.
async fn lasts(
    root: &tempfile::TempDir,
    posts: &Posts,
    stores: Vec<Store<Test, Posts>>,
    shard: ShardId,
) {
    let holds = |replica: &Replica<Test>| {
        let state = replica.copied().unwrap();
        state.kv().get(b"z").unwrap().is_some()
    };
    let planted = leader(&stores, shard).await;
    assert!(holds(&planted), "it opens on the seed");
    let writes = WriteBatch::new().put("y", "3");
    assert!(planted.write(writes).await.is_ok(), "it takes a write");
    for store in stores {
        store.crash().unwrap();
    }
    let reopened = open(root, posts, &[1]);
    let again = leader(&reopened, shard).await;
    assert!(holds(&again), "it comes back with the seed");
    let more = WriteBatch::new().put("x", "4");
    assert!(again.write(more).await.is_ok(), "and goes on taking them");
    for store in reopened {
        store.shutdown().unwrap();
    }
}

#[test]
fn a_shard_that_mail_opens_before_its_seed_is_planted_survives_a_crash() {
    SimRuntime::with_seed(9).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let posts = Posts::default();
        let (stores, right) = split_unplanted(&root, &posts).await;
        {
            // As the inbox does when mail comes for a shard it lacks.
            let shared = &stores[0].shared;
            let _opening = shared.opening.lock();
            let early = shared.open(right).unwrap();
            assert!(!early.is_initialized(), "its seed is not in place");
        }
        stores[0].plant().unwrap();
        lasts(&root, &posts, stores, right).await;
    });
}

#[test]
fn a_replica_that_voted_before_its_seed_was_planted_knows_its_members() {
    SimRuntime::with_seed(10).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let posts = Posts::default();
        let (stores, right) = split_unplanted(&root, &posts).await;
        {
            let log = stores[0].shared.layout.home(right).log();
            let options = oleaph_wal::Options::default();
            let (mut journal, _) = Journal::open(log, options).unwrap();
            let voted = Hard::new(Term::new(3), Some(Ballot::new(id(2), Incarnation::new(0))));
            journal.write([Record::Hard(voted)]).unwrap();
            journal.sync().unwrap();
        }
        stores[0].plant().unwrap();
        lasts(&root, &posts, stores, right).await;
    });
}

/// A crash before a new shard's seed is written loses nothing that the shard
/// took meanwhile: the split applies again as its node starts, whoever leads,
/// and it opens on that and its own log.
#[test]
fn a_shard_that_crashes_before_its_seed_is_written_keeps_its_writes() {
    SimRuntime::with_seed(11).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let posts = Posts::default();
        let mut stores = open(&root, &posts, &[1]);
        stores[0].found([(id(1), peer(1))]).unwrap();
        let first = leader(&stores, ShardId::FIRST).await;
        let writes = WriteBatch::new().put("a", "1").put("z", "2");
        let _written = first.write(writes).await.unwrap();
        let right = ShardId::new(7);
        let _halves = stores[0].split(ShardId::FIRST, b"m", right).await.unwrap();
        let new = leader(&stores, right).await;
        let _more = new.write(WriteBatch::new().put("y", "3")).await.unwrap();
        assert!(stores[0].shared.nursery.sowing(right), "not written yet");
        assert!(stores[0].shared.layout.home(right).lacks_state());
        drop((first, new));
        stores.remove(0).crash().unwrap();
        let reopened = open(&root, &posts, &[1]);
        let back = reopened[0].inbox().replica(right);
        assert!(back.is_some(), "it opens at once, before anybody leads");
        drop(back);
        lasts(&root, &posts, reopened, right).await;
        let again = open(&root, &posts, &[1]);
        let state = leader(&again, right).await.copied().unwrap();
        for key in ["x", "y", "z"] {
            assert!(state.kv().get(key.as_bytes()).unwrap().is_some(), "{key}");
        }
        for store in again {
            store.shutdown().unwrap();
        }
    });
}

/// The shard of an early split stored a state of its own since. As its node
/// starts, a later split of the same shard applies again, for a half that has
/// no state yet, and so does the early one: its half opens on its own state,
/// not on the one that the split makes, which its log does not go back to.
#[test]
fn a_half_with_a_state_of_its_own_opens_on_it_though_its_split_applies_again() {
    SimRuntime::with_seed(11).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let posts = Posts::default();
        let (mut stores, early) = split_unplanted(&root, &posts).await;
        stores[0].shared.nursery.sown(early).unwrap();
        stores[0].plant().unwrap();
        let half = leader(&stores, early).await;
        let _more = half.write(WriteBatch::new().put("y", "3")).await.unwrap();
        let home = stores[0].shared.layout.home(early);
        let file = home.snapshot().join("snapshot");
        let length = || std::fs::metadata(&file).unwrap().len();
        let seed = length();
        half.compact();
        for _ in 0..500 {
            if length() == seed {
                SimRuntime::sleep(Duration::from_millis(10)).await;
            }
        }
        assert_ne!(length(), seed, "it has an image of its own");
        let late = ShardId::new(8);
        let split = stores[0].split(ShardId::FIRST, b"b", late).await;
        assert!(split.is_ok(), "{split:?}");
        let new = leader(&stores, late).await;
        assert!(stores[0].shared.layout.home(late).lacks_state());
        drop((half, new));
        stores.remove(0).crash().unwrap();
        let reopened = open(&root, &posts, &[1]);
        let state = leader(&reopened, early).await.copied().unwrap();
        for key in ["y", "z"] {
            assert!(state.kv().get(key.as_bytes()).unwrap().is_some(), "{key}");
        }
        for store in reopened {
            store.shutdown().unwrap();
        }
    });
}

#[test]
fn a_seed_in_pages_is_planted_before_its_replica_opens() {
    SimRuntime::with_seed(14).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let posts = Posts::default();
        let stores = open(&root, &posts, &[1]);
        stores[0].keep_in_pages(ShardId::FIRST).unwrap();
        let right = found_and_split(&stores).await;
        let shared = &stores[0].shared;
        shared.nursery.sown(right).unwrap();
        let open = stores[0].inbox().replica(right);
        assert!(open.is_none(), "written before it opens");
        stores[0].plant().unwrap();
        lasts(&root, &posts, stores, right).await;
    });
}

#[test]
fn a_seed_is_written_though_nothing_asks_for_it() {
    SimRuntime::with_seed(15).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let posts = Posts::default();
        let (stores, right) = split_unplanted(&root, &posts).await;
        let home = stores[0].shared.layout.home(right);
        for _ in 0..500 {
            SimRuntime::sleep(Duration::from_millis(10)).await;
            if home.holds_state() {
                break;
            }
        }
        assert!(home.holds_state(), "some time after the split");
        lasts(&root, &posts, stores, right).await;
    });
}

#[test]
fn a_shard_that_opened_before_its_seed_was_written_takes_it_as_its_own() {
    SimRuntime::with_seed(13).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let posts = Posts::default();
        let (stores, right) = split_unplanted(&root, &posts).await;
        stores[0].plant().unwrap();
        let _new = leader(&stores, right).await;
        let shared = &stores[0].shared;
        assert!(shared.layout.home(right).lacks_state(), "not written yet");
        shared.nursery.sown(right).unwrap();
        stores[0].plant().unwrap();
        assert!(!shared.layout.home(right).is_unseeded(), "it is its own");
        lasts(&root, &posts, stores, right).await;
    });
}

/// A replica whose log starts after a state that is not there, and that
/// nothing here makes again, holds nothing to answer with.
#[test]
fn a_shard_without_the_state_its_log_starts_after_takes_no_mail() {
    SimRuntime::with_seed(12).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let posts = Posts::default();
        let layout = crate::layout::Layout::open(&root.path().join("1")).unwrap();
        let (shard, by) = (ShardId::new(7), ShardId::new(5));
        let split = Origin::new(by, oleaph_cft::Index::new(3));
        layout.home(shard).unseeded(split).unwrap();
        let stores = open(&root, &posts, &[1]);
        assert!(stores[0].replicas().is_empty(), "it stays closed");
        let mail = stores[0].shared.recipient(shard);
        let refused = matches!(mail, Err(Error::NoReplica { shard: of }) if of == shard);
        assert!(refused, "to mail too");
        for store in stores {
            store.shutdown().unwrap();
        }
    });
}

#[test]
fn what_an_app_publishes_is_passed_on_by_the_leader_once_in_order() {
    SimRuntime::with_seed(11).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let posts = Posts::default();
        let mut stores = open(&root, &posts, &[1]);
        stores[0].found([(id(1), peer(1))]).unwrap();
        let heard = Arc::new(Heard::default());
        stores[0].herald_with(Arc::<Heard>::clone(&heard));
        let first = leader(&stores, ShardId::FIRST).await;
        let _installed = first.propose(install()).await.unwrap();
        for said in ["a", "b", "c"] {
            let _published = first.propose(say(said)).await.unwrap();
        }
        assert_eq!(heard.so_far(), ["a", "b", "c"]);
        drop(first);
        stores.pop().unwrap().crash().unwrap();
        // It applies its log again as it leads, which publishes nothing.
        let reopened = open(&root, &posts, &[1]);
        let again = Arc::new(Heard::default());
        reopened[0].herald_with(Arc::<Heard>::clone(&again));
        let leading = leader(&reopened, ShardId::FIRST).await;
        let _published = leading.propose(say("d")).await.unwrap();
        assert_eq!(again.so_far(), ["d"], "only what is new");
    });
}
