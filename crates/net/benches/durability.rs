//! What a space's durability buys: writes through three replicas on
//! loopback QUIC whose logs sync each append, or only every so often.
//!
//! One writer measures the latency of a write, many writers the
//! throughput, where syncing each append still groups the appends that
//! arrive while a sync runs. Under load on a small machine the leader may
//! lose its term; a write it refused is made again through the next one.
//!
//! A transaction across two shards is binding on both, so each of its steps
//! waits for the disks even where writes do not: the bench `across` tells
//! what that costs it, and the writes beside it.
//!
//! A message between apps waits for them too, before it goes and once it was
//! heard: the bench `firm` tells what such a wait takes, and the writes beside
//! some.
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
use oleaph_client::{Client, Coordinator, Transacted};
use oleaph_crypto::{NodeSecret, ResistantKey};
use oleaph_net::{Endpoint, Quic, Replica, Server, Store, Wall};
use oleaph_raft::{Flush, Member, NodeId, Peer, Role, Settings};
use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::WriteBatch;
use proptest as _;
use tokio::runtime::Runtime;

/// Writes each writer makes in a round.
const WRITES_PER_WRITER: u64 = 32;

/// Transactions each client makes in a round.
const TRANSACTIONS_PER_CLIENT: u64 = 8;

/// The id whose key the client has, which no node has.
const CLIENT: u64 = 7;

/// A client of the cluster, as an application is one.
type App = Client<Quic, Wall>;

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

fn key(id: u64) -> ResistantKey {
    secret(id).transport_key()
}

fn start(id: u64, ids: &[u64]) -> Node {
    let member = Member::new(NodeId::new(id), secret(id));
    let trusted = ids
        .iter()
        .map(|other| (NodeId::new(*other), key(*other)))
        .collect();
    let endpoint = Endpoint::bind("127.0.0.1:0".parse().unwrap(), member.secret(), trusted)
        .unwrap()
        .with_clients(vec![key(CLIENT)]);
    let peer = member.peer(endpoint.local_addr().unwrap());
    let dir = tempfile::tempdir().unwrap();
    let located = member.at(peer.addr());
    let store = Store::open(
        located,
        dir.path(),
        Settings::default(),
        endpoint.transport(),
    )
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
        drop(nodes.insert(id, start(id, &ids)));
    }
    let voters: Vec<(NodeId, Peer)> = nodes
        .iter()
        .map(|(id, node)| (NodeId::new(*id), node.peer.clone()))
        .collect();
    nodes[&1].store.found(voters).unwrap();
    for _ in 0..500 {
        let replicas: Vec<Arc<Replica>> = nodes.values().filter_map(first).collect();
        if replicas.len() == 3 {
            for replica in &replicas {
                replica.set_flush(flush);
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
    shutdown(nodes);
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

fn shutdown(nodes: BTreeMap<u64, Node>) {
    for node in nodes.into_values() {
        node.store.shutdown().unwrap();
    }
}

/// A client of `nodes`, whose first shard is split in two, both syncing as
/// `flush` says.
async fn halved(nodes: &BTreeMap<u64, Node>, flush: Flush) -> Arc<App> {
    for _ in 0..500 {
        for node in nodes.values() {
            let _refused_unless_it_leads = node
                .store
                .split(ShardId::FIRST, b"m", ShardId::new(50))
                .await;
        }
        let halves: Vec<Arc<Replica>> = nodes
            .values()
            .flat_map(|node| node.store.replicas())
            .filter(|replica| replica.shard_id() != ShardId::META)
            .collect();
        if halves.len() == nodes.len().saturating_mul(2) {
            for half in halves {
                half.set_flush(flush);
            }
            return client(nodes).await;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the shard was not split");
}

/// A client of `nodes` that knows where both shards are.
async fn client(nodes: &BTreeMap<u64, Node>) -> Arc<App> {
    let quic = Endpoint::bind(
        "127.0.0.1:0".parse().unwrap(),
        &secret(CLIENT),
        BTreeMap::new(),
    )
    .unwrap()
    .transport();
    let peers: BTreeMap<NodeId, Peer> = nodes
        .iter()
        .map(|(id, node)| (NodeId::new(*id), node.peer.clone()))
        .collect();
    let client = Arc::new(Client::new(quic, Wall::default(), peers, 1));
    for _ in 0..500 {
        if client.learn().await && move_across(&client, b"first").await {
            return client;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the client does not reach both shards");
}

/// Whether a transaction that writes `key` in both shards committed.
async fn move_across(client: &App, key: &[u8]) -> bool {
    let mut txn = Coordinator::new(client).begin(SpaceId::DEFAULT);
    for side in [b"a", b"z"] {
        let key = [side, key].concat();
        if txn.get(&key).await.is_err() || txn.put(&key, [0_u8; 64].to_vec()).await.is_err() {
            return false;
        }
    }
    matches!(txn.commit().await, Transacted::Committed(_))
}

/// Makes the transactions of client `id` in `round`, each until it commits.
async fn transact(client: Arc<App>, id: u64, round: u64) {
    for i in 0..TRANSACTIONS_PER_CLIENT {
        let key = [round.to_be_bytes(), id.to_be_bytes(), i.to_be_bytes()].concat();
        while !move_across(&client, &key).await {}
    }
}

/// How long `clients` clients take to make their transactions across both
/// shards, each on keys of its own.
async fn across_round(client: &Arc<App>, clients: u64, round: u64) -> Duration {
    let started = Instant::now();
    let mut tasks = tokio::task::JoinSet::new();
    for id in 0..clients {
        drop(tasks.spawn(transact(Arc::clone(client), id, round)));
    }
    while let Some(done) = tasks.join_next().await {
        done.unwrap();
    }
    started.elapsed()
}

fn across(c: &mut Criterion) {
    let runtime = Runtime::new().unwrap();
    let mut group = c.benchmark_group("across");
    let _: &mut _ = group.sample_size(10);
    for (name, flush) in [
        ("sync", Flush::EachAppend),
        ("interval-1s", Flush::Every(Duration::from_secs(1))),
    ] {
        measure_across(&mut group, &runtime, name, flush);
    }
    group.finish();
}

/// Transactions across two shards that sync as `flush` says, alone and
/// beside the writes of one writer, as the benches `name`.
fn measure_across(
    group: &mut BenchmarkGroup<'_, WallTime>,
    runtime: &Runtime,
    name: &str,
    flush: Flush,
) {
    let (nodes, replicas) = runtime.block_on(cluster(flush));
    let client = runtime.block_on(halved(&nodes, flush));
    let mut rounds = 0_u64;
    for clients in [1_u64, 16] {
        let id = BenchmarkId::new(name, format!("{clients} clients"));
        let _: &mut _ = group.throughput(Throughput::Elements(
            clients.saturating_mul(TRANSACTIONS_PER_CLIENT),
        ));
        let _: &mut _ = group.bench_function(id, |bench| {
            bench.iter_custom(|iterations| {
                let first = rounds.saturating_add(1);
                rounds = rounds.saturating_add(iterations);
                (first..=rounds)
                    .map(|round| runtime.block_on(across_round(&client, clients, round)))
                    .sum()
            });
        });
    }
    let _: &mut _ = group.throughput(Throughput::Elements(WRITES_PER_WRITER));
    let _: &mut _ = group.bench_function(BenchmarkId::new(name, "a write beside 4"), |bench| {
        bench.iter_custom(|iterations| {
            rounds = rounds.saturating_add(1);
            runtime.block_on(beside(&client, &replicas, iterations, &mut rounds))
        });
    });
    drop((client, replicas));
    shutdown(nodes);
}

/// How long `iterations` rounds of one writer take while four clients make
/// transactions across both shards.
async fn beside(
    client: &Arc<App>,
    replicas: &Arc<[Arc<Replica>]>,
    iterations: u64,
    rounds: &mut u64,
) -> Duration {
    let mut movers = tokio::task::JoinSet::new();
    for id in 0..4_u64 {
        let client = Arc::clone(client);
        let first = *rounds;
        drop(movers.spawn(async move {
            for i in 0_u64.. {
                let key = [first.to_be_bytes(), id.to_be_bytes(), i.to_be_bytes()].concat();
                let _committed = move_across(&client, &key).await;
            }
        }));
    }
    let took = timed(replicas, 1, iterations, rounds).await;
    movers.shutdown().await;
    took
}

/// Waits until the disks hold what the leader of `replicas` applied, which
/// one write more makes worth a wait.
async fn write_firm(replicas: &[Arc<Replica>], key: Vec<u8>) {
    write(replicas, key).await;
    while leader(replicas).await.firm().await.is_err() {}
}

/// How long `iterations` rounds of one writer take while every `period` a
/// write waits for the disks.
async fn beside_firm(
    replicas: &Arc<[Arc<Replica>]>,
    iterations: u64,
    rounds: &mut u64,
    period: Duration,
) -> Duration {
    let waiting = Arc::clone(replicas);
    let waits = tokio::spawn(async move {
        loop {
            write_firm(&waiting, b"firm".to_vec()).await;
            tokio::time::sleep(period).await;
        }
    });
    let took = timed(replicas, 1, iterations, rounds).await;
    waits.abort();
    took
}

fn firm(c: &mut Criterion) {
    let runtime = Runtime::new().unwrap();
    let mut group = c.benchmark_group("firm");
    let _: &mut _ = group.sample_size(10);
    for (name, flush) in [
        ("sync", Flush::EachAppend),
        ("interval-1s", Flush::Every(Duration::from_secs(1))),
    ] {
        measure_firm(&mut group, &runtime, name, flush);
    }
    group.finish();
}

/// Waits for the disks of a shard that syncs as `flush` says, and the writes
/// of one writer beside some, as the benches `name`.
fn measure_firm(
    group: &mut BenchmarkGroup<'_, WallTime>,
    runtime: &Runtime,
    name: &str,
    flush: Flush,
) {
    let (nodes, replicas) = runtime.block_on(cluster(flush));
    let _: &mut _ = group.throughput(Throughput::Elements(1));
    let _: &mut _ = group.bench_function(BenchmarkId::new(name, "a write and a wait"), |bench| {
        bench.iter(|| runtime.block_on(write_firm(&replicas, b"firm".to_vec())));
    });
    let mut rounds = 0_u64;
    let _: &mut _ = group.throughput(Throughput::Elements(WRITES_PER_WRITER));
    for (beside, period) in [
        ("a write beside 10 waits a second", 100),
        ("a write beside up to 500 waits a second", 2),
    ] {
        let period = Duration::from_millis(period);
        let _: &mut _ = group.bench_function(BenchmarkId::new(name, beside), |bench| {
            bench.iter_custom(|iterations| {
                runtime.block_on(beside_firm(&replicas, iterations, &mut rounds, period))
            });
        });
    }
    drop(replicas);
    shutdown(nodes);
}

criterion_group!(benches, writes, across, firm);
criterion_main!(benches);
