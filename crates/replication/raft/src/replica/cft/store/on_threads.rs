//! A store whose replicas run on threads of their own, on Tokio.

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use oleaph_cft::Index;
use oleaph_consensus::{Replicated as _, Route};
use oleaph_crypto::NodeSecret;
use oleaph_shard::ShardId;
use oleaph_storage::WriteBatch;
use openraft_rt_tokio::TokioRuntime;

use super::{Replica, Store};
use crate::config::Settings;
use crate::layout::Origin;
use crate::network::rpc::{Message, Response};
use crate::network::{Connection, Failure, Transport};
use crate::replica::Member;
use crate::types::{NodeId, Peer};

crate::declare_config!(Threaded, TokioRuntime, threads);

/// A transport that reaches no one: the store is alone.
#[derive(Debug, Clone, Copy)]
struct Alone;

impl Transport for Alone {
    type Connection = Self;

    fn connect(&self, _target: NodeId, _peer: &Peer) -> Self {
        Self
    }
}

impl Connection for Alone {
    async fn call(&mut self, _message: Message, _deadline: Duration) -> Result<Response, Failure> {
        Err(Failure::Unreachable(io::Error::other("alone")))
    }
}

/// How long the test waits for what the store does on its own threads:
/// a test fails rather than hangs.
const PATIENCE: Duration = Duration::from_secs(10);

/// A store that founded a cluster of its own in `dir`, and leads the shard of
/// every key, where `keys` are.
async fn founded(dir: &Path, keys: &[&str]) -> (Store<Threaded, Alone>, Arc<Replica<Threaded>>) {
    let addr = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 1);
    let member = Member::new(NodeId::new(1), NodeSecret::from_seed([1; 32])).at(addr);
    let peer = member.reached().unwrap();
    let store = Store::open(member, dir, Settings::default(), Alone).unwrap();
    store.found([(NodeId::new(1), peer)]).unwrap();
    let first = store.opened(ShardId::FIRST).await;
    let led = tokio::time::timeout(PATIENCE, first.led()).await;
    assert_eq!(led, Ok(Some(NodeId::new(1))), "it leads");
    assert_eq!(first.route(), Route::Here);
    let writes = keys.iter();
    let writes = writes.fold(WriteBatch::new(), |writes, key| writes.put(*key, "v"));
    let _written = first.write(writes).await.unwrap();
    (store, first)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_seed_written_on_its_own_thread_is_planted_without_being_asked() {
    let dir = tempfile::tempdir().unwrap();
    let (store, first) = founded(dir.path(), &["a", "n", "z"]).await;
    // Split the replica itself, not through the store, which plants the
    // new shard once its seed is written: a follower applies the split
    // from its log, and nobody asks its store for the new shard.
    let right = ShardId::new(7);
    let _halves = first.split(b"m", right).await.unwrap();
    let planted = tokio::time::timeout(PATIENCE, store.opened(right))
        .await
        .expect("the new shard's replica opens");
    assert!(planted.is_initialized(), "with its seed");
    store.shutdown().unwrap();
}

/// The disk holds a split some time after it applied, and only then may the new
/// shard open: whoever splits it finds it nonetheless.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_split_ends_with_the_new_shard_open() {
    let dir = tempfile::tempdir().unwrap();
    let keys = [
        "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m",
    ];
    let (store, first) = founded(dir.path(), &keys).await;
    for (right, at) in (7..).zip(keys.iter().skip(1).rev()) {
        let right = ShardId::new(right);
        let split = store.split(ShardId::FIRST, at.as_bytes(), right);
        let split = tokio::time::timeout(PATIENCE, split).await;
        assert!(matches!(split, Ok(Ok(_))), "{split:?}");
        let new = store.inbox().replica(right);
        assert!(new.is_some(), "{right:?} is there at once");
    }
    drop(first);
    store.shutdown().unwrap();
}

/// Told of a split whose half it does not keep, the store makes no replica: an
/// empty one would stand where the half is to come.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_replica_opens_on_a_half_that_is_not_kept() {
    let dir = tempfile::tempdir().unwrap();
    let (store, first) = founded(dir.path(), &["a"]).await;
    let right = ShardId::new(7);
    let origin = Origin::new(ShardId::FIRST, Index::new(1));
    store.shared.open_unseeded(right, origin).unwrap();
    assert!(!store.shared.replicas.lock().contains_key(&right));
    let home = store.shared.layout.home(right);
    assert!(!home.is_unseeded(), "nor does its home say that it waits");
    drop(first);
    store.shutdown().unwrap();
}
