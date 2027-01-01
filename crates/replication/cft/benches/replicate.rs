//! Writes through three replicas of `oleaph-cft` on loopback TCP, each
//! with a signed journal that syncs every write before it counts.
//!
//! One writer measures the latency of a write (from the proposal to the
//! leader applying it), many writers the throughput. Then the same for
//! reads under the leader's lease, which ask no other replica. Each peer gets one
//! connection that stays open; the core's thread writes every message it
//! has before it flushes. Run with `cargo bench -p oleaph-cft --bench
//! replicate`; `CFT_SECONDS` sets how long each round runs (default 5)
//! and `CFT_WRITERS` the writer counts (default `1,50`).
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::print_stdout,
    clippy::float_arithmetic,
    reason = "benchmark setup: a failure should panic, and the report of rates goes to stdout"
)]

use std::collections::{BTreeMap, HashMap};
use std::io::{BufReader, BufWriter, Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use oleaph_cft::{
    Config, Fast, FastId, Footprint, Handle, Index, Journal, Link, Machine, Mail, Node, NotLeader,
    Outcome, Patience, Ready, Start,
};
use oleaph_consensus::NodeId;
use oleaph_crypto::{Algorithm, SigningKey};
use oleaph_itf as _;
use oleaph_wal::{Integrity, Options};
use proptest as _;

/// A SET of a 16-byte key to a 64-byte value, roughly.
const COMMAND_LEN: usize = 96;

/// One connection per peer, opened on first use and again after a
/// failure. A message is a `u32` length and its binary form; a connection
/// starts with the sender's id.
struct Tcp {
    me: NodeId,
    peers: BTreeMap<NodeId, SocketAddr>,
    open: BTreeMap<NodeId, BufWriter<TcpStream>>,
    frame: Vec<u8>,
}

impl Tcp {
    fn writer(&mut self, to: NodeId) -> Option<&mut BufWriter<TcpStream>> {
        if !self.open.contains_key(&to) {
            let stream = TcpStream::connect(self.peers.get(&to)?).ok()?;
            stream.set_nodelay(true).ok()?;
            let mut writer = BufWriter::with_capacity(1 << 20, stream);
            writer.write_all(&self.me.get().to_le_bytes()).ok()?;
            let _none = self.open.insert(to, writer);
        }
        self.open.get_mut(&to)
    }
}

impl Link for Tcp {
    fn send(&mut self, to: NodeId, mail: Mail) {
        let mut frame = std::mem::take(&mut self.frame);
        frame.clear();
        mail.encode(&mut frame).unwrap();
        let len = u32::try_from(frame.len()).unwrap().to_le_bytes();
        let sent = self.writer(to).is_some_and(|writer| {
            writer
                .write_all(&len)
                .and_then(|()| writer.write_all(&frame))
                .is_ok()
        });
        if !sent {
            drop(self.open.remove(&to));
        }
        self.frame = frame;
    }

    fn flush(&mut self) {
        let failed: Vec<NodeId> = self
            .open
            .iter_mut()
            .filter_map(|(to, writer)| writer.flush().is_err().then_some(*to))
            .collect();
        for to in failed {
            drop(self.open.remove(&to));
        }
    }
}

/// Reads every connection to `listener` into `handle`.
fn accept(listener: TcpListener, handle: Handle) {
    let _acceptor = thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let handle = handle.clone();
            let _reader = thread::spawn(move || read(stream, &handle));
        }
    });
}

/// Reads one peer's connection until it closes.
fn read(stream: TcpStream, handle: &Handle) {
    stream.set_nodelay(true).unwrap();
    let mut reader = BufReader::with_capacity(1 << 20, stream);
    let Ok(id) = take::<8>(&mut reader) else {
        return;
    };
    let from = NodeId::new(u64::from_le_bytes(id));
    let mut body = Vec::new();
    while let Ok(len) = take::<4>(&mut reader) {
        body.resize(usize::try_from(u32::from_le_bytes(len)).unwrap(), 0);
        if reader.read_exact(&mut body).is_err() {
            return;
        }
        handle.deliver(from, Mail::decode(&body).unwrap());
    }
}

fn take<const N: usize>(reader: &mut impl std::io::Read) -> std::io::Result<[u8; N]> {
    let mut bytes = [0; N];
    reader.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// A map from keys to values, as a SET would leave it, and how far it
/// holds the log. It never takes a snapshot: its image is empty.
#[derive(Default)]
struct Kv {
    map: HashMap<Vec<u8>, Vec<u8>>,
    at: Index,
}

impl Machine for Kv {
    type Output = ();
    type Image = Vec<Vec<u8>>;
    type Stage = Vec<Vec<u8>>;
    type Imaging = Ready<Vec<Vec<u8>>>;

    fn apply(&mut self, index: Index, command: &[u8]) -> std::io::Result<()> {
        let (key, value) = command.split_at(16);
        let _former = self.map.insert(key.to_vec(), value.to_vec());
        self.at = index;
        Ok(())
    }

    fn apply_fast(&mut self, index: Index, fast: &Fast) -> std::io::Result<()> {
        self.apply(index, fast.command())
    }

    fn withhold(&mut self, _index: Index, _id: FastId) {}

    fn holds(&self, _id: FastId) -> bool {
        false
    }

    fn applied(&self) -> Index {
        self.at
    }

    fn footprint(&self) -> Footprint {
        Footprint::NONE
    }

    fn noted(&self) -> std::io::Result<Index> {
        Ok(Index::ZERO)
    }

    fn image(&mut self, _at: Index) -> std::io::Result<Vec<Vec<u8>>> {
        Err(std::io::Error::other("the benchmark takes no snapshots"))
    }

    fn hold(&mut self, _at: Index) -> std::io::Result<Ready<Vec<Vec<u8>>>> {
        Err(std::io::Error::other("the benchmark takes no snapshots"))
    }

    fn stage(&mut self, _size: u64, _at: Index) -> std::io::Result<Vec<Vec<u8>>> {
        Err(std::io::Error::other("the benchmark takes no snapshots"))
    }

    fn restore(&mut self, _stage: Vec<Vec<u8>>, _at: Index) -> std::io::Result<()> {
        Err(std::io::Error::other("the benchmark takes no snapshots"))
    }
}

struct Cluster {
    handles: BTreeMap<NodeId, Handle>,
    _nodes: Vec<Node>,
    _dir: tempfile::TempDir,
}

fn start() -> Cluster {
    let dir = tempfile::tempdir().unwrap();
    let voters: u64 = std::env::var("CFT_VOTERS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(3);
    let ids: Vec<NodeId> = (1..=voters).map(NodeId::new).collect();
    let listeners: BTreeMap<NodeId, TcpListener> = ids
        .iter()
        .map(|id| (*id, TcpListener::bind("127.0.0.1:0").unwrap()))
        .collect();
    let addrs: BTreeMap<NodeId, SocketAddr> = listeners
        .iter()
        .map(|(id, listener)| (*id, listener.local_addr().unwrap()))
        .collect();
    let mut handles = BTreeMap::new();
    let mut nodes = Vec::new();
    for (id, listener) in listeners {
        let config = Config::new(id, Patience::new(150, 300), 50, id.get());
        let key = SigningKey::from_seed(Algorithm::Ed25519, [u8::try_from(id.get()).unwrap(); 32]);
        let mut options = Options::default();
        if std::env::var_os("CFT_UNSIGNED").is_none() {
            options.integrity = Integrity::Signed(key);
        }
        let opened = Journal::open(dir.path().join(id.get().to_string()), options).unwrap();
        let link = Tcp {
            me: id,
            peers: addrs.clone(),
            open: BTreeMap::new(),
            frame: Vec::new(),
        };
        let node = Node::start(Start::new(config, opened, link, Kv::default())).unwrap();
        accept(listener, node.handle());
        let _none = handles.insert(id, node.handle());
        nodes.push(node);
    }
    // The first replica founds the shard; the others take it from it.
    let _founding = nodes
        .first()
        .unwrap()
        .handle()
        .found(ids.iter().copied().collect());
    Cluster {
        handles,
        _nodes: nodes,
        _dir: dir,
    }
}

impl Cluster {
    /// Waits for a leader and returns it.
    fn leader(&self) -> NodeId {
        let deadline = Instant::now().checked_add(Duration::from_secs(10)).unwrap();
        while Instant::now() < deadline {
            if let Some(leader) = self.handles.keys().find_map(|id| self.commits(*id)) {
                return leader;
            }
            thread::sleep(Duration::from_millis(20));
        }
        panic!("no leader");
    }

    /// Who committed a write proposed to `id`, if anyone did.
    fn commits(&self, id: NodeId) -> Option<NodeId> {
        match self.handles[&id].propose(vec![0; COMMAND_LEN]).wait()? {
            Outcome::Applied(..) => Some(id),
            Outcome::Refused(NotLeader::Follows(leader)) if leader != id => self.commits(leader),
            Outcome::Lost | Outcome::Refused(_) | _ => None,
        }
    }
}

/// What a round asks of the leader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Work {
    /// Commands to commit.
    Writes,
    /// Reads under the leader's lease.
    Reads,
}

/// The latencies of what `writers` asked in `length`, and how many the
/// leader refused.
fn round(handle: &Handle, writers: usize, length: Duration, work: Work) -> (Vec<Duration>, u64) {
    let stop = Arc::new(AtomicBool::new(false));
    let all = Arc::new(Mutex::new((Vec::new(), 0_u64)));
    let threads: Vec<_> = (0..writers)
        .map(|writer| {
            let handle = handle.clone();
            let stop = Arc::clone(&stop);
            let all = Arc::clone(&all);
            thread::spawn(move || {
                let (latencies, refused) = write(&handle, writer, &stop, work);
                let mut all = all.lock().unwrap();
                all.0.extend(latencies);
                all.1 = all.1.saturating_add(refused);
            })
        })
        .collect();
    thread::sleep(length);
    stop.store(true, Ordering::Relaxed);
    for thread in threads {
        thread.join().unwrap();
    }
    let (mut latencies, refused) = std::mem::take(&mut *all.lock().unwrap());
    latencies.sort_unstable();
    (latencies, refused)
}

/// One writer's writes, or reads, until `stop`: the latency of each one
/// that committed or was readable, and how many were not.
fn write(handle: &Handle, writer: usize, stop: &AtomicBool, work: Work) -> (Vec<Duration>, u64) {
    let mut latencies = Vec::new();
    let mut refused: u64 = 0;
    let mut n: u64 = 0;
    while !stop.load(Ordering::Relaxed) {
        let mut command = vec![0; COMMAND_LEN];
        command[..8].copy_from_slice(&u64::try_from(writer).unwrap().to_le_bytes());
        command[8..16].copy_from_slice(&n.to_le_bytes());
        n = n.wrapping_add(1);
        let started = Instant::now();
        let outcome = match work {
            Work::Writes => handle.propose(command).wait(),
            Work::Reads => handle.read().wait(),
        };
        match outcome {
            Some(Outcome::Applied(..) | Outcome::Readable(_)) => {
                latencies.push(started.elapsed());
            }
            _ => refused = refused.saturating_add(1),
        }
    }
    (latencies, refused)
}

/// The `per_mille`-th of 1000 quantiles of `sorted`.
fn quantile(sorted: &[Duration], per_mille: usize) -> Duration {
    let last = sorted.len().saturating_sub(1);
    let at = last
        .saturating_mul(per_mille)
        .checked_div(1000)
        .unwrap_or(0);
    sorted.get(at).copied().unwrap_or_default()
}

fn main() {
    let seconds: u64 = std::env::var("CFT_SECONDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(5);
    let counts: Vec<usize> = std::env::var("CFT_WRITERS")
        .unwrap_or_else(|_| "1,50".to_owned())
        .split(',')
        .map(|n| n.trim().parse().expect("a writer count"))
        .collect();
    // `cargo bench` passes `--bench`; a test run (`cargo test --benches`)
    // passes nothing and only checks that a write goes through.
    let measure = std::env::args().any(|arg| arg == "--bench");
    let cluster = start();
    let leader = cluster.leader();
    if !measure {
        println!("replicate: a write committed through n{}", leader.get());
        return;
    }
    let handle = &cluster.handles[&leader];
    let _warm = round(handle, 8, Duration::from_secs(1), Work::Writes);
    println!("work    clients  p50 ms  p99 ms     ops/s  refused");
    for work in [Work::Writes, Work::Reads] {
        for writers in counts.iter().copied() {
            let length = Duration::from_secs(seconds);
            let (latencies, refused) = round(handle, writers, length, work);
            let rate = f64::from(u32::try_from(latencies.len()).unwrap()) / length.as_secs_f64();
            println!(
                "{:<6}  {writers:>7}  {:>6.3}  {:>6.3}  {rate:>8.0}  {refused:>7}",
                format!("{work:?}").to_lowercase(),
                quantile(&latencies, 500).as_secs_f64() * 1e3,
                quantile(&latencies, 990).as_secs_f64() * 1e3,
            );
        }
    }
}
