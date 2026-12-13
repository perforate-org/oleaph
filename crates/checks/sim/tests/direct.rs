//! Commands that each touch one shard (`Direct`), under faults: counters
//! that clients add to at once while replicas crash, restart and get cut
//! off, over two shards, half of them by a change that reads first and
//! half by a script the shard runs as it applies it. Whatever happens, no increment applies twice or
//! is lost once a client was told it applied, and every replica ends
//! with the same state. A batch that spans both shards applies whole,
//! and pages read every key once. Redis commands on the namespace do the
//! same through `oleaph-resp`.
//!
//! `OLEAPH_SIM_SEEDS=<n>` runs more seeds than the default, and
//! `OLEAPH_SIM_SEED=<seed>` runs just one, to reproduce a failure.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "test code: a failure should panic with context"
)]

use std::time::Duration;

use futures_util::future::join;
use oleaph_client::{Direct, Error, Next};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_resp::frame::Request;
use oleaph_resp::{Connection, Keyspace as _, Namespaced, Protocol, Server};
use oleaph_shard::NamespaceId;
use oleaph_sim::{Cluster, Faults, Holdings, Outcome, Rng, each_seed};
use oleaph_storage::{Script, WriteBatch, group};
use openraft_rt_sim::SimRuntime;

const DEFAULT_SEEDS: u64 = 8;
const STEPS: u64 = 60;
const COUNTERS: u64 = 4;
/// The counter the second shard starts at.
const SPLIT_AT: u64 = 2;
/// The longest gap between two steps, in milliseconds of simulated time.
const MAX_GAP_MS: u64 = 200;

fn counter(index: u64) -> Vec<u8> {
    format!("counter/{index}").into_bytes()
}

fn count(bytes: &[u8]) -> i64 {
    oleaph_storage::integer(bytes).expect("a count")
}

/// How the increments of one counter ended, as their clients were told.
#[derive(Debug, Default, Clone, Copy)]
struct Told {
    applied: u64,
    uncertain: u64,
    refused: u64,
}

/// Adds one to counter `index`: an even one by a change, an odd one by a
/// script.
async fn increment(cluster: &Cluster, index: u64) -> Result<(), Error> {
    let direct = Direct::new(cluster);
    if index % 2 == 1 {
        let script = Script::new().add(counter(index), 1);
        return direct.run(NamespaceId::DEFAULT, script).await.map(drop);
    }
    direct
        .change(NamespaceId::DEFAULT, &counter(index), |held| {
            let next = held.map_or(0, count).checked_add(1).unwrap();
            (Next::Put(next.to_string().into_bytes()), ())
        })
        .await
}

fn tell(told: &mut [Told], index: u64, outcome: &Result<(), Error>) {
    let told = &mut told[usize::try_from(index).unwrap()];
    match outcome {
        Ok(()) => told.applied += 1,
        Err(Error::Uncertain) => told.uncertain += 1,
        Err(_) => told.refused += 1,
    }
}

/// Two increments at once, often of the same counter.
async fn increments(cluster: &Cluster, rng: &mut Rng, told: &mut [Told]) {
    let (first, second) = (rng.below(COUNTERS), rng.below(COUNTERS));
    let (one, other) = join(increment(cluster, first), increment(cluster, second)).await;
    tell(told, first, &one);
    tell(told, second, &other);
}

fn crash_one(cluster: &mut Cluster, rng: &mut Rng) {
    if let Some(id) = rng.pick(&cluster.up()).copied() {
        cluster.crash(id).unwrap();
    }
}

fn restart_one(cluster: &mut Cluster, rng: &mut Rng) {
    if let Some(id) = rng.pick(&cluster.down()).copied() {
        cluster.restart(id).unwrap();
    }
}

fn run(seed: u64) -> Vec<Told> {
    SimRuntime::with_seed(seed).block_on(async {
        let mut rng = Rng::new(seed);
        let mut cluster = Cluster::start(seed, 3, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        let split = cluster.split(&counter(SPLIT_AT)).await;
        assert_eq!(split, Outcome::Acked, "split");
        cluster.settle().await.unwrap();
        let mut told = vec![Told::default(); usize::try_from(COUNTERS).unwrap()];
        for _ in 0..STEPS {
            match rng.below(100) {
                0..70 => increments(&cluster, &mut rng, &mut told).await,
                70..78 => crash_one(&mut cluster, &mut rng),
                78..90 => restart_one(&mut cluster, &mut rng),
                90..95 => cluster
                    .leader()
                    .into_iter()
                    .for_each(|id| cluster.isolate(id)),
                _ => cluster.heal(),
            }
            SimRuntime::sleep(Duration::from_millis(rng.below(MAX_GAP_MS))).await;
        }
        cluster
            .settle()
            .await
            .unwrap_or_else(|error| panic!("seed {seed}: {error}"));
        let states = cluster.states().unwrap();
        let first: &Holdings = states.values().next().expect("a replica");
        for (id, state) in &states {
            assert_eq!(state, first, "seed {seed}: {id} agrees");
        }
        for (index, heard) in (0..COUNTERS).zip(&told) {
            let held = first
                .get(&counter(index))
                .map_or(0, |bytes| u64::try_from(count(&bytes)).unwrap());
            assert!(
                (heard.applied..=heard.applied + heard.uncertain).contains(&held),
                "seed {seed}: counter {index} holds {held}, told {heard:?}"
            );
        }
        cluster.shutdown().unwrap();
        told
    })
}

#[test]
fn concurrent_increments_apply_once_each() {
    let seeds = oleaph_sim::seeds(DEFAULT_SEEDS, &[]).unwrap();
    let runs = each_seed(&seeds, run).expect("every seed's run");
    let applied: u64 = runs.iter().flatten().map(|told| told.applied).sum();
    assert!(applied > 0, "increments apply: {runs:?}");
}

#[test]
fn a_batch_over_two_shards_applies_whole_and_pages_read_it_once() {
    SimRuntime::with_seed(1).block_on(async {
        let mut cluster = Cluster::start(1, 3, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        let split = cluster.split(&counter(SPLIT_AT)).await;
        assert_eq!(split, Outcome::Acked, "split");
        cluster.settle().await.unwrap();
        let direct = Direct::new(&cluster);
        let keys: Vec<Vec<u8>> = (0..COUNTERS).map(counter).collect();
        let batch = keys.iter().fold(WriteBatch::new(), |batch, key| {
            batch.put(key.clone(), key.clone())
        });
        let _version = direct.write(NamespaceId::DEFAULT, batch).await.unwrap();
        let read = direct.get_all(NamespaceId::DEFAULT, &keys).await.unwrap();
        assert_eq!(
            read,
            keys.iter().cloned().map(Some).collect::<Vec<_>>(),
            "every key"
        );
        let one = direct.get(NamespaceId::DEFAULT, &keys[3]).await.unwrap();
        assert_eq!(one, Some(keys[3].clone()), "one key");
        let mut paged = Vec::new();
        let mut start = Vec::new();
        for _ in 0..16 {
            let (entries, next) = direct
                .page(NamespaceId::DEFAULT, &start)
                .await
                .unwrap()
                .into_parts();
            paged.extend(entries.into_iter().map(|(key, _)| key));
            match next {
                Some(next) => start = next,
                None => break,
            }
        }
        assert_eq!(paged, keys, "each key once, in order");
        let removed = direct
            .write(
                NamespaceId::DEFAULT,
                WriteBatch::new().delete(keys[0].clone()),
            )
            .await;
        assert!(removed.is_ok(), "removed: {removed:?}");
        let gone = direct.get(NamespaceId::DEFAULT, &keys[0]).await.unwrap();
        assert_eq!(gone, None, "gone");
        cluster.shutdown().unwrap();
    });
}

/// Runs `line` on `connection`, and shows its reply as RESP2.
async fn redis<S: oleaph_client::Shards>(
    connection: &mut Connection<'_, Namespaced<S>>,
    line: &str,
) -> String {
    let words = line
        .split(' ')
        .map(|word| word.as_bytes().to_vec())
        .collect();
    let command = oleaph_resp::read(Request::new(words)).unwrap();
    let (reply, _) = connection.run(command).await;
    let mut out = Vec::new();
    reply.encode(Protocol::Resp2, &mut out);
    String::from_utf8(out).unwrap()
}

#[test]
fn redis_hashes_stay_whole_on_either_shard() {
    SimRuntime::with_seed(3).block_on(async {
        let mut cluster = Cluster::start(2, 3, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        let split = cluster.split(&group::prefix(&counter(SPLIT_AT))).await;
        assert_eq!(split, Outcome::Acked, "split");
        cluster.settle().await.unwrap();
        let keyspace = Namespaced::new(cluster, NamespaceId::DEFAULT);
        let server = Server::default();
        let mut connection = Connection::new(&keyspace, &server, 1);
        let wrong = "-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
        let lines = [
            ("HSET counter/0 gold 5 name a", ":2\r\n"),
            ("HSET counter/3 gold 1", ":1\r\n"),
            ("HINCRBY counter/0 gold -5 MIN 0", ":0\r\n"),
            ("HINCRBY counter/0 gold -1 MIN 0", "$-1\r\n"),
            (
                "HGETALL counter/0",
                "*4\r\n$4\r\ngold\r\n$1\r\n0\r\n$4\r\nname\r\n$1\r\na\r\n",
            ),
            ("HGETALL counter/3", "*2\r\n$4\r\ngold\r\n$1\r\n1\r\n"),
            ("HLEN counter/0", ":2\r\n"),
            ("SET counter/1 v", "+OK\r\n"),
            ("HSET counter/1 gold 1", wrong),
            ("HGETALL counter/1", wrong),
            ("TYPE counter/3", "+hash\r\n"),
            // A field written while it was watched: the transaction does
            // not run.
            ("WATCH counter/3", "+OK\r\n"),
            ("HSET counter/3 gold 2", ":0\r\n"),
            ("MULTI", "+OK\r\n"),
            ("HINCRBY counter/3 gold 1", "+QUEUED\r\n"),
            ("EXEC", "*-1\r\n"),
            ("DEL counter/0 counter/1 counter/3", ":3\r\n"),
            ("HGETALL counter/0", "*0\r\n"),
            ("EXISTS counter/0 counter/1 counter/3", ":0\r\n"),
        ];
        for (line, expected) in lines {
            assert_eq!(redis(&mut connection, line).await, expected, "{line}");
        }
        drop(connection);
        keyspace.into_shards().shutdown().unwrap();
    });
}

#[test]
fn redis_commands_reach_keys_on_both_shards() {
    SimRuntime::with_seed(2).block_on(async {
        let mut cluster = Cluster::start(2, 3, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        // Each Redis key lies under its name's group.
        let split = cluster.split(&group::prefix(&counter(SPLIT_AT))).await;
        assert_eq!(split, Outcome::Acked, "split");
        cluster.settle().await.unwrap();
        let keyspace = Namespaced::new(cluster, NamespaceId::DEFAULT);
        // Commands of a pipeline go to the shard of their keys at once.
        let left = keyspace.shard(&group::prefix(&counter(0)));
        let right = keyspace.shard(&group::prefix(&counter(SPLIT_AT)));
        assert!(
            left.is_some() && left != right,
            "two shards: {left:?}, {right:?}"
        );
        let server = Server::default();
        let mut connection = Connection::new(&keyspace, &server, 1);
        let lines = [
            ("GET counter/0", "$-1\r\n"),
            ("MSET counter/0 a counter/3 b", "+OK\r\n"),
            ("GET counter/3", "$1\r\nb\r\n"),
            (
                "MGET counter/0 counter/1 counter/3",
                "*3\r\n$1\r\na\r\n$-1\r\n$1\r\nb\r\n",
            ),
            ("EXISTS counter/0 counter/1 counter/3", ":2\r\n"),
            ("INCR counter/2", ":1\r\n"),
            // Watched at the version the leader read it at: it was
            // written before, and the transaction runs.
            ("WATCH counter/2", "+OK\r\n"),
            ("MULTI", "+OK\r\n"),
            ("INCR counter/2", "+QUEUED\r\n"),
            ("DECR counter/2", "+QUEUED\r\n"),
            ("EXEC", "*2\r\n:2\r\n:1\r\n"),
            (
                "WATCH counter/0 counter/3",
                "-CROSSSLOT Keys in request don't hash to the same slot\r\n",
            ),
            ("SET counter/0 c XX GET", "$1\r\na\r\n"),
            (
                "KEYS *",
                "*3\r\n$9\r\ncounter/0\r\n$9\r\ncounter/2\r\n$9\r\ncounter/3\r\n",
            ),
            ("DEL counter/0 counter/3 counter/1", ":2\r\n"),
            ("GET counter/0", "$-1\r\n"),
            // The first shard has nothing left: an empty page.
            ("SCAN 0", "*2\r\n$1\r\n1\r\n*0\r\n"),
            ("SCAN 1", "*2\r\n$1\r\n2\r\n*1\r\n$9\r\ncounter/2\r\n"),
            // Pages end where a parcel did, so the last one is empty.
            ("SCAN 2", "*2\r\n$1\r\n0\r\n*0\r\n"),
            // A blocked pop waits on one shard, which must hold every list
            // it names, once they are all empty.
            (
                "BLPOP counter/0 counter/3 0.05",
                "-ERR the script's keys lie on several shards\r\n",
            ),
            ("BLPOP counter/0 0.05", "*-1\r\n"),
            ("RPUSH counter/3 job", ":1\r\n"),
            (
                "BLPOP counter/3 0.05",
                "*2\r\n$9\r\ncounter/3\r\n$3\r\njob\r\n",
            ),
        ];
        for (line, expected) in lines {
            assert_eq!(redis(&mut connection, line).await, expected, "{line}");
        }
        drop(connection);
        keyspace.into_shards().shutdown().unwrap();
    });
}
