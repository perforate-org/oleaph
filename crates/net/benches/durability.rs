//! What a namespace's durability buys: writes through three replicas on
//! loopback QUIC whose logs sync each append, or only every so often.
//!
//! One writer measures the latency of a write, many writers the
//! throughput, where syncing each append still groups the appends that
//! arrive while a sync runs. Under load on a small machine the leader may
//! lose its term; a write it refused is made again through the next one.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "benchmark setup: a failure should panic"
)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use criterion::measurement::WallTime;
use criterion::{
    BenchmarkGroup, BenchmarkId, Criterion, Throughput, criterion_group, criterion_main,
};
use oleaph_crypto::{KeyPurpose, NodeSecret, VerifyingKey};
use oleaph_net::{Endpoint, Replica, Server, Store};
use oleaph_raft::{Flush, Member, NodeId, Peer, Role, openraft};
use oleaph_shard::ShardId;
use oleaph_storage::WriteBatch;
use proptest as _;
use tokio::runtime::Runtime;

/// Writes each writer makes in a round.
const WRITES_PER_WRITER: u64 = 32;

/// One node: its store, the server that feeds it, and its directory.
struct Node {
    store: Store,
    peer: Peer,
    _server: Server,
    _dir: tempfile::TempDir,
}

fn secret(id: u64) -> NodeSecret {
    NodeSecret::from_seed([u8::try_from(id).unwrap(); 32])
}

fn key(id: u64) -> VerifyingKey {
    secret(id).public_key(KeyPurpose::Transport)
}

async fn start(id: u64, ids: &[u64]) -> Node {
    let member = Member::new(NodeId::new(id), secret(id));
    let trusted = ids
        .iter()
        .map(|other| (NodeId::new(*other), key(*other)))
        .collect();
    let endpoint =
        Endpoint::bind("127.0.0.1:0".parse().unwrap(), member.secret(), trusted).unwrap();
    let peer = member.peer(endpoint.local_addr().unwrap());
    let dir = tempfile::tempdir().unwrap();
    let config = Arc::new(openraft::Config::default().validate().unwrap());
    let store = Store::open(member, dir.path(), config, endpoint.transport())
        .await
        .unwrap();
    let server = endpoint.serve(store.inbox()).unwrap();
    Node {
        store,
        peer,
        _server: server,
        _dir: dir,
    }
}

fn first(node: &Node) -> Option<Arc<Replica>> {
    node.store
        .replicas()
        .into_iter()
        .find(|replica| replica.shard_id() == ShardId::FIRST)
}

/// The replica of the first shard that leads, once one does.
async fn leader(replicas: &[Arc<Replica>]) -> Arc<Replica> {
    for _ in 0..500 {
        let leading = replicas
            .iter()
            .filter(|replica| replica.status().role() == Role::Leader)
            .max_by_key(|replica| replica.status().term());
        if let Some(leading) = leading {
            return Arc::clone(leading);
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no leader");
}

/// Writes `key` through whichever replica of `replicas` leads.
async fn write(replicas: &[Arc<Replica>], key: Vec<u8>) {
    for _ in 0..100 {
        let batch = WriteBatch::new().put(key.clone(), [0_u8; 64].to_vec());
        if leader(replicas).await.write(batch).await.is_ok() {
            return;
        }
    }
    panic!("no leader took the write");
}

/// Three nodes whose replicas of the first shard sync as `flush` says,
/// and those replicas.
async fn cluster(flush: Flush) -> (BTreeMap<u64, Node>, Arc<[Arc<Replica>]>) {
    let ids = [1, 2, 3];
    let mut nodes = BTreeMap::new();
    for id in ids {
        drop(nodes.insert(id, start(id, &ids).await));
    }
    let voters: Vec<(NodeId, Peer)> = nodes
        .iter()
        .map(|(id, node)| (NodeId::new(*id), node.peer.clone()))
        .collect();
    nodes[&1].store.found(voters).await.unwrap();
    for _ in 0..500 {
        let replicas: Vec<Arc<Replica>> = nodes.values().filter_map(first).collect();
        if replicas.len() == 3 {
            for replica in &replicas {
                replica.set_flush(flush).unwrap();
            }
            let _leading = leader(&replicas).await;
            return (nodes, replicas.into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("no leader");
}

/// How long `writers` writers take to make their writes through the
/// leader of `replicas`.
async fn round(replicas: &Arc<[Arc<Replica>]>, writers: u64, round: u64) -> Duration {
    let started = Instant::now();
    let mut tasks = tokio::task::JoinSet::new();
    for writer in 0..writers {
        let replicas = Arc::clone(replicas);
        drop(tasks.spawn(async move {
            for i in 0..WRITES_PER_WRITER {
                let key = [round.to_be_bytes(), writer.to_be_bytes(), i.to_be_bytes()].concat();
                write(&replicas, key).await;
            }
        }));
    }
    while let Some(done) = tasks.join_next().await {
        done.unwrap();
    }
    started.elapsed()
}

fn writes(c: &mut Criterion) {
    let runtime = Runtime::new().unwrap();
    let flushes = [
        ("sync", Flush::EachAppend),
        ("interval-10ms", Flush::Every(Duration::from_millis(10))),
        ("interval-100ms", Flush::Every(Duration::from_millis(100))),
    ];
    let mut group = c.benchmark_group("durability");
    let _: &mut _ = group.sample_size(10);
    for writers in [1_u64, 64] {
        let _: &mut _ = group.throughput(Throughput::Elements(
            writers.saturating_mul(WRITES_PER_WRITER),
        ));
        for (name, flush) in flushes {
            measure(&mut group, &runtime, writers, name, flush);
        }
    }
    group.finish();
}

/// Writes through three replicas that sync as `flush` says, by `writers`
/// writers, as the bench `name`.
fn measure(
    group: &mut BenchmarkGroup<'_, WallTime>,
    runtime: &Runtime,
    writers: u64,
    name: &str,
    flush: Flush,
) {
    let (nodes, replicas) = runtime.block_on(cluster(flush));
    let mut rounds = 0_u64;
    let id = BenchmarkId::new(name, format!("{writers} writers"));
    let _: &mut _ = group.bench_function(id, |bench| {
        bench.iter_custom(|iterations| {
            runtime.block_on(timed(&replicas, writers, iterations, &mut rounds))
        });
    });
    drop(replicas);
    runtime.block_on(shutdown(nodes));
}

/// How long `iterations` rounds take, counted on from `rounds`.
async fn timed(
    replicas: &Arc<[Arc<Replica>]>,
    writers: u64,
    iterations: u64,
    rounds: &mut u64,
) -> Duration {
    let mut total = Duration::ZERO;
    for _ in 0..iterations {
        *rounds = rounds.saturating_add(1);
        total = total.saturating_add(round(replicas, writers, *rounds).await);
    }
    total
}

async fn shutdown(nodes: BTreeMap<u64, Node>) {
    for node in nodes.into_values() {
        node.store.shutdown().await.unwrap();
    }
}

criterion_group!(benches, writes);
criterion_main!(benches);
