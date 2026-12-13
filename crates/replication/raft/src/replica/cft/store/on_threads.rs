//! A store whose replicas run on threads of their own, on Tokio.

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use oleaph_consensus::{Replicated as _, Route};
use oleaph_crypto::NodeSecret;
use oleaph_shard::ShardId;
use oleaph_storage::WriteBatch;
use openraft_rt_tokio::TokioRuntime;

use super::{Replica, Store};
use crate::config::Settings;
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

/// The store's replica of `shard`, without planting what it sowed.
fn opened(store: &Store<Threaded, Alone>, shard: ShardId) -> Option<Arc<Replica<Threaded>>> {
    store
        .replicas()
        .into_iter()
        .find(|replica| replica.shard_id() == shard)
}

/// Waits up to ten seconds for `check`.
async fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    for _ in 0..500 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_seed_written_on_its_own_thread_is_planted_without_being_asked() {
    let dir = tempfile::tempdir().unwrap();
    let addr = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 1);
    let member = Member::new(NodeId::new(1), NodeSecret::from_seed([1; 32])).at(addr);
    let peer = member.reached().unwrap();
    let store = Store::open(member, dir.path(), Settings::default(), Alone).unwrap();
    store.found([(NodeId::new(1), peer)]).unwrap();
    eventually("a leader", || {
        opened(&store, ShardId::FIRST).is_some_and(|replica| replica.route() == Route::Here)
    })
    .await;
    let first = opened(&store, ShardId::FIRST).unwrap();
    let writes = ["a", "n", "z"]
        .into_iter()
        .fold(WriteBatch::new(), |writes, key| writes.put(key, "v"));
    let _written = first.write(writes).await.unwrap();
    // Split the replica itself, not through the store, which plants the
    // new shard once its seed is written: a follower applies the split
    // from its log, and nobody asks its store for the new shard.
    let right = ShardId::new(7);
    let _halves = first.split(b"m", right).await.unwrap();
    eventually("the new shard's replica", || {
        opened(&store, right).is_some_and(|replica| replica.is_initialized())
    })
    .await;
    store.shutdown().unwrap();
}
