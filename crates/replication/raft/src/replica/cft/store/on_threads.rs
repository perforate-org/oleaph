//! A store whose replicas run on threads of their own, on Tokio.

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use oleaph_consensus::{Replicated as _, Route};
use oleaph_crypto::NodeSecret;
use oleaph_shard::ShardId;
use oleaph_storage::WriteBatch;
use openraft_rt_tokio::TokioRuntime;

use super::Store;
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

/// How long the test waits for what the store does on its own threads:
/// a test fails rather than hangs.
const PATIENCE: Duration = Duration::from_secs(10);

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_seed_written_on_its_own_thread_is_planted_without_being_asked() {
    let dir = tempfile::tempdir().unwrap();
    let addr = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 1);
    let member = Member::new(NodeId::new(1), NodeSecret::from_seed([1; 32])).at(addr);
    let peer = member.reached().unwrap();
    let store =
        Store::<Threaded, Alone>::open(member, dir.path(), Settings::default(), Alone).unwrap();
    store.found([(NodeId::new(1), peer)]).unwrap();
    let first = store.opened(ShardId::FIRST).await;
    let led = tokio::time::timeout(PATIENCE, first.led()).await;
    assert_eq!(led, Ok(Some(NodeId::new(1))), "it leads");
    assert_eq!(first.route(), Route::Here);
    let writes = ["a", "n", "z"]
        .into_iter()
        .fold(WriteBatch::new(), |writes, key| writes.put(key, "v"));
    let _written = first.write(writes).await.unwrap();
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
