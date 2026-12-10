//! Stores on `oleaph-cft` under the deterministic simulator, each
//! reached through its inbox as the network would reach it.

use std::collections::BTreeMap;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use oleaph_consensus::{Replicated as _, Role, Route};
use oleaph_crypto::NodeSecret;
use oleaph_shard::{NamespaceId, Shard, ShardId};
use oleaph_storage::WriteBatch;
use openraft::AsyncRuntime as _;
use openraft_rt_sim::SimRuntime;
use parking_lot::Mutex;

use super::{Inbox, Replica, Store};
use crate::error::Error;
use crate::network::rpc::{Message, Response};
use crate::network::{Connection, Failure, Transport};
use crate::replica::Member;
use crate::types::testing::peer;
use crate::types::{Flush, NodeId, Peer, Recall};

crate::declare_config!(Test, SimRuntime);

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

impl Transport<Test> for Posts {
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

impl Connection<Test> for Post {
    async fn call(
        &mut self,
        message: Message<Test>,
        _deadline: Duration,
    ) -> Result<Response<Test>, Failure> {
        let message = Message::<Test>::decode(&message.encode().unwrap()).unwrap();
        let inbox = self.posts.0.lock().inboxes.get(&self.to).cloned();
        let Some(inbox) = inbox else {
            return Err(Failure::Unreachable(io::Error::other("down")));
        };
        Ok(inbox.handle(message).await)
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

fn settings() -> Arc<openraft::Config> {
    Arc::new(openraft::Config {
        heartbeat_interval: 20,
        election_timeout_min: 100,
        election_timeout_max: 200,
        ..openraft::Config::default()
    })
}

/// Stores of `nodes`, each in a directory of its own under `root`.
async fn open(root: &tempfile::TempDir, posts: &Posts, nodes: &[u64]) -> Vec<Store<Test, Posts>> {
    let mut stores = Vec::new();
    for &node in nodes {
        stores.push(open_as(root, posts, member(node)).await);
    }
    stores
}

/// The store of `member`, under `root`.
async fn open_as(root: &tempfile::TempDir, posts: &Posts, member: Member) -> Store<Test, Posts> {
    let dir = root.path().join(member.id().get().to_string());
    let node = member.id();
    let store = Store::open(member, &dir, settings(), posts.clone())
        .await
        .unwrap();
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
        if store.inbox().replica(shard).is_some() {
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
        let stores = open(&root, &posts, &[1, 2, 3]).await;
        let [one, two, three] = stores.as_slice() else {
            panic!("three stores");
        };
        one.keep_in_pages(ShardId::FIRST).unwrap();
        assert!(
            one.replica(ShardId::FIRST).await.unwrap().is_none(),
            "nothing before the founding"
        );
        let voters = || (1..=3).map(|node| (id(node), peer(node)));
        assert!(matches!(
            one.found(std::iter::empty()).await,
            Err(Error::NoVoters)
        ));
        one.found(voters()).await.unwrap();
        assert!(matches!(one.found(voters()).await, Err(Error::Initialized)));
        let first = one.replica(ShardId::FIRST).await.unwrap().unwrap();
        assert!(first.is_initialized(), "its seed holds the shard");
        assert_eq!(
            first.status().snapshot(),
            Some(1),
            "the seed is its snapshot"
        );
        assert!(one.replica(ShardId::META).await.unwrap().is_some());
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
        let backup = leading.back_up().unwrap();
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
        let nodes = one.inbox().memberships().nodes();
        assert_eq!(
            nodes.keys().copied().collect::<Vec<_>>(),
            [id(1), id(2), id(3)]
        );
        // A courier connects once to each peer it sends a shard's mail to.
        assert!(posts.connections().len() <= 12, "{:?}", posts.connections());
        for store in stores {
            store.shutdown().await.unwrap();
        }
        assert_eq!(first.status().role(), Role::Stopped, "its replicas stop");
        drop(first);
        drop(first_leader);
        posts.0.lock().inboxes.clear();
        SimRuntime::sleep(Duration::from_millis(100)).await;
        assert_eq!(Arc::strong_count(&posts.0), 1, "the couriers end");
    });
}

#[test]
fn a_store_splits_a_shard_it_leads_and_opens_the_new_one() {
    SimRuntime::with_seed(4).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let posts = Posts::default();
        let stores = open(&root, &posts, &[1, 2, 3]).await;
        let voters = (1..=3).map(|node| (id(node), peer(node)));
        stores[0].found(voters).await.unwrap();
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
            .await
            .unwrap()
            .expect("the new shard's replica");
        assert!(new.is_initialized(), "its seed holds the right half");
        assert_eq!(
            new.copied().unwrap().kv().get(b"z").unwrap().as_deref(),
            Some(&b"2"[..])
        );
        let _leads = leader(&stores, right).await;
        for each in stores {
            each.shutdown().await.unwrap();
        }
    });
}

#[test]
fn a_node_that_moves_is_reached_where_it_moved() {
    SimRuntime::with_seed(5).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let posts = Posts::default();
        let mut stores = open(&root, &posts, &[1, 2, 3]).await;
        let voters = (1..=3).map(|node| (id(node), peer(node)));
        stores[0].found(voters).await.unwrap();
        for store in &stores {
            holds(store, ShardId::FIRST).await;
        }
        stores.remove(2).shutdown().await.unwrap();
        let moved = open_as(&root, &posts, member_at(3, 300)).await;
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
            store.shutdown().await.unwrap();
        }
    });
}

#[test]
fn a_store_founds_a_shard_once() {
    SimRuntime::with_seed(6).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let posts = Posts::default();
        let stores = open(&root, &posts, &[1]).await;
        let shard = Shard::whole(NamespaceId::new(4), ShardId::new(9));
        let store = stores.first().unwrap();
        store
            .found_shard(shard.clone(), [(id(1), peer(1))])
            .await
            .unwrap();
        let replica = store
            .replica(shard.id())
            .await
            .unwrap()
            .expect("its replica");
        assert!(replica.is_initialized());
        assert!(matches!(
            store.found_shard(shard, [(id(1), peer(1))]).await,
            Err(Error::Initialized)
        ));
        drop(replica);
        for each in stores {
            each.shutdown().await.unwrap();
        }
    });
}

#[test]
fn a_replica_that_crashes_while_it_syncs_every_so_often_comes_back_forgetful() {
    SimRuntime::with_seed(7).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let posts = Posts::default();
        let mut stores = open(&root, &posts, &[1]).await;
        let shard = Shard::whole(NamespaceId::new(4), ShardId::new(9));
        let store = stores.remove(0);
        store
            .found_shard(shard.clone(), [(id(1), peer(1))])
            .await
            .unwrap();
        let replica = store.replica(shard.id()).await.unwrap().unwrap();
        replica.set_flush(Flush::Every(Duration::from_secs(3600)));
        SimRuntime::sleep(Duration::from_millis(100)).await;
        assert_eq!(replica.recall(), Recall::Whole, "it forgot nothing yet");
        drop(replica);
        store.crash().await.unwrap();
        let again = open_as(&root, &posts, member(1)).await;
        holds(&again, shard.id()).await;
        let back = again.replica(shard.id()).await.unwrap().unwrap();
        assert_eq!(
            back.recall(),
            Recall::Forgetful,
            "it may have lost what it acknowledged"
        );
        drop(back);
        again.shutdown().await.unwrap();
    });
}
