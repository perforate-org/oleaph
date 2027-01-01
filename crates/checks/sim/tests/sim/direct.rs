//! Commands that each touch one shard (`Direct`), under faults: counters
//! that clients add to at once while replicas crash, restart and get cut
//! off, over two shards, half of them by a change that reads first and
//! half by a script the shard runs as it applies it. Whatever happens, no increment applies twice or
//! is lost once a client was told it applied, and every replica ends
//! with the same state. A batch that spans both shards applies whole,
//! and pages read every key once. Redis commands on the space do the
//! same through `oleaph-resp`. Messages an app on one shard sends an
//! app on the other run once each, however often they are delivered,
//! and their sender hears each reply once, however many are lost.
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

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::join;
use oleaph_client::{Direct, Error, Next, Shards as _};
use oleaph_raft::Flush;
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_resp::frame::Request;
use oleaph_resp::{Connection, Keyspace as _, OneSpace, Protocol, Server};
use oleaph_shard::{ShardId, SpaceId};
use oleaph_sim::{Cluster, Faults, Holdings, Outcome, Rng, each_seed};
use oleaph_storage::{
    AppName, Body, Call, Calling, Interpret, Interpreted, Language, Library, Message, Outcall,
    OutcallId, Outcalled, Outcome as StorageOutcome, Recipient, Script, Sent, Unread, WriteBatch,
    group, interpret_with,
};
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
        return direct.run(SpaceId::DEFAULT, script).await.map(drop);
    }
    direct
        .change(SpaceId::DEFAULT, &counter(index), |held| {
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

//= docs/redis.md#commands
//# no other write comes between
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
        let _version = direct.write(SpaceId::DEFAULT, batch).await.unwrap();
        let read = direct.get_all(SpaceId::DEFAULT, &keys).await.unwrap();
        assert_eq!(
            read,
            keys.iter().cloned().map(Some).collect::<Vec<_>>(),
            "every key"
        );
        let one = direct.get(SpaceId::DEFAULT, &keys[3]).await.unwrap();
        assert_eq!(one, Some(keys[3].clone()), "one key");
        let mut paged = Vec::new();
        let mut start = Vec::new();
        for _ in 0..16 {
            let (entries, next) = direct
                .page(SpaceId::DEFAULT, &start)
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
            .write(SpaceId::DEFAULT, WriteBatch::new().delete(keys[0].clone()))
            .await;
        assert!(removed.is_ok(), "removed: {removed:?}");
        let gone = direct.get(SpaceId::DEFAULT, &keys[0]).await.unwrap();
        assert_eq!(gone, None, "gone");
        cluster.shutdown().unwrap();
    });
}

/// Runs `line` on `connection`, and shows its reply as RESP2.
async fn redis<S: oleaph_client::Shards + Send>(
    connection: &mut Connection<'_, OneSpace<S>>,
    line: &str,
) -> String {
    let words = line
        .split(' ')
        .map(|word| word.as_bytes().to_vec())
        .collect();
    let command = oleaph_resp::read(Request::new(words)).unwrap();
    let (reply, _) = Box::pin(connection.run(command)).await;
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
        let keyspace = OneSpace::new(cluster, SpaceId::DEFAULT);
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

//= docs/redis.md#what-differs-from-redis
//# An `MSET` over several shards commits all of its keys or none.
/// Two connections set the same keys, one on each shard, at once. Whichever
/// comes last, both keys are of the same one.
#[test]
fn an_mset_over_two_shards_sets_all_or_none() {
    SimRuntime::with_seed(4).block_on(async {
        let mut cluster = Cluster::start(2, 3, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        let split = cluster.split(&group::prefix(&counter(SPLIT_AT))).await;
        assert_eq!(split, Outcome::Acked, "split");
        cluster.settle().await.unwrap();
        let keyspace = OneSpace::new(cluster, SpaceId::DEFAULT);
        let server = Server::default();
        let mut one = Connection::new(&keyspace, &server, 1);
        let mut other = Connection::new(&keyspace, &server, 2);
        for round in 0..20 {
            let set = |by: &str| format!("MSET counter/0 {by}{round:02} counter/3 {by}{round:02}");
            let (ours, theirs) = (set("a"), set("b"));
            let both = join(redis(&mut one, &ours), redis(&mut other, &theirs));
            let (first, second) = Box::pin(both).await;
            assert!(
                [&first, &second].iter().any(|told| *told == "+OK\r\n"),
                "{round}: {first}, {second}"
            );
            let held = redis(&mut one, "MGET counter/0 counter/3").await;
            let whole = ["a", "b"].map(|by| {
                let value = format!("$3\r\n{by}{round:02}\r\n");
                format!("*2\r\n{value}{value}")
            });
            assert!(whole.contains(&held), "{round}: {held}");
        }
        drop((one, other));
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
        let keyspace = OneSpace::new(cluster, SpaceId::DEFAULT);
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
                "-CROSSSLOT Keys in request don't hash to the same slot\r\n",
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

/// The app that sends the messages, on the first shard.
const SENDER: &str = "a";
/// The app that takes them, on the second shard.
const TAKER: &str = "b";
/// How many messages a run sends at most.
const MESSAGES: u64 = 12;

/// Where the sender counts the replies it heard: on both of its shards, in
/// the runs that split it at `later`.
const HEARD: [&[u8]; 2] = [b"heard/", b"told/"];

/// A stand-in for the apps' Wasm: `send` sends the taker a message
/// naming its argument, `take` counts the messages of each name it took,
/// and `heard` counts the replies to each its sender heard.
struct Messaging;

impl Messaging {
    /// Adds one to the count under `key`.
    fn count(session: &mut Calling<'_, '_>, key: Vec<u8>) -> Result<(), Unread> {
        let counted = session.value(&key)?.map_or(0, |held| count(&held));
        let next = (counted + 1).to_string().into_bytes();
        session.write(WriteBatch::new().put(key, next));
        Ok(())
    }
}

impl Interpret for Messaging {
    fn interpret(
        &self,
        _body: Body<'_>,
        call: &Call,
        session: &mut Calling<'_, '_>,
    ) -> Interpreted {
        let (Some(procedure), Some(name)) = (call.procedure_name(), call.args().first()) else {
            return Interpreted::Failed(b"no procedure".to_vec());
        };
        let counted = match procedure {
            b"send" => {
                let message = Message::new(app(TAKER), b"take", Vec::new(), vec![name.clone()]);
                let heard = Outcall::to(Recipient::App(message), b"heard");
                let heard = heard.with_prefixes(vec![Vec::new()]);
                session.call_out(heard.with_context(name.clone()));
                Ok(())
            }
            b"take" => Self::count(session, in_area(TAKER, b"taken/", name)),
            b"heard" => HEARD
                .into_iter()
                .try_for_each(|at| Self::count(session, in_area(SENDER, at, name))),
            _ => return Interpreted::Failed(b"unknown".to_vec()),
        };
        match counted {
            Ok(()) => Interpreted::Replied(b"ok".to_vec()),
            Err(_) => Interpreted::Failed(b"unread".to_vec()),
        }
    }

    fn register(&self, _code: &[u8]) -> Result<Library, String> {
        Err("no libraries".to_owned())
    }
}

fn app(name: &str) -> AppName {
    name.parse().unwrap()
}

/// The key `what` `name` in the area of the app `name`d.
fn in_area(app: &str, what: &[u8], name: &[u8]) -> Vec<u8> {
    [format!("app/{app}/").as_bytes(), what, name].concat()
}

/// The count under `key` that every replica agrees on.
fn counted(holdings: &Holdings, key: &[u8]) -> i64 {
    holdings.get(key).map_or(0, |held| count(&held))
}

/// The messages `shard`'s leader awaits answers to, as its node's chore
/// would deliver them.
async fn awaited(cluster: &Cluster, shard: ShardId) -> Vec<(OutcallId, Sent)> {
    let now = cluster.now();
    cluster
        .read_in(shard, |state| {
            state
                .outbox()
                .filter_map(|(id, sent)| match sent.outcall().sending(now)? {
                    Recipient::App(_) => Some((id, sent.clone())),
                    Recipient::Web(_) | Recipient::Later(_) | _ => None,
                })
                .collect()
        })
        .await
        .unwrap_or_default()
}

/// Whether the answers to deliveries may be lost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answers {
    /// A third of them are.
    Lost,
    /// Each reaches the sender's shard.
    Kept,
}

/// Delivers what `shard` awaits, each message once or twice, and answers
/// the sender with what came back, unless `answers` lose it.
async fn deliver(cluster: &Cluster, shard: ShardId, rng: &mut Rng, answers: Answers) {
    let awaited = awaited(cluster, shard).await;
    if !cluster.firm(shard).await {
        return;
    }
    for (id, sent) in awaited {
        let call = Call::delivered(&sent).expect("stamped");
        for _ in 0..=rng.below(2) {
            let Ok(reply) = Direct::new(cluster).run_call(SpaceId::DEFAULT, &call).await else {
                // Delivered again on a later round, as a node's chore does.
                continue;
            };
            if answers == Answers::Lost && rng.below(3) == 0 {
                continue;
            }
            let outcalled = Outcalled::replied(id, Ok(reply));
            let handler = Call::answering(&outcalled, &sent);
            // One that came to nothing runs again on a later round.
            let _ran = Direct::new(cluster)
                .run_call(SpaceId::DEFAULT, &handler)
                .await;
        }
    }
}

/// Sends messages from one shard's app, or one on both, to another's while
/// replicas crash, restart and get cut off, deliveries come twice and
/// answers are lost: the names the sender was told it sent.
fn send_messages(seed: u64) -> u64 {
    SimRuntime::with_seed(seed).block_on(async {
        let _given = interpret_with(Language::Wasm, Arc::new(Messaging));
        let mut rng = Rng::new(seed);
        let mut cluster = Cluster::start(seed, 3, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        for name in [SENDER, TAKER] {
            let installed = cluster.install(app(name), b"messaging".to_vec()).await;
            assert!(
                matches!(installed, Some(StorageOutcome::Committed(_))),
                "installed {name}: {installed:?}"
            );
        }
        // Every other run, the sender's keys lie on both: it sends as a
        // transaction across them.
        let theirs = format!("app/{TAKER}/").into_bytes();
        let at = if seed.is_multiple_of(2) {
            theirs.clone()
        } else {
            in_area(SENDER, b"later", b"")
        };
        assert_eq!(cluster.split(&at).await, Outcome::Acked, "split");
        cluster.settle().await.unwrap();
        let second = cluster.locate(SpaceId::DEFAULT, &theirs).unwrap();
        assert_ne!(second, ShardId::FIRST, "the taker has a shard of its own");
        let mut sent = 0;
        let mut told = 0;
        for _ in 0..STEPS {
            match rng.below(100) {
                0..30 if sent < MESSAGES => {
                    let name = sent.to_string().into_bytes();
                    sent += 1;
                    let sending = Call::app(app(SENDER), b"send".to_vec(), Vec::new(), vec![name]);
                    let ran = Direct::new(&cluster)
                        .run_call(SpaceId::DEFAULT, &sending)
                        .await;
                    told += u64::from(ran.is_ok());
                }
                0..70 => deliver(&cluster, ShardId::FIRST, &mut rng, Answers::Lost).await,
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
        for _ in 0..16 {
            if awaited(&cluster, ShardId::FIRST).await.is_empty() {
                break;
            }
            deliver(&cluster, ShardId::FIRST, &mut rng, Answers::Kept).await;
        }
        assert_eq!(
            awaited(&cluster, ShardId::FIRST).await.len(),
            0,
            "seed {seed}: every message answered"
        );
        cluster.settle().await.unwrap();
        let states = cluster.states().unwrap();
        let first: &Holdings = states.values().next().expect("a replica");
        for (id, state) in &states {
            assert_eq!(state, first, "seed {seed}: {id} agrees");
        }
        let mut heard = 0;
        for name in (0..sent).map(|name| name.to_string().into_bytes()) {
            let taken = counted(first, &in_area(TAKER, b"taken/", &name));
            let [answered, too] = HEARD.map(|key| counted(first, &in_area(SENDER, key, &name)));
            assert_eq!(
                answered, too,
                "seed {seed}: heard on both shards, or on none"
            );
            assert!(taken <= 1, "seed {seed}: taken at most once");
            assert_eq!(answered, taken, "seed {seed}: heard once what was taken");
            heard += u64::try_from(answered).unwrap();
        }
        assert!(heard >= told, "seed {seed}: each message sent is heard");
        cluster.shutdown().unwrap();
        heard
    })
}

#[test]
fn messages_between_shards_run_once_and_their_replies_are_heard_once() {
    let seeds = oleaph_sim::seeds(DEFAULT_SEEDS, &[]).unwrap();
    let heard = each_seed(&seeds, send_messages).expect("every seed's run");
    // Apps on one shard and across both alike.
    for across in [false, true] {
        let runs = seeds.iter().zip(&heard);
        let mut runs = runs.filter(|(seed, _)| seed.is_multiple_of(2) != across);
        let none = runs.clone().count() == 0;
        assert!(
            none || runs.any(|(_, count)| *count > 0),
            "messages are heard, across: {across}: {heard:?}"
        );
    }
}

/// How often the disks are synced at least where a power loss may take
/// messages.
const PERIOD_MS: u64 = 1_000;
/// How many times the power goes in a run.
const POWER_LOSSES: u64 = 4;
/// How long the power stays at most.
const POWERED_MS: u64 = 1_500;

/// Brings back every node of `cluster`, which `seed` made, after the power of
/// all went, and has them go on without what their disks lost.
async fn restore(cluster: &mut Cluster, seed: u64) {
    if cluster.settle().await.is_err() {
        cluster.forfeit().await.unwrap();
    }
    cluster
        .settle()
        .await
        .unwrap_or_else(|error| panic!("seed {seed}: {error}"));
}

/// Has the sending app send its message `number`.
async fn send(cluster: &Cluster, number: u64) {
    let name = number.to_string().into_bytes();
    let call = Call::app(app(SENDER), b"send".to_vec(), Vec::new(), vec![name]);
    let _told = Direct::new(cluster).run_call(SpaceId::DEFAULT, &call).await;
}

/// Has the sending app send a message after the other, the next of which is
/// number `next`, and delivers them until it is stopped.
async fn keep_sending(cluster: &Cluster, next: &mut u64, rng: &mut Rng) -> Infallible {
    loop {
        // One that is cut off may have been sent.
        let number = *next;
        *next += 1;
        send(cluster, number).await;
        deliver(cluster, ShardId::FIRST, rng, Answers::Lost).await;
    }
}

/// Sends messages from one shard's app to another's and delivers them, both
/// shards syncing their disks only every so often, while the power of every
/// node goes again and again: how many were heard.
fn send_messages_through_power_losses(seed: u64) -> u64 {
    SimRuntime::with_seed(seed).block_on(async {
        let _given = interpret_with(Language::Wasm, Arc::new(Messaging));
        let mut rng = Rng::new(seed);
        let mut cluster = Cluster::start(seed, 3, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        for name in [SENDER, TAKER] {
            let installed = cluster.install(app(name), b"messaging".to_vec()).await;
            assert!(
                matches!(installed, Some(StorageOutcome::Committed(_))),
                "installed {name}: {installed:?}"
            );
        }
        let theirs = format!("app/{TAKER}/").into_bytes();
        assert_eq!(cluster.split(&theirs).await, Outcome::Acked, "split");
        cluster.settle().await.unwrap();
        let mut sent: u64 = 0;
        for loss in 0..POWER_LOSSES {
            let period = Duration::from_millis(1 + rng.below(PERIOD_MS));
            cluster.set_flush(if loss.is_multiple_of(2) {
                Flush::Every(period)
            } else {
                Flush::Leader(period)
            });
            let moment = Duration::from_millis(rng.below(POWERED_MS));
            let sending = keep_sending(&cluster, &mut sent, &mut rng);
            let _cut: Result<Infallible, _> = SimRuntime::timeout(moment, sending).await;
            for id in cluster.ids() {
                cluster.lose_power(id).unwrap();
            }
            restore(&mut cluster, seed).await;
        }
        for _ in 0..16 {
            deliver(&cluster, ShardId::FIRST, &mut rng, Answers::Kept).await;
        }
        cluster.settle().await.unwrap();
        let states = cluster.states().unwrap();
        let first: &Holdings = states.values().next().expect("a replica");
        let mut heard = 0;
        for name in (0..sent).map(|name| name.to_string().into_bytes()) {
            let taken = counted(first, &in_area(TAKER, b"taken/", &name));
            let answered = counted(first, &in_area(SENDER, b"heard/", &name));
            assert!(taken <= 1, "seed {seed}: taken at most once");
            assert_eq!(answered, taken, "seed {seed}: heard once what was taken");
            heard += u64::try_from(answered).unwrap();
        }
        cluster.shutdown().unwrap();
        heard
    })
}

//= docs/cluster.md#durability
//# a power loss never leaves a message that ran though nobody sent it
#[test]
fn a_power_loss_of_every_node_leaves_no_message_heard_but_not_taken() {
    let seeds = oleaph_sim::seeds(DEFAULT_SEEDS, &[]).unwrap();
    let heard = each_seed(&seeds, send_messages_through_power_losses).expect("every seed's run");
    assert!(heard.iter().sum::<u64>() > 0, "messages are heard");
}
