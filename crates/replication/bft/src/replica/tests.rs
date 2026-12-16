//! Four replicas on an in-memory network that delivers every message.

use oleaph_storage::Sure as _;
use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::thread;
use std::time::{Duration, SystemTime};

use futures_util::task::noop_waker_ref;
use oleaph_codec::Reader;
use oleaph_consensus::{Duty, NodeId, Peer, Reads, Replicated, Route, Transaction as _};
use oleaph_crypto::SigningKey;
use oleaph_shard::{Ceiling, Shard, ShardId, ShardState, Split};
use oleaph_storage::{Command, End, KvState, NamespaceId, Outcome, Span, Version, WriteBatch};
use oleaph_wal::Options;
use parking_lot::Mutex;
use tempfile::TempDir;

use super::terms::{Amendment, AmendmentCertificate, Granted, Setting, Terms};
use super::{
    Certified, Claim, Directory, Disallowed, Host, Journal, Keeping, Ledger, Listed, Listing,
    Parted, Peers, Replica, Settled, Unlisted,
};
use crate::chain::block::Order;
use crate::checkpoint::{Height, Interval, Part, Succession};
use crate::committee::{Division, Vouchers};
use crate::core::Message;
use crate::core::{Config, Core, Forge, Pace};
use crate::fixture::{self, DOMAIN, change_to, committee, key, vouchers};
use crate::rejection::Rejection;
use crate::view::Epoch;
use crate::view::{Time, View};

/// Messages in flight, as (from, to, message).
type Wire = Arc<Mutex<VecDeque<(NodeId, NodeId, Message)>>>;

#[derive(Debug)]
struct Loopback {
    node: NodeId,
    wire: Wire,
    /// The timers armed, oldest first.
    wakes: Arc<Mutex<Vec<(View, Duration)>>>,
    /// The members it learned of, and where they are.
    met: Arc<Mutex<BTreeMap<NodeId, Peer>>>,
    /// The shards its splits made.
    parted: Arc<Mutex<Vec<Parted>>>,
    /// The keys it was asked to make.
    forges: Arc<Mutex<Vec<Forge>>>,
    caller: SigningKey,
}

impl Host for Loopback {
    fn send(&self, to: NodeId, message: &Message) {
        self.wire.lock().push_back((self.node, to, message.clone()));
    }

    fn wake(&self, view: View, after: Duration) {
        self.wakes.lock().push((view, after));
    }

    fn meet(&self, node: NodeId, peer: &Peer) {
        drop(self.met.lock().insert(node, peer.clone()));
    }

    fn caller(&self) -> &SigningKey {
        &self.caller
    }

    fn part(&self, parted: &Parted) {
        self.parted.lock().push(parted.clone());
    }

    fn forge(&self, forge: Forge) {
        self.forges.lock().push(forge);
    }
}

struct Cluster {
    dir: TempDir,
    wire: Wire,
    replicas: BTreeMap<NodeId, Replica<Loopback>>,
}

fn open(dir: &TempDir, wire: &Wire, node: NodeId) -> Replica<Loopback> {
    open_on(
        dir,
        wire,
        node,
        Ledger::new(ShardState::default()),
        Interval::DEFAULT,
    )
}

/// Opens node `node`'s replica, starting from `ledger`, with a checkpoint
/// at every `interval`.
fn open_on(
    dir: &TempDir,
    wire: &Wire,
    node: NodeId,
    ledger: Ledger,
    interval: Interval,
) -> Replica<Loopback> {
    open_keeping(
        dir,
        wire,
        node,
        (ledger, interval),
        (Keeping::Inline, Pace::DEFAULT),
    )
}

/// Opens node `node`'s replica, starting from `ledger` with a checkpoint
/// at every `interval`, keeping the states as `keeping` says, its ranks
/// taking turns at `pace`.
fn open_keeping(
    dir: &TempDir,
    wire: &Wire,
    node: NodeId,
    (ledger, interval): (Ledger, Interval),
    (keeping, pace): (Keeping, Pace),
) -> Replica<Loopback> {
    let path = dir.path().join(node.to_string());
    let (journal, recovered) = Journal::open(path, Options::default()).unwrap();
    let journal = journal.keeping(keeping);
    let ledger = ledger
        .replay(&recovered, vouchers())
        .unwrap()
        .every(interval);
    let config = Config::new(node, key(node.get()), committee(), DOMAIN).paced(pace);
    let core = Core::recover(config, recovered);
    let host = Loopback {
        node,
        wire: Arc::clone(wire),
        wakes: Arc::default(),
        met: Arc::default(),
        parted: Arc::default(),
        forges: Arc::default(),
        caller: fixture::caller(),
    };
    Replica::start(core, journal, ledger, BTreeMap::new(), host)
}

impl Cluster {
    fn new() -> Self {
        Self::starting(|_| ShardState::default(), Interval::DEFAULT)
    }

    /// Four replicas, each starting from the state `state` gives its node,
    /// with a checkpoint at every `interval`.
    fn starting(state: impl Fn(NodeId) -> ShardState, interval: Interval) -> Self {
        Self::of(|node| Ledger::new(state(node)), interval)
    }

    /// Four replicas, each starting from the ledger `ledger` gives its
    /// node, with a checkpoint at every `interval`.
    fn of(ledger: impl Fn(NodeId) -> Ledger, interval: Interval) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let wire = Wire::default();
        let replicas = (1..=4)
            .map(NodeId::new)
            .map(|node| (node, open_on(&dir, &wire, node, ledger(node), interval)))
            .collect();
        Self {
            dir,
            wire,
            replicas,
        }
    }

    /// Delivers up to `count` messages.
    fn pump(&self, count: usize) {
        for _ in 0..count {
            let Some((from, to, message)) = self.wire.lock().pop_front() else {
                return;
            };
            if let Some(replica) = self.replicas.get(&to) {
                replica.receive(from, message);
            }
        }
    }

    /// Runs `future` to its end, delivering messages while it waits, and
    /// firing the timers armed last once none are in flight.
    fn run<T>(&self, future: impl Future<Output = T>) -> T {
        let mut future = pin!(future);
        let mut context = Context::from_waker(noop_waker_ref());
        for _ in 0..100 {
            if let Poll::Ready(value) = future.as_mut().poll(&mut context) {
                return value;
            }
            self.pump(50);
            if self.wire.lock().is_empty() {
                self.expire();
            }
        }
        panic!("never finished");
    }

    /// Fires the timer each replica armed last.
    fn expire(&self) {
        for replica in self.replicas.values() {
            let armed = replica.host.wakes.lock().last().copied();
            if let Some((view, _after)) = armed {
                replica.expire(view);
            }
        }
    }

    /// Delivers messages and fires timers until `done` holds. With none
    /// in flight it waits a moment too: a state written behind is written
    /// on a thread of its own, which a busy machine may run late.
    fn until(&self, done: impl Fn(&Self) -> bool) {
        for _ in 0..100 {
            if done(self) {
                return;
            }
            self.pump(2000);
            if self.wire.lock().is_empty() {
                thread::sleep(Duration::from_millis(5));
            }
            self.expire();
        }
        panic!("never got there");
    }

    fn replica(&self, node: u64) -> &Replica<Loopback> {
        &self.replicas[&NodeId::new(node)]
    }
}

fn put(key: &str, value: &str) -> Command {
    Command::Kv(WriteBatch::new().put(key, value))
}

#[test]
fn a_host_tells_the_time_by_the_system_clock() {
    let host = Loopback {
        node: NodeId::new(1),
        wire: Wire::default(),
        wakes: Arc::default(),
        met: Arc::default(),
        parted: Arc::default(),
        forges: Arc::default(),
        caller: fixture::caller(),
    };
    let before = Time::of(SystemTime::now());
    let now = host.now();
    assert!(now >= before, "{now} before {before}");
    assert!(
        now <= Time::of(SystemTime::now()),
        "{now} after the system clock"
    );
}

#[test]
fn the_committee_amends_the_terms_every_replica_decides_on() {
    let cluster = Cluster::new();
    let amendment = Amendment::new(0, Setting::Mix(NamespaceId::new(3)));
    let signatures: Vec<_> = (1..=3)
        .map(|node| cluster.replica(node).consent(&amendment).unwrap())
        .collect();
    let short = AmendmentCertificate::new(amendment.clone(), signatures.iter().take(2).cloned());
    assert!(
        cluster.run(cluster.replica(4).amend(short)).is_err(),
        "a quorum signs"
    );
    let certificate = AmendmentCertificate::new(amendment, signatures);
    let serial = cluster.run(cluster.replica(4).amend(certificate.clone()));
    assert_eq!(serial.unwrap(), 1, "amended");
    cluster.pump(2000);
    let mut expected = Terms::first();
    assert_eq!(expected.amend(&certificate, &vouchers()), Ok(1));
    for replica in cluster.replicas.values() {
        assert_eq!(replica.terms(), expected, "{}", replica.node());
    }
    assert!(
        cluster.run(cluster.replica(1).amend(certificate)).is_err(),
        "not twice"
    );
}

#[test]
fn a_shard_that_follows_no_registry_takes_no_listing() {
    let cluster = Cluster::new();
    let listed = Listed::new(Vec::new()).unwrap();
    let error = cluster.run(cluster.replica(1).list(&listed)).unwrap_err();
    assert!(error.to_string().contains("follows no registry"), "{error}");
    assert_eq!(cluster.replica(2).terms().following(), None, "unchanged");
}

#[test]
fn every_replica_takes_writes_and_reads_what_it_decided() {
    let cluster = Cluster::new();
    let outcome = cluster
        .run(cluster.replica(2).propose(put("a", "1")))
        .unwrap();
    let Outcome::Committed(version) = outcome else {
        panic!("{outcome:?}");
    };
    // Every replica decides the block in the end, and then the committee
    // goes quiet: there is nothing more to decide.
    cluster.pump(2000);
    assert!(cluster.wire.lock().is_empty(), "quiet");
    for replica in cluster.replicas.values() {
        let value =
            cluster.run(replica.read(|kv| kv.get(b"a").sure().as_deref().map(<[u8]>::to_vec)));
        assert_eq!(value.unwrap(), Some(b"1".to_vec()), "{}", replica.node());
        assert!(
            cluster.run(replica.read(KvState::version)).unwrap() >= version,
            "applied"
        );
        assert_eq!(replica.route(), Route::Here, "takes writes");
        assert!((1..=4).contains(&replica.node().get()), "its node");
        let tracks = replica.tracks();
        assert!(!tracks.is_empty(), "{}: turns on record", replica.node());
        for (member, track) in tracks {
            assert!((1..=4).contains(&member.get()), "a member's own: {member}");
            assert!(track.turns() > 0, "{member} had turns");
        }
    }
    assert_eq!(
        <Replica<Loopback> as Replicated>::READS,
        Reads::Decided,
        "reads"
    );
}

#[test]
fn members_sign_with_the_keys_their_hosts_make() {
    let cluster = Cluster::new();
    let _outcome = cluster
        .run(cluster.replica(2).propose(put("a", "1")))
        .unwrap();
    for (node, replica) in &cluster.replicas {
        let asked: Vec<Forge> = replica.host.forges.lock().drain(..).collect();
        assert!(!asked.is_empty(), "{node} asked for a key");
        for forge in asked {
            replica.forged(fixture::forged(node.get(), forge, 1));
        }
    }
    cluster.until(|cluster| {
        cluster
            .replicas
            .iter()
            .all(|(node, replica)| replica.introductions().last(*node).is_some())
    });
}

#[test]
fn a_transaction_commits_on_the_decided_state() {
    let cluster = Cluster::new();
    let replica = cluster.replica(3);
    let _put = cluster.run(replica.propose(put("k", "v"))).unwrap();
    let _gone = cluster.run(replica.propose(put("gone", "v"))).unwrap();
    let mut txn = cluster.run(replica.begin()).unwrap();
    assert_eq!(
        txn.get(b"k").unwrap(),
        Some(b"v".to_vec()),
        "reads its state"
    );
    txn.put("k", "w");
    txn.delete("gone");
    let all = txn
        .range(std::ops::Bound::Unbounded, std::ops::Bound::Unbounded)
        .unwrap();
    assert_eq!(
        all,
        vec![(b"k".to_vec(), b"w".to_vec())],
        "its own writes count"
    );
    let committed = cluster.run(txn.commit()).unwrap();
    let value = cluster.run(replica.read(|kv| kv.get(b"k").sure().as_deref().map(<[u8]>::to_vec)));
    assert_eq!(value.unwrap(), Some(b"w".to_vec()), "committed");
    let gone =
        cluster.run(replica.read(|kv| kv.get(b"gone").sure().as_deref().map(<[u8]>::to_vec)));
    assert_eq!(gone.unwrap(), None, "deleted");
    assert!(committed.get() > 0, "a version");
    let empty = cluster.run(replica.begin()).unwrap();
    let read_at = cluster.run(replica.read(KvState::version)).unwrap();
    assert!(
        cluster.run(empty.commit()).unwrap() <= read_at,
        "writes nothing"
    );
}

#[test]
fn one_replica_at_a_time_runs_the_chores() {
    let cluster = Cluster::new();
    let mine = cluster
        .replicas
        .values()
        .filter(|replica| replica.duty() == Duty::Mine)
        .count();
    assert_eq!(mine, 1, "the first view's leader");
    let members = cluster.replica(1).members();
    assert!(
        (1..=4).all(|node| members.votes(NodeId::new(node))),
        "voters"
    );
    assert_eq!(
        cluster.replica(1).shard(),
        ShardState::default().shard().clone(),
        "the shard"
    );
}

#[test]
fn a_restarted_replica_keeps_what_it_decided() {
    let mut cluster = Cluster::new();
    let _put = cluster
        .run(cluster.replica(1).propose(put("a", "1")))
        .unwrap();
    cluster.pump(2000);
    let before = cluster.run(cluster.replica(4).read(Clone::clone)).unwrap();
    drop(cluster.replicas.remove(&NodeId::new(4)));
    let again = open(&cluster.dir, &cluster.wire, NodeId::new(4));
    let after = cluster.run(again.read(Clone::clone)).unwrap();
    assert_eq!(after, before, "the same state");
    assert!(after.get(b"a").sure().is_some(), "with the write");
}

#[test]
fn a_view_without_progress_waits_for_each_rank_then_ever_more_slowly() {
    let cluster = Cluster::new();
    let replica = cluster.replica(1);
    let rank = (View::new(1), Duration::from_millis(200));
    assert_eq!(replica.host.wakes.lock().last(), Some(&rank), "on start");
    // Each later rank of the four takes its turn in turn.
    for _ in 0..2 {
        replica.expire(View::new(1));
        assert_eq!(
            replica.host.wakes.lock().last(),
            Some(&rank),
            "the next rank"
        );
    }
    replica.expire(View::new(1));
    let stall = (View::new(1), Duration::from_secs(1));
    assert_eq!(
        replica.host.wakes.lock().last(),
        Some(&stall),
        "the last rank"
    );
    // Nobody hears it: the ranks take their turns again, then it waits
    // twice as long.
    for _ in 0..3 {
        replica.expire(View::new(1));
        assert_eq!(replica.host.wakes.lock().last(), Some(&rank), "again");
    }
    replica.expire(View::new(1));
    let again = (View::new(1), Duration::from_secs(2));
    assert_eq!(replica.host.wakes.lock().last(), Some(&again), "backs off");
}

#[test]
fn ranks_take_turns_at_the_pace_the_replica_is_given() {
    let (dir, wire) = (tempfile::tempdir().unwrap(), Wire::default());
    let pace = Pace::new(Duration::from_millis(30));
    let replica = open_keeping(
        &dir,
        &wire,
        NodeId::new(1),
        (Ledger::new(ShardState::default()), Interval::DEFAULT),
        (Keeping::Inline, pace),
    );
    let rank = (View::new(1), pace.rank());
    assert_eq!(replica.host.wakes.lock().last(), Some(&rank), "on start");
    replica.expire(View::new(1));
    assert_eq!(replica.host.wakes.lock().last(), Some(&rank), "the next");
}

/// A checkpoint at every decided block.
fn every_block() -> Interval {
    Interval::new(std::num::NonZeroU64::MIN)
}

#[test]
fn the_committee_certifies_the_state_it_decided() {
    let cluster = Cluster::starting(|_| ShardState::default(), every_block());
    let _put = cluster
        .run(cluster.replica(1).propose(put("a", "1")))
        .unwrap();
    cluster.pump(2000);
    for replica in cluster.replicas.values() {
        let certificate = replica.checkpoint().unwrap();
        let checkpoint = certificate.checkpoint();
        assert!(checkpoint.height() >= Height::new(1), "{}", replica.node());
        assert_eq!(
            certificate.verify(&committee(), DOMAIN),
            Ok(()),
            "{}",
            replica.node()
        );
        let attested = replica.attested().expect("attested");
        assert!(attested.height() >= Height::new(1), "{}", replica.node());
        assert_eq!(
            attested.verify(&committee(), DOMAIN),
            Ok(()),
            "{}",
            replica.node()
        );
        let state = cluster.run(replica.read(Clone::clone)).unwrap();
        assert!(state.get(b"a").sure().is_some(), "applied");
        assert!(
            cluster.run(replica.propose(put("b", "2"))).is_ok(),
            "still serves"
        );
    }
}

#[test]
fn a_member_proves_the_state_its_committee_certified() {
    let cluster = Cluster::starting(|_| ShardState::default(), every_block());
    let _put = cluster
        .run(cluster.replica(1).propose(put("a", "1")))
        .unwrap();
    cluster.pump(2000);
    let replica = cluster.replica(1);
    let vouchers = replica.vouchers();
    assert_eq!(
        (vouchers.committee(), vouchers.domain()),
        (&committee(), DOMAIN),
        "its committee"
    );
    let mut bytes = Vec::new();
    vouchers.encode(&mut bytes).unwrap();
    let mut reader = Reader::new(&bytes);
    assert_eq!(
        Vouchers::decode(&mut reader),
        Ok(vouchers.clone()),
        "round trip"
    );
    reader.finish().unwrap();
    let certified = replica.certify(&Claim::State).expect("certified");
    let mut proof = Vec::new();
    certified.encode(&mut proof).unwrap();
    let mut proved = Reader::new(&proof);
    let read = Certified::decode(&mut proved).unwrap();
    proved.finish().unwrap();
    assert_eq!(read, certified, "round trip");
    let vouched = read.open(&vouchers).expect("vouched");
    let newest = cluster.run(replica.read(KvState::version)).unwrap();
    assert_eq!(vouched.state().unwrap().version(), newest, "its state");
}

#[test]
fn a_member_proves_spans_of_one_state_for_a_follower() {
    let cluster = Cluster::starting(|_| ShardState::default(), every_block());
    let _put = cluster
        .run(cluster.replica(1).propose(put("a", "1")))
        .unwrap();
    cluster.pump(2000);
    let replica = cluster.replica(1);
    let spans = [Span::FULL, Span::new("a", End::Unbounded).unwrap()];
    let listed = replica.listed(&spans).expect("listed");
    let mut bytes = Vec::new();
    listed.encode(&mut bytes).unwrap();
    assert_eq!(Listed::decode(&bytes), Ok(listed.clone()), "round trip");
    let single = Listed::new(vec![replica.certify(&Claim::Keys(Span::FULL)).unwrap()]).unwrap();
    let mut one = Vec::new();
    single.encode(&mut one).unwrap();
    assert!(bytes.len() > one.len(), "a proof for each span");
    assert_eq!(
        replica.listed(&vec![Span::FULL; 17]),
        None,
        "more spans than a listing holds"
    );
    assert_eq!(
        replica.listing(&listed),
        Err(Unlisted::Unfollowed),
        "a shard that follows no registry"
    );
}

/// A registry that lists, at a version as many as its keys are, a split
/// of the span in epoch 0 at `m` to shard 8, and the committee of shard 8.
#[derive(Debug)]
struct Splitting;

impl Directory for Splitting {
    fn spans(&self, _here: ShardId) -> Vec<Span> {
        vec![Span::FULL]
    }

    fn list(&self, _here: ShardId, entries: &[(Vec<u8>, Vec<u8>)]) -> Result<Listing, Disallowed> {
        let version = u64::try_from(entries.len()).map_err(Disallowed::new)?;
        let split = Split::new("m", ShardId::new(8), oleaph_shard::Epoch::ZERO);
        let peers = Peers::none().with(ShardId::new(8), vouchers());
        Ok(Listing::new(version, peers, Granted::default()).splitting(split, Granted::default()))
    }
}

#[test]
fn every_member_tells_its_node_of_the_shard_a_split_made() {
    let registry = Cluster::starting(|_| ShardState::default(), every_block());
    let _put = registry
        .run(registry.replica(1).propose(put("x", "1")))
        .unwrap();
    registry.pump(2000);
    let listed = registry.replica(1).listed(&[Span::FULL]).expect("listed");
    let at = fixture::shard().id();
    let terms = Terms::first()
        .with(Setting::Peer(at, vouchers()))
        .with(Setting::Follow(at));
    let mut kv = KvState::default();
    let _applied = kv.apply(Version::new(1), put("z", "2")).sure();
    let state = ShardState::new(Shard::whole(NamespaceId::DEFAULT, ShardId::new(7)), kv);
    let follower = Cluster::of(
        |_| {
            Ledger::new(state.clone())
                .on(terms.clone())
                .listed(Arc::new(Splitting))
        },
        Interval::DEFAULT,
    );
    assert_eq!(follower.run(follower.replica(1).list(&listed)).unwrap(), 1);
    let recorded = follower.replica(2).splits(&listed).unwrap();
    assert_eq!(
        recorded.iter().map(Split::right).collect::<Vec<_>>(),
        [ShardId::new(8)],
        "the split the registry records"
    );
    follower.until(|cluster| {
        cluster
            .replicas
            .values()
            .all(|replica| !replica.host.parted.lock().is_empty())
    });
    for replica in follower.replicas.values() {
        let parted = replica.host.parted.lock().clone();
        let [right] = parted.as_slice() else {
            panic!("one new shard: {parted:?}");
        };
        assert_eq!(right.shard(), ShardId::new(8), "{}", replica.node());
        assert_eq!(right.vouchers(), Some(&vouchers()), "as listed");
        let right = Ledger::born(right.clone());
        assert_eq!(
            right.kv().get(b"z").sure().as_deref(),
            Some(b"2".as_slice()),
            "its keys"
        );
    }
    // A node that stopped before it started the new shard's replica
    // learns of it again as its journal replays.
    let mut follower = follower;
    let node = NodeId::new(1);
    drop(follower.replicas.remove(&node));
    let path = follower.dir.path().join(node.to_string());
    let (_journal, recovered) = Journal::open(path, Options::default()).unwrap();
    let mut again = Vec::new();
    let replayed = Ledger::new(state)
        .on(terms)
        .listed(Arc::new(Splitting))
        .replay_parting(&recovered, vouchers(), |parted| again.push(parted.shard()))
        .unwrap();
    assert_eq!(again, [ShardId::new(8)], "replayed");
    assert_eq!(replayed.kv().get(b"z").sure(), None, "split again");
}

#[test]
fn a_replica_whose_state_differs_stops() {
    let odd = NodeId::new(4);
    let cluster = Cluster::starting(
        |node| {
            let mut state = ShardState::default();
            if node == odd {
                let _applied = state.apply(Version::new(1), put("x", "y"));
            }
            state
        },
        every_block(),
    );
    let _put = cluster
        .run(cluster.replica(1).propose(put("a", "1")))
        .unwrap();
    cluster.pump(2000);
    let replica = cluster.replica(4);
    let certified = replica.checkpoint().unwrap();
    assert_eq!(
        certified.verify(&committee(), DOMAIN),
        Ok(()),
        "the others certified theirs"
    );
    let refused = cluster.run(replica.propose(put("b", "2")));
    assert!(
        refused
            .unwrap_err()
            .to_string()
            .contains("is not the one the committee certified"),
        "stopped"
    );
    // The others go on without it.
    let _again = cluster
        .run(cluster.replica(2).propose(put("c", "3")))
        .unwrap();
}

#[test]
fn a_replica_restarts_from_its_certified_state() {
    let mut cluster = Cluster::starting(|_| ShardState::default(), every_block());
    for key in ["a", "b", "c"] {
        let _put = cluster
            .run(cluster.replica(1).propose(put(key, "1")))
            .unwrap();
    }
    cluster.pump(2000);
    let node = NodeId::new(4);
    let before = cluster.run(cluster.replica(4).read(Clone::clone)).unwrap();
    let certified = cluster.replica(4).checkpoint().unwrap();
    drop(cluster.replicas.remove(&node));
    let states = cluster.dir.path().join(node.to_string()).join("states");
    assert_eq!(
        std::fs::read_dir(&states)
            .unwrap()
            .filter(|entry| entry.as_ref().unwrap().path().is_file())
            .count(),
        1,
        "the certified state only"
    );
    let again = open_on(
        &cluster.dir,
        &cluster.wire,
        node,
        Ledger::new(ShardState::default()),
        every_block(),
    );
    let after = cluster.run(again.read(Clone::clone)).unwrap();
    assert_eq!(after, before, "the same state");
    assert!(
        again
            .checkpoint()
            .is_none_or(|known| known.height() >= certified.height()),
        "no older checkpoint"
    );
    drop(cluster.replicas.insert(node, again));
    let _later = cluster
        .run(cluster.replica(2).propose(put("d", "1")))
        .unwrap();
    cluster.pump(2000);
    let held = cluster.run(
        cluster
            .replica(4)
            .read(|kv| kv.get(b"d").sure().as_deref().map(<[u8]>::to_vec)),
    );
    assert_eq!(held.unwrap(), Some(b"1".to_vec()), "and goes on deciding");
}

#[test]
fn a_committee_certifies_states_written_behind_and_restarts_from_them() {
    let dir = tempfile::tempdir().unwrap();
    let wire = Wire::default();
    let open = |node| {
        let ledger = Ledger::new(ShardState::default());
        open_keeping(
            &dir,
            &wire,
            node,
            (ledger, every_block()),
            (Keeping::Behind, Pace::DEFAULT),
        )
    };
    let replicas = (1..=4).map(NodeId::new).map(|node| (node, open(node)));
    let mut cluster = Cluster {
        replicas: replicas.collect(),
        wire: Arc::clone(&wire),
        dir: tempfile::tempdir().unwrap(),
    };
    for key in ["a", "b", "c"] {
        let _put = cluster
            .run(cluster.replica(1).propose(put(key, "1")))
            .unwrap();
    }
    // The states are shared once written, at the events that follow:
    // the last block's too, though no checkpoint comes after it.
    cluster.until(|cluster| {
        cluster.replicas.values().all(|replica| {
            let height = replica.inner.lock().ledger.height();
            height >= Height::new(3)
                && replica
                    .checkpoint()
                    .is_some_and(|certified| certified.height() == height)
        })
    });
    let node = NodeId::new(4);
    let before = cluster.run(cluster.replica(4).read(Clone::clone)).unwrap();
    let certified = cluster.replica(4).checkpoint().unwrap();
    // Dropping the replica waits for what it writes.
    drop(cluster.replicas.remove(&node));
    let states = dir.path().join(node.to_string()).join("states");
    let kept = format!("{:020}.state", certified.height().get());
    assert!(states.join(kept).exists(), "the certified state is kept");
    let again = open(node);
    let after = cluster.run(again.read(Clone::clone)).unwrap();
    assert_eq!(after, before, "the same state");
}

#[test]
fn a_replica_far_behind_takes_the_certified_state_from_the_others() {
    let mut cluster = Cluster::starting(|_| ShardState::default(), every_block());
    let node = NodeId::new(4);
    // It hears nothing while the others decide, certify and let the
    // blocks go.
    let away = cluster.replicas.remove(&node).unwrap();
    for key in ["a", "b", "c"] {
        let _put = cluster
            .run(cluster.replica(1).propose(put(key, "1")))
            .unwrap();
    }
    cluster.pump(2000);
    let certified = cluster.replica(1).checkpoint().unwrap();
    assert!(certified.height() >= Height::new(3), "certified");
    drop(cluster.replicas.insert(node, away));
    let _put = cluster
        .run(cluster.replica(2).propose(put("d", "1")))
        .unwrap();
    for _ in 0..20 {
        cluster.pump(2000);
        cluster.expire();
    }
    let theirs = cluster.run(cluster.replica(1).read(Clone::clone)).unwrap();
    let mine = cluster.run(cluster.replica(4).read(Clone::clone)).unwrap();
    assert_eq!(mine, theirs, "the same state");
    assert!(
        cluster
            .replica(4)
            .checkpoint()
            .is_some_and(|known| known.height() >= certified.height()),
        "the certified checkpoint"
    );
    let _later = cluster
        .run(cluster.replica(4).propose(put("e", "1")))
        .unwrap();
    cluster.pump(2000);
    let held = cluster.run(
        cluster
            .replica(1)
            .read(|kv| kv.get(b"e").sure().as_deref().map(<[u8]>::to_vec)),
    );
    assert_eq!(held.unwrap(), Some(b"1".to_vec()), "and goes on deciding");
    cluster.pump(2000);
    let before = cluster.run(cluster.replica(4).read(Clone::clone)).unwrap();
    drop(cluster.replicas.remove(&node));
    let again = open_on(
        &cluster.dir,
        &cluster.wire,
        node,
        Ledger::new(ShardState::default()),
        every_block(),
    );
    let after = cluster.run(again.read(Clone::clone)).unwrap();
    assert_eq!(after, before, "it restarts from the state it took");
}

#[test]
fn a_replica_behind_takes_only_the_chunks_its_kept_states_lack() {
    let big = |_| {
        let mut state = ShardState::default();
        let batch = (0_u32..40_000).fold(WriteBatch::new(), |batch, key| {
            batch.put(key.to_be_bytes(), [3; 128])
        });
        let _applied = state.apply(Version::new(1), Command::Kv(batch));
        state
    };
    let mut cluster = Cluster::starting(big, every_block());
    let _first = cluster
        .run(cluster.replica(1).propose(put("a", "1")))
        .unwrap();
    cluster.pump(2000);
    let node = NodeId::new(4);
    let kept = cluster.replica(4).checkpoint().unwrap();
    let away = cluster.replicas.remove(&node).unwrap();
    for key in ["b", "c"] {
        let _away = cluster
            .run(cluster.replica(1).propose(put(key, "1")))
            .unwrap();
    }
    cluster.pump(2000);
    let certified = cluster.replica(1).checkpoint().unwrap();
    assert!(certified.height() > kept.height(), "certified past it");
    drop(cluster.replicas.insert(node, away));
    let _back = cluster
        .run(cluster.replica(2).propose(put("d", "1")))
        .unwrap();
    let mut asked = std::collections::BTreeSet::new();
    for _ in 0..20 {
        for _ in 0..2000 {
            let Some((from, to, message)) = cluster.wire.lock().pop_front() else {
                break;
            };
            if let Message::Want(_, Part::Chunk(index)) = &message
                && from == node
            {
                let _new = asked.insert(*index);
            }
            if let Some(replica) = cluster.replicas.get(&to) {
                replica.receive(from, message);
            }
        }
        cluster.expire();
    }
    let theirs = cluster.run(cluster.replica(1).read(Clone::clone)).unwrap();
    let mine = cluster.run(cluster.replica(4).read(Clone::clone)).unwrap();
    assert_eq!(mine, theirs, "the same state");
    assert!(!asked.is_empty(), "it took the state from the others");
    assert!(
        asked.len() <= 3,
        "its own chunk, the shard's head and the chunk written: {asked:?}"
    );
}

/// How many parts of a checkpoint's state `node` asked for, in flight.
fn wants_from(cluster: &Cluster, node: NodeId) -> usize {
    cluster
        .wire
        .lock()
        .iter()
        .filter(|(from, _, message)| *from == node && matches!(message, Message::Want(..)))
        .count()
}

#[test]
fn only_a_replica_behind_the_certified_state_asks_for_it() {
    let mut cluster = Cluster::starting(|_| ShardState::default(), every_block());
    let node = NodeId::new(4);
    let away = cluster.replicas.remove(&node).unwrap();
    for key in ["a", "b"] {
        let _put = cluster
            .run(cluster.replica(1).propose(put(key, "1")))
            .unwrap();
    }
    cluster.pump(2000);
    cluster.wire.lock().clear();
    let certified = cluster.replica(1).checkpoint().unwrap();

    // One as far as the checkpoint has nothing to ask.
    let level = NodeId::new(1);
    cluster
        .replica(1)
        .receive(NodeId::new(2), Message::Certified(certified.clone()));
    assert_eq!(wants_from(&cluster, level), 0, "level");

    // One behind asks for the manifest, once however often it hears.
    away.receive(level, Message::Certified(certified.clone()));
    assert_eq!(wants_from(&cluster, node), 1, "the manifest");
    away.receive(NodeId::new(2), Message::Certified(certified));
    assert_eq!(wants_from(&cluster, node), 1, "asked already");

    // An expired view asks again: the answer may have been lost.
    cluster.wire.lock().clear();
    let armed = away.host.wakes.lock().last().copied().unwrap();
    away.expire(armed.0);
    assert_eq!(wants_from(&cluster, node), 1, "asks again");
}

#[test]
fn members_that_second_a_change_through_the_blocks_hand_the_shard_on() {
    let cluster = Cluster::new();
    let change = change_to(1, &[1, 2, 3]).change().clone();
    let stale = change_to(2, &[1, 2, 3]).change().clone();
    let refused = cluster.run(cluster.replica(1).second(stale));
    assert!(refused.is_err(), "not the next epoch");
    for node in 1..=2 {
        cluster
            .run(cluster.replica(node).second(change.clone()))
            .unwrap();
    }
    assert_eq!(cluster.replica(1).epoch(), Epoch::FIRST, "two second it");
    cluster.until(|cluster| (1..=2).all(|node| cluster.replica(node).seconded(&change)));
    assert!(!cluster.replica(3).seconded(&change), "not 3 yet");
    cluster
        .run(cluster.replica(3).second(change.clone()))
        .unwrap();
    cluster.until(|cluster| (1..=3).all(|node| cluster.replica(node).epoch() == Epoch::new(1)));
    let late = cluster.run(cluster.replica(4).second(change));
    assert!(late.is_err(), "the epoch ended");
}

#[test]
fn members_that_endorse_a_split_through_the_blocks_sign_it_for_the_registry() {
    let cluster = Cluster::new();
    let tiny = Ceiling::new(std::num::NonZeroU64::MIN);
    assert_eq!(cluster.replica(1).division(tiny), None, "no keys to split");
    for (key, value) in [("a", "1"), ("z", "2")] {
        let _put = cluster
            .run(cluster.replica(1).propose(put(key, value)))
            .unwrap();
    }
    cluster.until(|cluster| {
        cluster
            .replicas
            .values()
            .all(|replica| replica.division(tiny).is_some())
    });
    let halved = Division::new(fixture::shard().id(), oleaph_shard::Epoch::ZERO, "z");
    assert_eq!(cluster.replica(4).division(tiny), Some(halved), "its own");
    assert_eq!(cluster.replica(4).division(Ceiling::BFT), None, "small yet");
    let division = Division::new(fixture::shard().id(), oleaph_shard::Epoch::ZERO, "m");
    for node in 1..=2 {
        cluster
            .run(cluster.replica(node).divide(division.clone()))
            .unwrap();
    }
    cluster.until(|cluster| (1..=2).all(|node| cluster.replica(node).divides(&division)));
    assert!(!cluster.replica(3).divides(&division), "not 3 yet");
    assert_eq!(
        cluster.replica(3).division(tiny),
        Some(division.clone()),
        "the one others endorse"
    );
    assert_eq!(cluster.replica(1).divided(), None, "two endorse it");
    cluster
        .run(cluster.replica(3).divide(division.clone()))
        .unwrap();
    cluster.until(|cluster| {
        cluster
            .replicas
            .values()
            .all(|replica| replica.divided().is_some())
    });
    let (divided, signatures) = cluster.replica(4).divided().unwrap();
    assert_eq!(divided, division, "the split");
    assert_eq!(
        signatures.verify(&committee(), &division.statement(DOMAIN)),
        Ok(()),
        "a quorum's"
    );
    assert_eq!(
        cluster.replica(1).epoch(),
        Epoch::FIRST,
        "the committee stays"
    );
}

#[test]
fn a_committee_hands_the_shard_on_to_the_next() {
    let mut cluster = Cluster::new();
    let _put = cluster
        .run(cluster.replica(2).propose(put("a", "1")))
        .unwrap();
    let refused = cluster.run(
        cluster
            .replica(2)
            .submit(Order::Change(change_to(2, &[1, 2]))),
    );
    assert_eq!(
        refused.unwrap(),
        Settled::Refused(Rejection::OtherEpoch(Epoch::new(2), Epoch::FIRST)),
        "decided, and changes nothing"
    );
    let epoch = cluster.run(cluster.replica(1).change(change_to(1, &[1, 2, 3])));
    assert_eq!(epoch.unwrap(), Epoch::new(1), "the next epoch");
    cluster.until(|cluster| (1..=3).all(|node| cluster.replica(node).epoch() == Epoch::new(1)));
    let retired = cluster.run(cluster.replica(4).propose(put("x", "1")));
    assert!(retired.is_err(), "the member left out decides no more");
    let again = cluster.run(cluster.replica(1).change(change_to(1, &[1, 2, 3])));
    assert!(again.is_err(), "a change for an epoch that has begun");
    // The new committee decides, in a domain of its own.
    let _later = cluster
        .run(cluster.replica(3).propose(put("b", "2")))
        .unwrap();
    cluster.pump(2000);
    for node in 1..=3 {
        let state = cluster
            .run(cluster.replica(node).read(Clone::clone))
            .unwrap();
        assert_eq!(
            state.get(b"a").sure().as_deref(),
            Some(b"1".as_slice()),
            "{node} kept"
        );
        assert_eq!(
            state.get(b"b").sure().as_deref(),
            Some(b"2".as_slice()),
            "{node} decided"
        );
        let members = cluster.replica(node).members();
        assert!(!members.votes(NodeId::new(4)), "{node} decides without 4");
    }
    // A client that believes the charter's committee learns who decides
    // now from any member.
    let successions = cluster.replica(2).successions(Epoch::FIRST);
    assert_eq!(
        Succession::chain(&vouchers(), Epoch::FIRST, &successions)
            .unwrap()
            .0,
        Epoch::new(1),
        "how the epoch succeeded"
    );
    assert!(
        cluster.replica(2).successions(Epoch::new(1)).is_empty(),
        "nothing after the epoch it is in"
    );
    // A member restarted with the charter goes on in the epoch it
    // reached.
    let node = NodeId::new(1);
    let before = cluster.run(cluster.replica(1).read(Clone::clone)).unwrap();
    drop(cluster.replicas.remove(&node));
    let restarted = open(&cluster.dir, &cluster.wire, node);
    assert_eq!(restarted.epoch(), Epoch::new(1), "the epoch it reached");
    let after = cluster.run(restarted.read(Clone::clone)).unwrap();
    assert_eq!(after, before, "the same state");
    drop(cluster.replicas.insert(node, restarted));
    let _restarted = cluster
        .run(cluster.replica(1).propose(put("c", "3")))
        .unwrap();
}

#[test]
fn a_member_that_missed_the_end_of_an_epoch_follows_on() {
    let mut cluster = Cluster::new();
    let late = NodeId::new(3);
    // It hears nothing while the others decide the change and end the
    // epoch.
    let away = cluster.replicas.remove(&late).unwrap();
    let _put = cluster
        .run(cluster.replica(1).propose(put("a", "1")))
        .unwrap();
    let epoch = cluster.run(cluster.replica(1).change(change_to(1, &[1, 2, 3])));
    assert_eq!(epoch.unwrap(), Epoch::new(1), "the next epoch");
    cluster.until(|cluster| (1..=2).all(|node| cluster.replica(node).epoch() == Epoch::new(1)));
    assert_eq!(away.epoch(), Epoch::FIRST, "missed it");

    // The next committee has no quorum without it. Back, it times out in
    // the epoch it knows; the others show it how that epoch ended, and it
    // takes the state there and follows on.
    drop(cluster.replicas.insert(late, away));
    cluster.until(|cluster| cluster.replica(3).epoch() == Epoch::new(1));
    let _later = cluster
        .run(cluster.replica(3).propose(put("b", "2")))
        .unwrap();
    cluster.pump(2000);
    for node in 1..=3 {
        let state = cluster
            .run(cluster.replica(node).read(Clone::clone))
            .unwrap();
        assert_eq!(
            state.get(b"a").sure().as_deref(),
            Some(b"1".as_slice()),
            "{node} kept"
        );
        assert_eq!(
            state.get(b"b").sure().as_deref(),
            Some(b"2".as_slice()),
            "{node} decided"
        );
    }
}

/// Decides `command` through `node` and waits until every member of the
/// shard's newest epoch certified a checkpoint past the one that started
/// it.
fn certify_past_the_start(cluster: &Cluster, node: u64, command: Command) {
    let start = cluster.replica(node).checkpoint().unwrap();
    let _decided = cluster.run(cluster.replica(node).propose(command)).unwrap();
    cluster.until(|cluster| {
        cluster
            .replica(node)
            .checkpoint()
            .is_some_and(|newest| newest.supersedes(&start))
    });
}

#[test]
fn a_newcomer_takes_the_newest_state_and_joins() {
    let mut cluster = Cluster::starting(|_| ShardState::default(), every_block());
    let left = NodeId::new(4);
    let away = cluster.replicas.remove(&left).unwrap();
    let _put = cluster
        .run(cluster.replica(1).propose(put("a", "1")))
        .unwrap();
    let epoch = cluster.run(cluster.replica(1).change(change_to(1, &[1, 2, 3, 5])));
    assert_eq!(epoch.unwrap(), Epoch::new(1), "the next epoch");
    cluster.until(|cluster| (1..=3).all(|node| cluster.replica(node).epoch() == Epoch::new(1)));
    // The state at the end is gone once the new committee certifies one
    // of its own.
    certify_past_the_start(&cluster, 1, put("b", "2"));

    // Started with the charter, a newcomer knows only the first epoch.
    // The members show it how the epochs succeeded and the newest state,
    // and it takes that state and joins.
    let newcomer = NodeId::new(5);
    let joining = open_on(
        &cluster.dir,
        &cluster.wire,
        newcomer,
        Ledger::new(ShardState::default()),
        every_block(),
    );
    assert_eq!(joining.epoch(), Epoch::FIRST, "the charter's epoch");
    // The members learned where it is from the change.
    for node in 1..=3 {
        let met = cluster.replica(node).host.met.lock().clone();
        assert_eq!(
            met,
            fixture::peers(&[1, 2, 3, 5]),
            "{node} met the committee"
        );
    }
    drop(cluster.replicas.insert(newcomer, joining));
    cluster.until(|cluster| cluster.replica(5).epoch() == Epoch::new(1));
    let _joined = cluster
        .run(cluster.replica(5).propose(put("c", "3")))
        .unwrap();
    cluster.pump(2000);
    let state = cluster.run(cluster.replica(5).read(Clone::clone)).unwrap();
    for (key, value) in [("a", "1"), ("b", "2"), ("c", "3")] {
        assert_eq!(
            state.get(key.as_bytes()).sure().as_deref(),
            Some(value.as_bytes()),
            "{key}"
        );
    }

    // A member left out that missed it all retires, with nothing to take.
    drop(cluster.replicas.insert(left, away));
    cluster.until(|cluster| {
        cluster
            .run(cluster.replica(4).propose(put("x", "1")))
            .is_err()
    });
}

#[test]
fn a_member_that_missed_the_first_checkpoint_of_an_epoch_takes_it() {
    let mut cluster = Cluster::starting(|_| ShardState::default(), every_block());
    let late = NodeId::new(3);
    let away = cluster.replicas.remove(&late).unwrap();
    let _put = cluster
        .run(cluster.replica(1).propose(put("a", "1")))
        .unwrap();
    // The same members, in an epoch of their own, decide without it.
    let epoch = cluster.run(cluster.replica(1).change(change_to(1, &[1, 2, 3, 4])));
    assert_eq!(epoch.unwrap(), Epoch::new(1), "the next epoch");
    cluster.until(|cluster| {
        [1, 2, 4]
            .iter()
            .all(|node| cluster.replica(*node).epoch() == Epoch::new(1))
    });
    certify_past_the_start(&cluster, 1, put("b", "2"));

    drop(cluster.replicas.insert(late, away));
    cluster.until(|cluster| cluster.replica(3).epoch() == Epoch::new(1));
    let state = cluster.run(cluster.replica(3).read(Clone::clone)).unwrap();
    assert_eq!(
        state.get(b"b").sure().as_deref(),
        Some(b"2".as_slice()),
        "the newest state"
    );
}

/// The state node `node`'s replica in `cluster` serves.
fn read(cluster: &Cluster, node: u64) -> oleaph_consensus::Result<KvState> {
    cluster.run(cluster.replica(node).read(Clone::clone))
}

#[test]
fn a_member_that_missed_a_split_takes_the_new_shard_s_first_checkpoint() {
    let mut kv = KvState::default();
    let _applied = kv.apply(Version::new(1), put("z", "2")).sure();
    let right = Shard::whole(NamespaceId::DEFAULT, ShardId::new(8));
    let parted = Parted::new(ShardState::new(right, kv), Terms::first());
    let late = NodeId::new(4);
    let mut cluster = Cluster::of(
        |node| {
            if node == late {
                Ledger::awaiting(ShardId::new(8))
            } else {
                Ledger::born(parted.clone())
            }
        },
        Interval::DEFAULT,
    );
    assert!(read(&cluster, 4).is_err(), "it serves no state it lacks");
    let _put = cluster
        .run(cluster.replica(1).propose(put("a", "1")))
        .unwrap();
    // A shard a split made checkpoints at its first block, however long
    // the interval.
    cluster.until(|cluster| read(cluster, 4).is_ok());
    let first = cluster.replica(1).checkpoint().unwrap();
    assert_eq!(first.height(), Height::new(1), "the first block");
    let mine = read(&cluster, 4).unwrap();
    assert_eq!(mine, read(&cluster, 1).unwrap(), "the same state");
    assert_eq!(
        mine.get(b"z").sure().as_deref(),
        Some(b"2".as_slice()),
        "the keys handed on"
    );
    let _later = cluster
        .run(cluster.replica(4).propose(put("b", "1")))
        .unwrap();
    cluster.pump(2000);
    let held = read(&cluster, 1).unwrap();
    assert_eq!(
        held.get(b"b").sure().as_deref(),
        Some(b"1".as_slice()),
        "and goes on deciding"
    );
    let before = read(&cluster, 4).unwrap();
    drop(cluster.replicas.remove(&late));
    let again = open_on(
        &cluster.dir,
        &cluster.wire,
        late,
        Ledger::awaiting(ShardId::new(8)),
        Interval::DEFAULT,
    );
    let after = cluster.run(again.read(Clone::clone)).unwrap();
    assert_eq!(after, before, "it restarts from the state it took");
}

#[test]
fn a_replica_that_awaits_its_state_keeps_to_the_newest_checkpoint() {
    let cluster = Cluster::starting(|_| ShardState::default(), every_block());
    let mut certified = Vec::new();
    for key in ["a", "b"] {
        let _put = cluster
            .run(cluster.replica(1).propose(put(key, "1")))
            .unwrap();
        cluster.pump(2000);
        certified.push(cluster.replica(1).checkpoint().unwrap());
    }
    let [older, newer] = certified.as_slice() else {
        panic!("two checkpoints");
    };
    assert!(newer.supersedes(older), "{newer:?}");
    let apart = Cluster::of(|_| Ledger::awaiting(ShardId::new(8)), every_block());
    let awaiting = apart.replica(1);
    awaiting.receive(NodeId::new(2), Message::Certified(newer.clone()));
    awaiting.receive(NodeId::new(3), Message::Certified(older.clone()));
    assert_eq!(awaiting.checkpoint().as_ref(), Some(newer), "the newer one");
}

/// A ledger that takes the state another kept.
mod taken {
    use std::num::NonZeroU64;

    use oleaph_codec::Reader;
    use oleaph_shard::ShardState;
    use oleaph_storage::{Command, WriteBatch};

    use super::super::states::{decode, start};
    use super::super::{Ledger, Outline};
    use crate::chain::block::Block;
    use crate::chain::vote::Justify;
    use crate::checkpoint::{Height, Interval, Milestone};
    use crate::fixture::{ingress, order, vouchers};
    use crate::view::View;

    /// The command that writes `key`, as a block orders it.
    fn write(key: &str) -> Vec<u8> {
        let command = Command::Kv(WriteBatch::new().put(key, "1")).encode();
        let command = command.unwrap().payload().to_vec();
        order(&ingress(1, 0, command))
    }

    /// A ledger that keeps its state every other height, `heights`
    /// applied, with the state it kept at each checkpoint, framed.
    fn applied(heights: u8) -> (Ledger, Vec<(Milestone, Vec<u8>)>) {
        applied_from(heights, b"start")
    }

    /// As [`applied`], the consensus starting again at `start`.
    fn applied_from(heights: u8, start: &[u8]) -> (Ledger, Vec<(Milestone, Vec<u8>)>) {
        let every = Interval::new(NonZeroU64::new(2).unwrap());
        let mut ledger = Ledger::new(ShardState::default()).every(every);
        let mut kept = Vec::new();
        for height in 1..=heights {
            let commands = vec![write(&height.to_string())];
            let block = Block::untimed(View::new(height.into()), Justify::Genesis, commands);
            let _settled = ledger.apply(&block, &vouchers());
            if !ledger.falls() {
                continue;
            }
            let snapshot = ledger
                .checkpoint_from(&crate::Annals::default(), start)
                .unwrap();
            kept.push((snapshot.milestone(), ledger.encoded_from(start)));
        }
        (ledger, kept)
    }

    #[test]
    fn a_ledger_moves_on_to_the_state_another_kept() {
        let (whole, kept) = applied(5);
        let (fourth, encoded) = kept[1].clone();
        assert_eq!(fourth.height(), Height::new(4));
        let (mut behind, _) = applied(1);
        let before = behind.attested();
        // Not one that is not the state named, nor one that reads as none.
        assert!(behind.leap(kept[0].0, &encoded).is_err(), "another state");
        assert!(behind.leap(fourth, b"garbage").is_err(), "none");
        assert_eq!(behind.attested(), before, "as it was");
        let snapshot = behind.leap(fourth, &encoded).unwrap();
        assert_eq!(snapshot.milestone(), fourth);
        assert_eq!(behind.height(), Height::new(4));
        // It goes on as the one that applied every height.
        let fifth = Block::untimed(View::new(5), Justify::Genesis, vec![write("5")]);
        let _settled = behind.apply(&fifth, &vouchers());
        assert_eq!(behind.attested(), whole.attested());
        assert_eq!(behind.outline(), whole.outline());
        // A state no further than its own it does not move to.
        let (mut ahead, _) = applied(4);
        assert!(ahead.leap(fourth, &encoded).is_err(), "no further");
        let (mut further, _) = applied(5);
        assert!(further.leap(fourth, &encoded).is_err(), "behind it");
    }

    #[test]
    fn an_outline_shows_the_state_kept_last_under_the_attested_root() {
        let (ledger, kept) = applied(5);
        let outline = ledger.outline();
        let summary = outline.state(ledger.attested()).unwrap();
        assert_eq!(summary.kept(), kept[1].0);
        let (other, _) = applied(3);
        assert!(outline.state(other.attested()).is_err(), "another root");
        let mut bytes = Vec::new();
        outline.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        assert_eq!(Outline::decode(&mut reader), Ok(outline));
        assert_eq!(reader.remaining(), 0);
        let short = &bytes[..bytes.len() - 1];
        assert!(Outline::decode(&mut Reader::new(short)).is_err());
    }

    #[test]
    fn a_state_holds_where_the_consensus_starts_again_under_its_root() {
        let (_, here) = applied_from(2, b"here");
        let (_, there) = applied_from(2, b"there");
        let (state, encoded) = &here[0];
        assert_eq!(start(encoded).unwrap(), b"here");
        assert!(decode(encoded).is_ok(), "the state reads back");
        assert_ne!(*state, there[0].0, "the root covers it");
        let (ledger, _) = applied(1);
        assert!(!ledger.falls(), "no checkpoint at one");
    }
}
