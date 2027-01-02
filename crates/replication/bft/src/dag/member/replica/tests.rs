use oleaph_levels::Level;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::future::Future;
use std::num::NonZeroU64;
use std::ops::Bound;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::{Duration, SystemTime};

use futures_channel::oneshot;
use futures_util::FutureExt as _;
use futures_util::task::noop_waker_ref;
use oleaph_allowance::Allowance;
use oleaph_codec::Reader;
use oleaph_consensus::{
    Duty, Error, NodeId, Peer, Replicated as _, Result, Route, Transaction as _,
};
use oleaph_crypto::{Principal, SigningKey};
use oleaph_graph::Swap;
use oleaph_shard::{Ceiling, Shard, ShardId, ShardState, Source, Split};
use oleaph_storage::{
    Abort, Barred, Collect, Command as Write, Deadline, Digest, End, Install, KvState, Lacked,
    Outcome, Packed, SpaceId, Span, Version, WriteBatch,
};
use oleaph_turns::Whose;
use oleaph_wal::Options;
use parking_lot::Mutex;
use tempfile::TempDir;

use super::intake::{Charge, Handed, Listener, Waiter};
use super::usher::Usher;
use super::{Host, LONGEST_WAIT, Replica};
use crate::Docket;
use crate::checkpoint::{Height, Interval, Succession};
use crate::committee::{
    Change, ChangeCertificate, Committee, Domain, Endorsement, Tenure, Vouchers,
};
use crate::dag::member::Ran;
use crate::dag::member::apart::Audience as _;
use crate::dag::member::tests::When;
use crate::dag::{
    Applying, BlockId, Config, Depth, Given, Lane, Laned, Message, Parcel, Parting, Passed,
    Restart, Round, Standing, Trailed, Voter, Weight, Words,
};
use crate::fixture::{
    caller, change_in, change_to, committee, ingress, kept, key, key_in, keyring, peers, shard,
    vouchers, whom,
};
use crate::order::Gist;
use crate::order::callers::Callers;
use crate::order::{Asked, Forgery, Order, SignedBatch, SignedIngress};
use crate::order::{Division, Reshaping};
use crate::rejection::Rejection;
use crate::replica::Fate;
use crate::replica::{
    Amendment, AmendmentCertificate, Certified, Claim, DRIFT, Directory, Disallowed, Granted, Keys,
    Ledger, Listed, Listing, Lookup, Parted, Peers, Posted, Setting, Settled, Terms, Unlisted,
};
use crate::view::Pace;
use crate::view::{Epoch, Time};

const BEAT: Duration = Duration::from_nanos(8);

/// How long the tests' replicas wait for the leaders of a round first.
const PACE: Pace = Pace::new(Duration::from_secs(1));

/// How many bytes of the heights they applied the tests' replicas hold.
const TRAIL: u64 = 1 << 20;

/// When the tests' ingresses expire.
const EXPIRY: u64 = 1_000_000_000;

mod apps;
mod crowded;
mod held;
mod hosts;
mod lost;

/// When the nodes of a test have the shards that splits made on disk.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Keeping {
    #[default]
    AtOnce,
    /// Not before the test ends.
    Never,
}

/// What the replicas of a test share: the messages on their way, the
/// rounds they wait for, and their clock.
#[derive(Debug, Default)]
struct Net {
    /// When the replicas apply the heights they commit.
    when: When,
    flights: Mutex<VecDeque<(NodeId, NodeId, Message)>>,
    timers: Mutex<BTreeMap<NodeId, (Round, Duration)>>,
    /// Each timer each node armed.
    armed: Mutex<Vec<(NodeId, Round)>>,
    /// How many messages each node sent.
    sent: Mutex<Vec<NodeId>>,
    /// Where each node learned each member is.
    met: Mutex<BTreeMap<(NodeId, NodeId), Peer>>,
    /// Whether the nodes have those on disk at once.
    keeping: Keeping,
    /// The shards each node learned a split made.
    parted: Mutex<Vec<(NodeId, Parted)>>,
    /// What each node was given to hand to those who listen.
    posted: Mutex<Vec<(NodeId, SpaceId, Posted)>>,
    clock: AtomicU64,
    /// The nodes no message reaches or leaves.
    cut: Mutex<Vec<u64>>,
}

#[derive(Debug)]
struct Bus {
    node: NodeId,
    key: SigningKey,
    net: Arc<Net>,
}

impl Host for Bus {
    fn send(&self, to: NodeId, message: &Message) {
        let flight = (self.node, to, message.clone());
        self.net.flights.lock().push_back(flight);
        self.net.sent.lock().push(self.node);
    }

    fn meet(&self, node: NodeId, peer: &Peer) {
        let _before = self.net.met.lock().insert((self.node, node), peer.clone());
    }

    fn parting(&self) -> Parting {
        let (net, node) = (Arc::clone(&self.net), self.node);
        Parting::new(move |parted| {
            if net.keeping == Keeping::AtOnce {
                parted.tell(Fate::Kept);
            }
            net.parted.lock().push((node, parted.clone()));
        })
    }

    fn post(&self, space: SpaceId, posted: &Posted) {
        let given = (self.node, space, posted.clone());
        self.net.posted.lock().push(given);
    }

    fn wake(&self, round: Round, after: Duration) {
        let _before = self.net.timers.lock().insert(self.node, (round, after));
        self.net.armed.lock().push((self.node, round));
    }

    fn caller(&self) -> &SigningKey {
        &self.key
    }

    fn applying(&self) -> Applying {
        self.net.when.applying()
    }

    fn now(&self) -> Time {
        Time::new(self.net.clock.fetch_add(1, Ordering::Relaxed))
    }
}

/// The committee of the fixture, each member a replica on a host of the
/// same net.
struct Cluster {
    dirs: Vec<TempDir>,
    replicas: Vec<Replica<Bus>>,
    net: Arc<Net>,
}

type Waited<'cluster> = Pin<Box<dyn Future<Output = Result<Settled>> + 'cluster>>;

/// What makes the ledger and the configuration of a test's members of
/// the plain ones.
type Shape = (fn(Ledger) -> Ledger, fn(Config) -> Config);

/// Both as they are.
const PLAIN: Shape = (|ledger| ledger, |config| config);

/// A state kept every other height, and no more blocks than the
/// members need.
const SHEDDING: Shape = (
    |ledger| ledger.every(Interval::new(NonZeroU64::MIN.saturating_add(1))),
    |config| config.reaching(Depth::new(3)),
);

fn open(dir: &TempDir, node: u64, net: &Arc<Net>, (kept, shape): Shape) -> Replica<Bus> {
    let config = Config::new(NodeId::new(node), key(node), vouchers());
    let config = shape(config);
    let ledger = kept(Ledger::new(ShardState::default()));
    let voter = Voter::new(config, keyring(dir.path(), node));
    let member = Restart::new(dir.path(), &Options::default(), voter, &ledger)
        .and_then(|restart| restart.member(BEAT));
    let member = member.unwrap();
    let bus = Bus {
        node: NodeId::new(node),
        key: caller(),
        net: Arc::clone(net),
    };
    Replica::start(member.trailing(TRAIL).waiting(), BTreeMap::new(), PACE, bus)
}

/// The tests' client's `nonce`th ingress, which puts `value` at `key`.
fn put(nonce: u8, key: &str, value: &[u8]) -> SignedIngress {
    let command = Write::Kv(WriteBatch::new().put(key, value)).encode();
    let command = command.unwrap().payload().to_vec();
    SignedIngress::sign(&caller(), &whom(), ingress(EXPIRY, nonce, command))
}

/// What became of the command `waited` waits for, if it is known.
fn poll(waited: &mut Waited<'_>) -> Option<Result<Settled>> {
    let mut context = Context::from_waker(noop_waker_ref());
    match waited.as_mut().poll(&mut context) {
        Poll::Ready(became) => Some(became),
        Poll::Pending => None,
    }
}

/// Whether the command ran and applied.
fn applied(waited: &mut Waited<'_>) -> bool {
    matches!(poll(waited), Some(Ok(Settled::Applied(_))))
}

/// Why the command `waited` waits for failed.
fn failed(waited: &mut Waited<'_>) -> String {
    poll(waited).unwrap().unwrap_err().to_string()
}

impl Cluster {
    fn new() -> Self {
        Self::shaped(PLAIN)
    }

    fn shaped(shape: Shape) -> Self {
        Self::when(shape, When::AtOnce)
    }

    /// As [`Cluster::shaped`], of replicas that apply the heights they
    /// commit `when` it says.
    fn when(shape: Shape, when: When) -> Self {
        Self::on(
            Net {
                when,
                ..Net::default()
            },
            shape,
        )
    }

    /// As [`Cluster::shaped`], of replicas that share `net`.
    fn on(net: Net, shape: Shape) -> Self {
        let net = Arc::new(net);
        let dirs: Vec<TempDir> = (0..4).map(|_| tempfile::tempdir().unwrap()).collect();
        let replicas = (1..)
            .zip(&dirs)
            .map(|(node, dir)| open(dir, node, &net, shape));
        let replicas = replicas.collect();
        let cluster = Self {
            dirs,
            replicas,
            net,
        };
        // They ask one another whether they went on.
        cluster.carry();
        cluster.net.sent.lock().clear();
        cluster
    }

    /// The cluster after every member stopped and started again from
    /// what it wrote down.
    fn again(self, shape: Shape) -> Self {
        let Self {
            dirs,
            replicas: stopped,
            net: before,
        } = self;
        drop(stopped);
        let net = Arc::new(Net {
            when: before.when,
            ..Net::default()
        });
        let replicas = (1..)
            .zip(&dirs)
            .map(|(node, dir)| open(dir, node, &net, shape));
        let replicas = replicas.collect();
        Self {
            dirs,
            replicas,
            net,
        }
    }

    fn cut(&self, nodes: &[u64]) {
        *self.net.cut.lock() = nodes.to_vec();
    }

    /// The change to a committee of `members` from the next epoch on, the
    /// first of the replicas having posted the key it votes with then: each
    /// of the others that sees so posts its own.
    fn renewed(&self, members: &[u64]) -> Change {
        self.posted(Tenure::Next);
        self.replica(1).renewed(&change(members)).unwrap()
    }

    /// Has the first of the replicas post the key it votes with in
    /// `tenure`, and the others that see so post theirs.
    fn posted(&self, tenure: Tenure) {
        let mut posted: Waited<'_> = Box::pin(async {
            let posted = self.replica(1).renew(tenure).await;
            posted.map(|()| Settled::Endorsed)
        });
        assert_eq!(self.settle(&mut posted, &[1, 2, 3]), Settled::Endorsed);
        for _ in 0..8 {
            self.carry();
            self.expire(&[1, 2, 3]);
        }
    }

    /// Has each replica apply what it committed, and says whether that moved
    /// a ledger or sent anything.
    fn apply(&self) -> bool {
        let heights = || self.replicas.iter().map(Replica::height);
        let before: Vec<Height> = heights().collect();
        self.replicas.iter().for_each(Replica::collect);
        !self.net.flights.lock().is_empty() || !heights().eq(before)
    }

    /// Carries the messages until none is on its way, and every replica
    /// applied all it committed.
    fn carry(&self) {
        let mut carried = 0_u32;
        // Once none is, they apply what they committed, which may send more.
        let next = || {
            while self.net.flights.lock().is_empty() && self.net.when == When::Apart && self.apply()
            {
            }
            self.net.flights.lock().pop_front()
        };
        while let Some((from, to, message)) = next() {
            carried = carried.saturating_add(1);
            assert!(carried < 1_500, "the replicas never rest");
            let lost = |node: NodeId| self.net.cut.lock().contains(&node.get());
            let seat = usize::try_from(to.get()).unwrap().saturating_sub(1);
            if lost(from) || lost(to) {
                continue;
            }
            if let Some(replica) = self.replicas.get(seat) {
                replica.receive(from, message);
            }
            if self.net.when.applies(carried) {
                let _moved = self.apply();
            }
        }
    }

    /// Has each replica at `seats` that waits for the leaders of a round
    /// wait no longer.
    fn expire(&self, seats: &[u64]) {
        for seat in seats {
            let waited = self.net.timers.lock().remove(&NodeId::new(*seat));
            if let Some((round, _)) = waited {
                self.replica(*seat).expire(round);
            }
        }
        self.carry();
    }

    /// Has the replicas at `seats` wait no longer for the leaders of
    /// their rounds until what `waited` waits for is known.
    fn settle(&self, waited: &mut Waited<'_>, seats: &[u64]) -> Settled {
        self.carry();
        for _ in 0..64 {
            if let Some(became) = poll(waited) {
                return became.unwrap();
            }
            self.expire(seats);
        }
        panic!("the replicas at {seats:?} never commit");
    }

    /// Has every replica wait no longer for the leaders of its round
    /// until `waited` is done.
    fn finish<T>(&self, waited: impl Future<Output = Result<T>>) -> Result<T> {
        let mut waited = std::pin::pin!(waited);
        let mut context = Context::from_waker(noop_waker_ref());
        for _ in 0..64 {
            if let Poll::Ready(done) = waited.as_mut().poll(&mut context) {
                return done;
            }
            self.carry();
            self.expire(&[1, 2, 3, 4]);
        }
        Err(Error::Failed("the replicas never commit".into()))
    }

    /// How many messages the replica `node` sent.
    fn sent(&self, node: u64) -> usize {
        let sent = self.net.sent.lock().clone();
        sent.into_iter().filter(|from| from.get() == node).count()
    }

    /// A beat passes for every replica.
    fn beat(&self) {
        let _before = self.net.clock.fetch_add(16, Ordering::Relaxed);
        for replica in &self.replicas {
            replica.beat();
        }
        self.carry();
    }

    fn replica(&self, node: u64) -> &Replica<Bus> {
        let seat = usize::try_from(node).unwrap().saturating_sub(1);
        &self.replicas[seat]
    }

    fn offer(&self, node: u64, signed: SignedIngress) -> Waited<'_> {
        Box::pin(self.replica(node).offer(signed))
    }

    /// Gives the replica `node` the order `command`, which no height
    /// holds at once.
    fn give(&self, node: u64, command: Vec<u8>) -> Waited<'_> {
        let mut waited: Waited<'_> = Box::pin(self.replica(node).submit_bytes(command));
        assert!(poll(&mut waited).is_none());
        waited
    }

    /// Gives the replica `node` the ingress `signed`.
    fn put(&self, node: u64, signed: SignedIngress) -> Waited<'_> {
        self.give(node, Order::Command(signed).encode())
    }

    /// Has the replica `node` run `signed`, with all the others.
    fn run(&self, node: u64, signed: SignedIngress) {
        let mut waited = self.put(node, signed);
        self.carry();
        assert!(applied(&mut waited));
    }

    /// Has the replica `node`, which was far behind, run `signed` with all
    /// the others: it made no block of the rounds it lacked, and they wait
    /// for those it leads.
    fn resume(&self, node: u64, signed: SignedIngress) {
        let mut waited = self.put(node, signed);
        let became = self.settle(&mut waited, &[1, 2, 3, 4]);
        assert!(matches!(became, Settled::Applied(_)), "{became:?}");
    }

    /// The chains of keys the replica `node` knows by number.
    fn callers(&self, node: u64) -> Callers {
        self.replica(node).inner.lock().member.callers().clone()
    }

    /// What the replica `node` holds at `key`.
    fn read(&self, node: u64, key: &str) -> Option<Vec<u8>> {
        let read = |ledger: &Ledger| {
            ledger
                .kv()
                .get(key.as_bytes())
                .unwrap()
                .map(|value| value.to_vec())
        };
        read(&self.replica(node).holding.ledger())
    }
}

#[test]
fn a_client_learns_what_became_of_the_command_it_gave_once_a_height_ran_it() {
    for when in When::EACH {
        let cluster = Cluster::when(PLAIN, when);
        let signed = put(1, "a", b"1");
        let id = signed.ingress().id();
        let expiry = Time::new(EXPIRY);
        assert!(matches!(
            cluster.replica(2).status(id, expiry),
            Lookup::Pending
        ));
        let mut first = cluster.offer(2, signed.clone());
        assert!(poll(&mut first).is_none(), "no height held it yet");
        // Whoever gives the same command waits for the same.
        let mut again = cluster.put(2, signed);
        cluster.carry();
        assert!(applied(&mut first));
        assert!(applied(&mut again));
        for node in 1..=4 {
            let replica = cluster.replica(node);
            assert_eq!(cluster.read(node, "a"), Some(b"1".to_vec()), "{node}");
            let apart = replica.read_apart(Whose::of(1), |state| {
                let value = state.kv().get(b"a").unwrap().map(|value| value.to_vec());
                (state.source(), value)
            });
            let read = apart.now_or_never().unwrap().unwrap();
            assert_eq!(read, (Source::Copy, Some(b"1".to_vec())), "{node}");
            assert!(matches!(replica.status(id, expiry), Lookup::Settled(_)));
            assert_eq!(replica.height(), cluster.replica(1).height());
            assert_eq!(replica.epoch(), Epoch::FIRST);
        }
        assert!(cluster.replica(1).height().get() > 0);
        // Each member's votes count, once a leader's block that is
        // committed reaches them, and no stranger's.
        for nonce in 2..=5 {
            let mut waited = cluster.put(1, put(nonce, "b", b"1"));
            let settled = cluster.settle(&mut waited, &[]);
            assert!(matches!(settled, Settled::Applied(_)));
        }
        let replica = cluster.replica(1);
        let votes = |member: u64| replica.votes(NodeId::new(member));
        assert!((1..=4).all(|member| votes(member) > 0));
        assert_eq!(votes(5), 0);
        assert!(replica.opened() > Some(Time::ZERO), "the epoch began");
        let waiting = cluster.replica(2).listeners.commands().len();
        assert_eq!(waiting, 0, "nobody waits any more");
    }
}

#[test]
fn any_replica_tells_a_controller_of_the_parts_of_apps_it_holds() {
    let controlled: Shape = (
        |ledger| {
            let me = Principal::of(&caller().verifying_key());
            ledger.on(Terms::first().with(Setting::Control(me)))
        },
        |config| config,
    );
    let cluster = Cluster::shaped(controlled);
    let packed = Packed::plain(b"part");
    let command = Write::Install(Install::Part(packed.clone())).encode();
    let command = command.unwrap().payload().to_vec();
    let signed = SignedIngress::sign(&caller(), &whom(), ingress(EXPIRY, 1, command));
    cluster.run(1, signed);
    let [held, lacking] = [b"part".as_slice(), b"none"].map(Digest::component);
    let app = "shop".parse().unwrap();
    for node in 1..=4 {
        let replica = cluster.replica(node);
        assert_eq!(replica.part(held).as_ref(), Some(&packed), "{node}");
        assert_eq!(replica.part(lacking), None, "{node}");
        let lacked = replica.lacked(Some((None, &app)), &[held, lacking]);
        assert_eq!(lacked, [Lacked::new(lacking, None)], "{node}");
    }
}

/// What became of an ingress, as a watch of it polled once tells.
fn watched(watch: &mut Pin<Box<dyn Future<Output = Lookup> + '_>>) -> Option<Lookup> {
    let mut context = Context::from_waker(noop_waker_ref());
    match watch.as_mut().poll(&mut context) {
        Poll::Ready(lookup) => Some(lookup),
        Poll::Pending => None,
    }
}

#[test]
fn commands_handed_in_during_a_step_travel_in_one_block() {
    let cluster = Cluster::new();
    let replica = cluster.replica(1);
    let handed = |nonce| {
        let command = Order::Command(put(nonce, "a", &[nonce])).encode();
        let given = Laned::new(Lane::Node, Given::new(command.clone()).unwrap());
        let (sender, receiver) = oneshot::channel();
        (
            Handed::new(command, given, Waiter::One(Listener::alone(sender))),
            receiver,
        )
    };
    let ((first, _), (second, mut waits)) = (handed(1), handed(2));
    assert_eq!(replica.intake.put(first), Charge::First);
    assert_eq!(replica.intake.put(second), Charge::After);
    let before = cluster.sent(1);
    let mut third = cluster.put(1, put(3, "a", b"3"));
    assert_eq!(cluster.sent(1), before, "the first is yet to take it in");
    replica.take_in(&mut replica.inner.lock());
    let mut most = 0;
    let next = || cluster.net.flights.lock().pop_front();
    while let Some((from, to, message)) = next() {
        if let Message::Section(section) = &message {
            most = most.max(section.commands().len());
        }
        cluster.replica(to.get()).receive(from, message);
    }
    assert_eq!(most, 3, "all in one block");
    assert!(matches!(waits.try_recv(), Ok(Some(Settled::Applied(_)))));
    assert!(applied(&mut third));
    let (fourth, _) = handed(4);
    assert_eq!(replica.intake.put(fourth), Charge::First, "none was left");
}

/// The bytes of a write of `value` under `key`.
fn write(key: &str, value: &[u8]) -> Vec<u8> {
    let command = Write::Kv(WriteBatch::new().put(key, value)).encode();
    command.unwrap().payload().to_vec()
}

/// What `replica` handed its member that waits to run, as its blocks carry
/// it.
fn waiting(replica: &Replica<Bus>) -> Vec<Vec<u8>> {
    replica.listeners.commands()
}

/// The orders `replica` handed its member that wait to run.
fn handed_in(replica: &Replica<Bus>) -> Vec<Order> {
    let waiting = waiting(replica);
    let orders = waiting.iter().map(|order| Order::decode(order));
    orders.map(std::result::Result::unwrap).collect()
}

#[test]
fn commands_issued_while_one_waits_for_a_block_go_under_one_signature() {
    let cluster = Cluster::new();
    let replica = cluster.replica(3);
    let issue = |key: &str, value| {
        let mut waited: Waited<'_> = Box::pin(replica.issue(write(key, value)));
        assert!(poll(&mut waited).is_none());
        waited
    };
    // The member rested: its first block carries nothing, and the command
    // waits for the next, which the others' blocks let it make.
    let mut lone = issue("a", b"1");
    let mut both = [issue("c", b"3"), issue("d", b"4")];
    assert_eq!(handed_in(replica).len(), 1, "the others wait on the desk");
    let mut most = 0;
    let next = || cluster.net.flights.lock().pop_front();
    while let Some((from, to, message)) = next() {
        cluster.replica(to.get()).receive(from, message);
        let orders = handed_in(replica);
        let batches = orders.iter().filter_map(|order| {
            let Order::Batch(batch) = order else {
                return None;
            };
            Some(batch.ingresses().len())
        });
        most = batches.max().unwrap_or_default().max(most);
    }
    assert_eq!(most, 2, "signed together");
    assert!(applied(&mut lone));
    let told = both.each_mut().map(|waited| poll(waited).unwrap().unwrap());
    let [Settled::Applied(one), Settled::Applied(other)] = &told else {
        panic!("both ran: {told:?}");
    };
    assert_ne!(one, other, "each hears of its own");
    assert_eq!(cluster.read(1, "d"), Some(b"4".to_vec()));
}

/// What a journal fails with that finds no room to write.
fn full() -> oleaph_wal::Error {
    std::io::Error::other("no room").into()
}

#[test]
fn a_replica_that_stops_tells_those_whose_commands_wait_to_be_signed() {
    let cluster = Cluster::new();
    let replica = cluster.replica(3);
    let issue = |value| {
        let mut waited: Waited<'_> = Box::pin(replica.issue(write("a", value)));
        let told = poll(&mut waited);
        (waited, told)
    };
    let mut waiting = [b"1", b"2", b"3"].map(|value| issue(value).0);
    assert!(replica.inner.lock().member.loaded());
    assert_eq!(replica.halted(), None);
    replica.halt(&mut replica.inner.lock(), &full());
    assert!(replica.halted().unwrap().contains("no room"));
    let (_, told) = issue(b"4");
    assert!(told.is_none(), "after the third, which no step has told");
    replica.expire(Round::FIRST);
    for waited in &mut waiting {
        assert!(failed(waited).contains("stopped"));
    }
    let (_, refused) = issue(b"5");
    let refused = refused.unwrap().unwrap_err().to_string();
    assert!(refused.contains("stopped"), "{refused}");
    assert!(refused.contains("no room"), "and why: {refused}");
}

#[test]
fn a_command_longer_than_a_batch_waits_for_no_other_to_sign() {
    let cluster = Cluster::new();
    let replica = cluster.replica(3);
    let (sender, _waits) = oneshot::channel();
    let draft = replica.draft(write("a", b"1"));
    let asked = Asked::of(&draft, Level::FIRST);
    assert_eq!(
        replica.desk.put((draft, asked), Listener::alone(sender)),
        Charge::First
    );
    let mut fits: Waited<'_> = Box::pin(replica.issue(vec![7; SignedBatch::ROOM]));
    assert!(poll(&mut fits).is_none());
    assert_eq!(handed_in(replica), [], "it waits with the first");
    // What does not fit with the first goes under a signature of its own.
    replica.draw(&mut replica.inner.lock());
    assert_eq!(handed_in(replica).len(), 2);
    // One too long to travel is refused, not lost.
    let mut refused: Waited<'_> = Box::pin(replica.issue(vec![7; Parcel::LIMIT]));
    assert!(failed(&mut refused).contains("bytes"));
}

#[test]
fn all_of_a_batch_that_settled_as_one_hear_the_same() {
    let (senders, mut waits): (Vec<_>, Vec<_>) = (0..2).map(|_| oneshot::channel()).unzip();
    let listeners = senders.into_iter().map(Listener::alone).collect();
    Waiter::Each(listeners).tell(&Settled::Garbled);
    for each in &mut waits {
        assert_eq!(each.try_recv(), Ok(Some(Settled::Garbled)));
    }
}

#[test]
fn commands_handed_in_are_checked_for_the_shard_the_replica_now_holds() {
    let cluster = Cluster::new();
    let elsewhere: Shape = (
        |_| {
            let shard = Shard::whole(SpaceId::new(9), ShardId::new(9));
            Ledger::new(ShardState::new(shard, KvState::default()))
        },
        |config| config,
    );
    let dir = TempDir::new().unwrap();
    let there = open(&dir, 1, &cluster.net, elsewhere);
    let order = Order::Command(put(1, "a", b"1")).encode();
    let good = || {
        let foresight = there.intake.foresight();
        foresight.check(foresight.carried(&Docket::new(order.clone()), Time::ZERO))
    };
    assert_eq!(good(), 0, "for another shard");
    let here = &cluster.replica(1).inner.lock().member;
    assert!(there.intake.take(here, Time::ZERO).is_empty());
    assert_eq!(good(), 1);
}

#[test]
fn a_replica_tells_how_much_its_nodes_record_may_lack() {
    let cluster = Cluster::new();
    let replica = cluster.replica(1);
    assert_eq!(replica.unrecorded(), 0);
    cluster.run(1, put(1, "a", b"1"));
    let trailed = replica.trailed(Height::ZERO, Height::ZERO, u64::MAX);
    let Some(Trailed::Heights(stretch)) = trailed else {
        panic!("{trailed:?}");
    };
    let held: u64 = stretch.passed().iter().map(Passed::len).sum();
    assert_eq!(replica.unrecorded(), held);
    assert!(held > 1, "the height that ran the command");
}

#[test]
fn a_client_that_watches_an_ingress_given_elsewhere_learns_once_a_height_settles_it() {
    for when in When::EACH {
        let cluster = Cluster::when(PLAIN, when);
        let signed = put(1, "a", b"1");
        let id = signed.ingress().id();
        let expiry = Time::new(EXPIRY);
        let mut watch: Pin<Box<dyn Future<Output = Lookup> + '_>> =
            Box::pin(cluster.replica(3).watch(id, expiry));
        assert_eq!(watched(&mut watch), None, "nobody gave it yet");
        let mut gone: Pin<Box<dyn Future<Output = Lookup> + '_>> =
            Box::pin(cluster.replica(3).watch(id, expiry));
        assert_eq!(watched(&mut gone), None);
        drop(gone);
        let mut given = cluster.put(2, signed);
        assert_eq!(watched(&mut watch), None, "no height held it yet");
        cluster.carry();
        assert!(applied(&mut given));
        assert!(matches!(watched(&mut watch), Some(Lookup::Settled(_))));
        let watching = cluster.replica(3).listeners.watching();
        assert_eq!(watching, 0, "the one that gave up is let go too");
        let mut late: Pin<Box<dyn Future<Output = Lookup> + '_>> =
            Box::pin(cluster.replica(3).watch(id, expiry));
        assert!(
            matches!(watched(&mut late), Some(Lookup::Settled(_))),
            "a settled ingress is told at once"
        );
    }
}

#[test]
fn a_replica_checks_the_signatures_a_message_carries_before_it_holds_its_state() {
    use super::foresight::Foresight;
    let cluster = Cluster::new();
    let foresight = Foresight::of(&cluster.replica(1).inner.lock().member, Time::ZERO);
    let good = |bytes: &[u8]| foresight.check(foresight.carried(&bytes.into(), Time::ZERO));
    let signed = put(1, "a", b"1");
    let order = |given: SignedIngress| Order::Command(given).encode();
    assert_eq!(good(&order(signed.clone())), 1);
    assert_eq!(good(b"junk"), 0, "garbled");
    let elsewhere = Shard::whole(SpaceId::new(9), ShardId::new(9));
    let command = signed.ingress().clone();
    let forged = SignedIngress::sign(&caller(), &kept(&elsewhere), command);
    assert_eq!(good(&order(forged)), 0, "forged");
    let _given = cluster.put(2, signed);
    let mut ahead = None;
    let lean = loop {
        let next = cluster.net.flights.lock().pop_front();
        let (from, to, message) = next.expect("a block carries the ingress");
        if let Message::Section(_) = &message {
            ahead = Some(message.clone());
        }
        if let Message::Lean(lean) = &message
            && !lean.names().is_empty()
        {
            break lean.clone();
        }
        cluster.replica(to.get()).receive(from, message);
    };
    let (author, id) = (lean.header().author(), lean.header().id());
    let made = cluster.replica(author.get());
    assert!(made.inner.lock().member.core.knows(id), "its author's");
    assert!(!made.inner.lock().member.core.knows(BlockId::new([7; 32])));
    let whole = made.inner.lock().member.core.block(id).cloned().unwrap();
    let (lean, message) = (Message::Lean(lean), Message::Blocks(vec![whole]));
    let mut checked = BTreeSet::new();
    let fresh = |given: &Message, among: &mut BTreeSet<BlockId>| {
        let mut due = Vec::new();
        foresight.gather(given, Time::ZERO, among, &mut due);
        foresight.check(due)
    };
    let ahead = ahead.expect("its commands go before it");
    assert!([&ahead, &lean, &message].into_iter().all(Foresight::signed));
    assert_eq!(fresh(&ahead, &mut checked), 1, "the ingress's");
    assert_eq!(fresh(&lean, &mut checked), 1, "the block's");
    assert_eq!(fresh(&lean, &mut checked), 0, "none again");
    assert_eq!(fresh(&message, &mut checked), 0, "nor for the whole block");
    checked.clear();
    assert_eq!(
        fresh(&message, &mut checked),
        2,
        "the block's, and the ingress's"
    );
    assert_eq!(fresh(&message, &mut checked), 0, "none again");
    assert_eq!(fresh(&Message::Awaits, &mut checked), 0);
    assert_eq!(Foresight::whole([&message]), checked, "the blocks it names");
    assert_eq!(
        Foresight::whole([&lean]),
        BTreeSet::new(),
        "not one without its commands"
    );
    assert!(Foresight::whole([&ahead]).is_empty());
    assert!(!Foresight::signed(&Message::Awaits));
    assert!(Foresight::whole([&Message::Awaits]).is_empty());
}

#[test]
fn a_replica_signs_what_its_node_issues_as_its_caller() {
    let cluster = Cluster::new();
    let mut waited: Waited<'_> = Box::pin(cluster.replica(3).issue(write("a", b"1")));
    assert!(poll(&mut waited).is_none());
    cluster.carry();
    assert!(applied(&mut waited));
    assert_eq!(cluster.read(1, "a"), Some(b"1".to_vec()));
}

#[test]
fn a_block_names_a_caller_the_committee_heard_by_number() {
    let cluster = Cluster::new();
    // The order the client signs, and what the block is to carry.
    let run = |nonce: u8, key: &str| {
        let order = Order::Command(put(nonce, key, b"1")).encode();
        let mut waited = cluster.give(2, order.clone());
        let carried = waiting(cluster.replica(2)).remove(0);
        cluster.carry();
        assert!(applied(&mut waited), "every member makes it whole");
        assert_eq!(cluster.read(1, key), Some(b"1".to_vec()));
        (order, carried)
    };
    let (first, long) = run(1, "a");
    assert_eq!(long, first, "nobody heard of the client yet");
    let known = cluster.callers(1);
    // What the replica checks orders by is as its member was when it last
    // took one.
    let _taken = run(3, "d");
    let (second, short) = run(2, "b");
    // The tag, the count, the place and the number take seventeen bytes.
    let chain = put(2, "b", b"1").chain().len();
    let length = second.len().saturating_sub(chain).saturating_add(17);
    assert_eq!(short.len(), length);
    assert_eq!(*known.whole(&short).unwrap().0, *second);
    // As is what a node issues itself, by the same key.
    let node = cluster.replica(3);
    let mut issued: Waited<'_> = Box::pin(node.issue(write("c", b"1")));
    assert!(poll(&mut issued).is_none());
    let own = waiting(node).remove(0);
    assert!(known.whole(&own).unwrap().0.len() > own.len());
    cluster.carry();
    assert!(applied(&mut issued));
    drop(issued);
    // A member that starts again knows them as before.
    let before = cluster.callers(4);
    let restarted = cluster.again(PLAIN);
    assert_eq!(restarted.callers(4), before);
}

#[test]
fn a_number_that_stands_for_no_keys_makes_no_order() {
    let cluster = Cluster::new();
    cluster.run(1, put(1, "a", b"1"));
    let order = put(2, "b", b"1");
    let bytes = Order::Command(order.clone()).encode();
    let short = Docket::abridged(
        Gist::of(Order::Command(order), Level::FIRST),
        bytes,
        &cluster.callers(1),
    );
    let mut short = short.as_bytes().to_vec();
    // The number follows the tag, the count and the place.
    short[9] = 9;
    let mut waited = cluster.give(2, short);
    cluster.carry();
    let became = poll(&mut waited).unwrap().unwrap();
    assert_eq!(became, Settled::Forged(Forgery::Unknown));
    assert_eq!(cluster.read(1, "b"), None);
}

#[test]
fn a_command_too_long_for_a_block_travels_apart_and_one_too_long_to_travel_is_refused() {
    let cluster = Cluster::new();
    let long = vec![7; (crate::vertex::Batch::LIMIT >> 2) + 1_000];
    cluster.run(1, put(1, "long", &long));
    assert_eq!(cluster.read(4, "long"), Some(long));
    let longer = vec![7; Parcel::LIMIT];
    let mut waited = cluster.offer(1, put(2, "longer", &longer));
    assert!(failed(&mut waited).contains("bytes"));
    assert!(
        cluster.net.flights.lock().is_empty(),
        "it gave it to nobody"
    );
    assert!(cluster.replica(1).listeners.commands().is_empty());
}

#[test]
fn a_replica_waits_for_the_leaders_of_a_round_no_longer_than_its_host_lets_it() {
    let cluster = Cluster::new();
    cluster.cut(&[4]);
    let mut rounds = 0_u32;
    for (nonce, key) in (1..).zip(["a", "b", "c", "d"]) {
        let mut waited = cluster.put(1, put(nonce, key, b"1"));
        cluster.carry();
        while poll(&mut waited).is_none() {
            rounds = rounds.saturating_add(1);
            assert!(rounds < 64, "the three never commit");
            let timers = cluster.net.timers.lock().clone();
            let lasts = |(_, after): &(Round, Duration)| {
                (PACE.rank()..=PACE.rank() * LONGEST_WAIT).contains(after)
            };
            assert!(timers.values().all(lasts));
            cluster.expire(&[1, 2, 3]);
        }
    }
    assert!(rounds > 0, "a leader they wait for is cut off");
    assert_eq!(cluster.read(3, "a"), Some(b"1".to_vec()));
    assert_eq!(cluster.read(4, "a"), None);
    // What the one cut off missed, it is sent once it says what it holds.
    cluster.cut(&[]);
    for _ in 0..4 {
        cluster.beat();
    }
    assert_eq!(cluster.read(4, "a"), Some(b"1".to_vec()));
}

#[test]
fn a_timer_that_runs_for_a_round_runs_on_while_the_replica_waits_for_it() {
    let cluster = Cluster::new();
    cluster.cut(&[4]);
    let armed = || {
        let armed = cluster.net.armed.lock().clone();
        let own = armed.into_iter().filter(|(node, _)| node.get() == 1);
        own.map(|(_, round)| round).collect::<Vec<Round>>()
    };
    // The three commit without a wait until it is the fourth's turn.
    let mut nonces = 1..;
    let mut waited = loop {
        let nonce = nonces.next().unwrap();
        let mut waited = cluster.put(1, put(nonce, &nonce.to_string(), b"1"));
        cluster.carry();
        if poll(&mut waited).is_none() {
            break waited;
        }
    };
    // Whatever the first hears while it waits, and each beat, has the
    // member name the round again.
    for _ in 0..4 {
        cluster.beat();
    }
    let first = armed();
    let mut once = first.clone();
    once.dedup();
    assert!(!first.is_empty(), "it waits for the fourth's round");
    assert_eq!(first, once, "one timer a round");
    // Once it ran out, the next wait is a timer of its own.
    let settled = cluster.settle(&mut waited, &[1, 2, 3]);
    assert!(matches!(settled, Settled::Applied(_)));
    without_the_fourth(&cluster, nonces.next().unwrap(), 9);
    for _ in 0..4 {
        cluster.beat();
    }
    let all = armed();
    let mut each = all.clone();
    each.dedup();
    assert!(all.len() > first.len(), "{all:?}");
    assert_eq!(all, each, "one timer a round");
}

#[test]
fn whoever_waits_for_the_ledger_to_move_hears_once_it_did_and_not_before() {
    let cluster = Cluster::new();
    let mut moved = Box::pin(cluster.replica(1).moves());
    let mut heard = || {
        let mut context = Context::from_waker(noop_waker_ref());
        moved.as_mut().poll(&mut context)
    };
    cluster.replica(1).inner.lock().tell_moves();
    assert!(heard().is_pending(), "nothing moved");
    cluster.run(1, put(1, "a", b"1"));
    assert!(matches!(heard(), Poll::Ready(Ok(()))));
}

#[test]
fn a_replica_waits_for_its_clock_to_pass_no_moment_further_ahead_than_clocks_differ() {
    let cluster = Cluster::new();
    let replica = cluster.replica(1);
    let last = u64::try_from(DRIFT.as_nanos()).unwrap();
    let closing = |moment| {
        cluster.net.clock.store(0, Ordering::Relaxed);
        replica.closing(Deadline::from_nanos(moment))
    };
    assert_eq!(closing(last), None, "it waits");
    assert!(closing(last + 1).is_some(), "it does not");
}

#[test]
fn a_replica_that_cannot_write_down_what_it_did_stops() {
    let cluster = Cluster::new();
    cluster.run(1, put(1, "a", b"1"));
    // Where the first keeps its states is gone: it cannot keep the one
    // its epoch ends with.
    std::fs::remove_dir_all(cluster.dirs[0].path().join("states")).unwrap();
    let change = Order::Change(change_to(1, &[1, 2, 3, 4])).encode();
    let mut waited = cluster.give(1, change);
    cluster.carry();
    assert!(failed(&mut waited).contains("stopped"));
    assert_eq!(cluster.replica(1).epoch(), Epoch::FIRST);
    assert_eq!(cluster.replica(2).epoch(), Epoch::new(1));
    // It sends nothing more, whatever it is told.
    let mut refused = cluster.offer(1, put(2, "b", b"2"));
    assert!(failed(&mut refused).contains("stopped"));
    let sent = cluster.sent(1);
    let mut later = cluster.put(2, put(3, "c", b"3"));
    let became = cluster.settle(&mut later, &[2, 3, 4]);
    assert!(matches!(became, Settled::Applied(_)), "the others go on");
    cluster.replica(1).expire(Round::FIRST);
    cluster.beat();
    assert_eq!(cluster.sent(1), sent);
    assert_eq!(cluster.read(1, "c"), None);
}

/// Has the first three replicas of `cluster` run `count` commands
/// without the fourth, from the client's `first`th on.
fn without_the_fourth(cluster: &Cluster, first: u8, count: u8) {
    for nonce in first..first.saturating_add(count) {
        let mut waited = cluster.put(1, put(nonce, &nonce.to_string(), b"1"));
        let became = cluster.settle(&mut waited, &[1, 2, 3]);
        assert!(matches!(became, Settled::Applied(_)), "{nonce}");
    }
}

#[test]
fn whoever_waits_at_a_replica_that_took_the_state_of_the_others_learns_it_knows_no_outcome() {
    for when in When::EACH {
        let cluster = Cluster::when(SHEDDING, when);
        cluster.cut(&[4]);
        // The block that holds the command reaches nobody.
        let mut lost = cluster.put(4, put(100, "z", b"1"));
        // Whoever watches there for an ingress the others run learns of it
        // from the state it takes.
        let first = put(1, "1", b"1").ingress().id();
        let mut watch: Pin<Box<dyn Future<Output = Lookup> + '_>> =
            Box::pin(cluster.replica(4).watch(first, Time::new(EXPIRY)));
        without_the_fourth(&cluster, 1, 9);
        assert!(poll(&mut lost).is_none(), "it waits on");
        assert_eq!(watched(&mut watch), None, "it ran nothing yet");
        // The blocks it lacks, the others let go: it takes their state.
        cluster.cut(&[]);
        let mut told = None;
        for _ in 0..6 {
            cluster.beat();
            if told.is_none() {
                told = watched(&mut watch);
                // Told in the step it took the state in.
                let caught_up = cluster.replica(4).height() == cluster.replica(1).height();
                assert_eq!(told.is_some(), caught_up);
            }
        }
        assert!(matches!(told, Some(Lookup::Settled(_))), "{told:?}");
        assert_eq!(cluster.replica(4).height(), cluster.replica(1).height());
        assert_eq!(cluster.replica(4).epoch(), Epoch::FIRST);
        assert!(failed(&mut lost).contains("unknown"));
        // It takes commands as before.
        cluster.resume(4, put(101, "y", b"1"));
        assert_eq!(cluster.read(1, "y"), Some(b"1".to_vec()));
    }
}

#[test]
fn whoever_waits_when_the_epoch_ends_learns_the_replica_knows_no_outcome() {
    let cluster = Cluster::new();
    // A command no block of the epoch that ends holds.
    let (sender, mut receiver) = oneshot::channel();
    let listeners = &cluster.replica(2).listeners;
    listeners.wait(b"unheld".to_vec(), Waiter::One(Listener::alone(sender)));
    let change = Order::Change(change_to(1, &[1, 2, 3, 4])).encode();
    let mut changed = cluster.give(1, change);
    cluster.carry();
    assert_eq!(
        poll(&mut changed).unwrap().unwrap(),
        Settled::Change(Epoch::new(1))
    );
    assert_eq!(cluster.replica(2).epoch(), Epoch::new(1));
    assert_eq!(receiver.try_recv(), Err(oneshot::Canceled));
    cluster.run(2, put(1, "a", b"1"));
}

#[test]
fn whoever_waits_for_what_ended_the_epoch_hears_of_it_though_the_consensus_goes_on_first() {
    let cluster = Cluster::new();
    let replica = cluster.replica(1);
    let listeners = &replica.listeners;
    let (sender, mut receiver) = oneshot::channel();
    listeners.wait(b"change".to_vec(), Waiter::One(Listener::alone(sender)));
    let settled = Settled::Change(Epoch::new(1));
    let ran = Ran {
        command: Docket::new(b"change".to_vec()),
        settled: settled.clone(),
    };
    let ran = [ran];
    let telling = listeners.gather(&ran);
    listeners.skip(&replica.holding);
    telling(&replica.holding);
    assert_eq!(receiver.try_recv(), Ok(Some(settled)));
}

#[test]
fn whoever_waits_at_a_replica_that_went_on_without_the_blocks_learns_it_knows_no_outcome() {
    let cluster = Cluster::new();
    cluster.cut(&[4]);
    // The block that holds the command reaches nobody.
    let mut lost = cluster.put(4, put(9, "z", b"1"));
    cluster.carry();
    without_the_fourth(&cluster, 1, 4);
    // The committee goes on to an epoch that leaves the fourth out.
    let change = Order::Change(change_to(1, &[1, 2, 3])).encode();
    let mut changed = cluster.give(1, change);
    let became = cluster.settle(&mut changed, &[1, 2, 3]);
    assert_eq!(became, Settled::Change(Epoch::new(1)));
    without_the_fourth(&cluster, 5, 5);
    assert!(poll(&mut lost).is_none(), "it waits on");
    cluster.cut(&[]);
    for _ in 0..8 {
        cluster.beat();
    }
    assert_eq!(cluster.replica(4).epoch(), Epoch::new(1));
    assert!(failed(&mut lost).contains("retired"));
    assert_eq!(cluster.read(4, "z"), None);
    let mut refused = cluster.offer(4, put(10, "y", b"1"));
    assert!(failed(&mut refused).contains("retired"));
}

#[test]
fn a_node_no_committee_holds_takes_no_command() {
    let cluster = Cluster::new();
    let dir = tempfile::tempdir().unwrap();
    let fifth = open(&dir, 5, &cluster.net, PLAIN);
    {
        let mut refused: Waited<'_> = Box::pin(fifth.offer(put(1, "a", b"1")));
        assert!(failed(&mut refused).contains("does not hold it"));
    }
    assert!(fifth.listeners.commands().is_empty());
    let ledger = fifth.stop();
    assert_eq!(ledger.height().get(), 0);
}

/// The change to a committee of `members` from the next epoch on.
fn change(members: &[u64]) -> Change {
    change_to(1, members).change().clone()
}

#[test]
fn the_members_go_on_to_the_change_a_quorum_of_them_seconded() {
    let cluster = Cluster::new();
    let next = change(&[1, 2, 3, 4]);
    // One may have lost its key, and no other.
    let early = Rejection::Unposted(NodeId::new(2));
    assert_eq!(cluster.replica(1).endorse(&next), Err(early));
    assert_eq!(cluster.renewed(&[1, 2, 3, 4]), next, "each its new key");
    // A member consents to the change to the next epoch alone.
    let later = change_to(2, &[1, 2, 3, 4]).change().clone();
    let other = Rejection::OtherEpoch(Epoch::new(2), Epoch::FIRST);
    assert_eq!(cluster.replica(1).endorse(&later), Err(other));
    let mut first: Waited<'_> = Box::pin(async {
        let seconded = cluster.replica(1).second(next.clone()).await;
        seconded.map(|()| Settled::Endorsed)
    });
    assert!(poll(&mut first).is_none());
    cluster.carry();
    assert_eq!(poll(&mut first).unwrap().unwrap(), Settled::Endorsed);
    assert!(cluster.replica(1).seconded(&next));
    assert!(
        !cluster.replica(2).seconded(&next),
        "its own, not another's"
    );
    assert!(!cluster.replica(1).seconded(&change(&[1, 2, 3])));
    assert_eq!(cluster.replica(1).epoch(), Epoch::FIRST, "one is no quorum");
    assert!(cluster.net.met.lock().is_empty());
    // Once a quorum consents, the members offer the change themselves.
    for node in [2, 3] {
        let mut seconded: Waited<'_> = Box::pin(async {
            let seconded = cluster.replica(node).second(next.clone()).await;
            seconded.map(|()| Settled::Endorsed)
        });
        assert!(poll(&mut seconded).is_none());
        cluster.carry();
        assert_eq!(poll(&mut seconded).unwrap().unwrap(), Settled::Endorsed);
    }
    cluster.carry();
    for node in 1..=4 {
        assert_eq!(cluster.replica(node).epoch(), Epoch::new(1), "{node}");
        // The epoch that begins holds no consent yet.
        assert!(!cluster.replica(node).seconded(&next), "{node}");
        // Each learned where the members of the next committee are.
        let met = cluster.net.met.lock().clone();
        let met = met.into_iter().filter(|((by, _), _)| by.get() == node);
        let met: BTreeMap<NodeId, Peer> = met.map(|((_, member), peer)| (member, peer)).collect();
        assert_eq!(&met, next.peers(), "{node}");
        let known = cluster.replica(node).members();
        let known: BTreeMap<NodeId, Peer> = known
            .peers()
            .map(|(member, peer)| (member, peer.clone()))
            .collect();
        assert_eq!(&known, next.peers(), "{node}");
    }
    cluster.run(4, put(1, "a", b"1"));
    // A node no committee holds has no consent to give.
    let dir = tempfile::tempdir().unwrap();
    let fifth = open(&dir, 5, &cluster.net, PLAIN);
    let stranger = Rejection::Stranger(NodeId::new(5));
    assert_eq!(fifth.endorse(&next), Err(stranger));
    let split = Reshaping::Split(division(&cluster, b"m"));
    let divided = fifth.holding.consent(|consent| consent.reshape(&split));
    assert_eq!(divided, Err(stranger));
    drop((fifth, first));
    // A member that starts again in the epoch holds none either.
    let cluster = cluster.again(PLAIN);
    for node in 1..=4 {
        assert_eq!(cluster.replica(node).epoch(), Epoch::new(1), "{node}");
        assert!(!cluster.replica(node).seconded(&next), "{node}");
    }
}

#[test]
fn a_replica_that_awaits_the_state_of_its_shard_takes_what_the_others_kept() {
    let mut cluster = Cluster::shaped(SHEDDING);
    cluster.cut(&[4]);
    without_the_fourth(&cluster, 1, 5);
    // The fourth starts with nothing of the shard, as one does whose
    // node missed the split that made it.
    let blank: Shape = (|_| SHEDDING.0(Ledger::awaiting(shard().id())), SHEDDING.1);
    let dir = tempfile::tempdir().unwrap();
    let awaiting = open(&dir, 4, &cluster.net, blank);
    let mut refused: Waited<'_> = Box::pin(awaiting.offer(put(90, "z", b"1")));
    assert!(failed(&mut refused).contains("awaits"));
    drop(refused);
    // Nor does what its node issues wait for a block it does not make.
    let mut issued: Waited<'_> = Box::pin(awaiting.issue(write("z", b"1")));
    assert!(failed(&mut issued).contains("awaits"));
    drop(issued);
    let sent = cluster.net.flights.lock().clone();
    let asks = |(from, _, message): &(NodeId, NodeId, Message)| {
        let checks = matches!(message, Message::Asks(..) | Message::Stays(_));
        from.get() == 4 && !checks && !matches!(message, Message::Awaits)
    };
    assert!(!sent.iter().any(asks), "it makes no block and names none");
    cluster.replicas[3] = awaiting;
    cluster.dirs[3] = dir;
    // What the others send it of their blocks, it lets pass.
    cluster.cut(&[]);
    cluster.replica(1).beat();
    cluster.carry();
    assert_eq!(cluster.replica(4).height(), Height::ZERO);
    for _ in 0..6 {
        cluster.beat();
    }
    assert_eq!(cluster.replica(4).height(), cluster.replica(1).height());
    assert_eq!(cluster.read(4, "1"), Some(b"1".to_vec()));
    // It is a member like the others from there, and knows the callers.
    assert_ne!(cluster.callers(4), Callers::default());
    assert_eq!(cluster.callers(4), cluster.callers(1));
    cluster.resume(4, put(91, "y", b"1"));
    assert_eq!(cluster.read(1, "y"), Some(b"1".to_vec()));
}

#[test]
fn a_replica_that_awaits_the_state_of_its_shard_applies_no_block_before_it() {
    // The others keep every block and no state yet.
    let mut cluster = Cluster::new();
    cluster.cut(&[4]);
    without_the_fourth(&cluster, 1, 3);
    let blank: Shape = (|_| Ledger::awaiting(shard().id()), PLAIN.1);
    let dir = tempfile::tempdir().unwrap();
    cluster.replicas[3] = open(&dir, 4, &cluster.net, blank);
    cluster.dirs[3] = dir;
    cluster.cut(&[]);
    // The blocks the others make from here on are sent to it too.
    without_the_fourth(&cluster, 50, 2);
    for _ in 0..4 {
        cluster.beat();
    }
    // The blocks would run on a state that is not the shard's.
    assert_eq!(cluster.replica(4).height(), Height::ZERO);
    assert_eq!(cluster.read(4, "1"), None);
    assert_eq!(cluster.read(1, "1"), Some(b"1".to_vec()));
}

#[test]
fn a_replica_shows_how_the_epoch_it_follows_began() {
    let cluster = Cluster::new();
    assert_eq!(cluster.replica(1).vouchers(), vouchers());
    assert!(
        cluster
            .replica(1)
            .successions(Epoch::FIRST, 9)
            .unwrap()
            .is_empty()
    );
    let next = cluster.renewed(&[1, 2, 3, 4]);
    for node in [1, 2, 3] {
        cluster
            .finish(cluster.replica(node).second(next.clone()))
            .unwrap();
    }
    cluster.carry();
    cluster.run(4, put(1, "a", b"1"));
    cluster.run(4, put(2, "b", b"1"));
    let cluster = cluster.again(PLAIN);
    {
        for node in 1..=4 {
            let replica = cluster.replica(node);
            assert_eq!(replica.epoch(), Epoch::new(1), "{node}");
            let began = replica.successions(Epoch::FIRST, 9).unwrap();
            assert_eq!(began.len(), 1, "{node}");
            // One that believes the first committee learns who decides.
            assert_eq!(
                Succession::chain(&vouchers(), &began),
                Ok(replica.vouchers()),
                "{node}"
            );
            assert_ne!(replica.vouchers(), vouchers(), "{node}: another domain");
            assert!(
                replica.successions(Epoch::new(1), 9).unwrap().is_empty(),
                "{node}"
            );
        }
    }
}

#[test]
fn a_replica_tells_which_member_makes_no_blocks() {
    let cluster = Cluster::new();
    assert!(cluster.replica(1).tracks().is_empty(), "no turn yet");
    cluster.cut(&[4]);
    without_the_fourth(&cluster, 1, 4);
    let tracks = cluster.replica(1).tracks();
    let members: Vec<u64> = tracks.keys().map(|member| member.get()).collect();
    assert_eq!(members, [1, 2, 3, 4]);
    for member in [1, 2, 3] {
        let track = tracks[&NodeId::new(member)];
        assert!(
            track.turns() >= 3,
            "{member}: a turn for each sub-DAG but one"
        );
        assert_eq!(track.missed(), 0, "{member}");
    }
    let cut = tracks[&NodeId::new(4)];
    assert_eq!(cut.missed(), cut.turns(), "it made none of their blocks");
    assert!(cut.missed_last(3));
    // The turns are those of an epoch: the next starts with none.
    cluster.cut(&[]);
    for _ in 0..4 {
        cluster.beat();
    }
    let next = cluster.renewed(&[1, 2, 3, 4]);
    for node in [1, 2, 3] {
        cluster
            .finish(cluster.replica(node).second(next.clone()))
            .unwrap();
    }
    cluster.carry();
    assert_eq!(cluster.replica(1).epoch(), Epoch::new(1));
    let fresh = cluster.replica(1).tracks();
    let back = fresh[&NodeId::new(4)];
    assert_eq!(back.missed(), 0, "what it missed was before: {fresh:?}");
}

#[test]
fn the_committee_that_goes_on_itself_is_led_without_the_member_that_made_no_blocks() {
    let cluster = Cluster::new();
    let led = |by: &[u64]| by.iter().copied().map(NodeId::new).collect();
    let leading = cluster.replica(1).leading();
    assert_eq!(leading, led(&[1, 2, 3, 4]), "all lead the first epoch");
    cluster.cut(&[4]);
    without_the_fourth(&cluster, 1, 4);
    let next = cluster.renewed(&[1, 2, 3, 4]);
    for node in [1, 2, 3] {
        let mut seconded: Waited<'_> = Box::pin(async {
            let seconded = cluster.replica(node).second(next.clone()).await;
            seconded.map(|()| Settled::Endorsed)
        });
        let became = cluster.settle(&mut seconded, &[1, 2, 3]);
        assert_eq!(became, Settled::Endorsed, "{node}");
    }
    for _ in 0..8 {
        cluster.carry();
        cluster.expire(&[1, 2, 3]);
    }
    for node in [1, 2, 3] {
        assert_eq!(cluster.replica(node).epoch(), Epoch::new(1), "{node}");
        let now = cluster.replica(node).leading();
        assert_eq!(now, led(&[1, 2, 3]), "{node}");
    }
    // No round of the epoch waits for the member that is away.
    let sent = cluster.sent(1);
    let mut waited = cluster.put(1, put(9, "after", b"1"));
    cluster.carry();
    assert!(applied(&mut waited), "no timer ran");
    assert!(cluster.sent(1) > sent);
}

#[test]
fn the_committee_makes_the_change_its_members_signed() {
    for when in When::EACH {
        let cluster = Cluster::when(PLAIN, when);
        // One the committee did not make is refused before it is offered.
        let forged = change_in(Domain::new([9; 32]), 1, &[1, 2, 3]);
        let mut refused: Waited<'_> =
            Box::pin(async { cluster.replica(1).change(forged).await.map(Settled::Change) });
        assert!(poll(&mut refused).unwrap().is_err());
        assert_eq!(cluster.sent(1), 0);
        let mut changed: Waited<'_> = Box::pin(async {
            cluster
                .replica(2)
                .change(change_to(1, &[1, 2, 3, 4]))
                .await
                .map(Settled::Change)
        });
        assert!(poll(&mut changed).is_none());
        cluster.carry();
        assert_eq!(
            poll(&mut changed).unwrap().unwrap(),
            Settled::Change(Epoch::new(1))
        );
        // The epoch that ended makes no second change.
        let mut late: Waited<'_> = Box::pin(async {
            cluster
                .replica(2)
                .change(change_to(1, &[1, 2, 3]))
                .await
                .map(Settled::Change)
        });
        assert!(failed(&mut late).contains("epoch"));
    }
}

#[test]
fn members_that_were_answered_alike_hand_the_app_the_answer() {
    use crate::replica::Turn;
    use crate::replica::fixture::{controlled, install, shop};
    use oleaph_storage::{Call, Destinations, Install, Response};

    let cluster = Cluster::shaped((controlled, |config| config));
    assert!(cluster.replica(1).requests().is_empty(), "nothing asked");
    let call = Call::app(shop(), b"fetch".to_vec(), Vec::new(), Vec::new());
    let places: Destinations = "example.com".parse().unwrap();
    let allowed = Write::Install(Install::Destinations(places.clone()));
    for (nonce, command) in [(1, install()), (2, allowed), (3, Write::Call(call))] {
        let bytes = command.encode().unwrap().payload().to_vec();
        let signed = SignedIngress::sign(&caller(), &whom(), ingress(EXPIRY, nonce, bytes));
        let ran = cluster.finish(cluster.replica(1).offer(signed)).unwrap();
        assert!(matches!(ran, Settled::Applied(_)), "{ran:?}");
        cluster.carry();
    }
    let replica = cluster.replica(1);
    assert_eq!(replica.errand(), None, "it waits for the web");
    let turns: Vec<Turn> = (1..=4)
        .map(|node| cluster.replica(node).requests().first().unwrap().2)
        .collect();
    let first = turns.iter().filter(|turn| **turn == Turn::Now).count();
    assert_eq!(first, 2, "{turns:?}");
    let asked = replica.requests().remove(0).0;
    assert_eq!(replica.destinations(&asked), places);
    let answer = || Ok(Response::new(200, Vec::new(), b"42".to_vec()));
    assert_eq!(cluster.read(1, "app/shop/count"), None);
    cluster.finish(replica.answer(&asked, answer())).unwrap();
    assert!(replica.requests().is_empty(), "it answered");
    assert!(replica.errand().is_some(), "the others may come so long");
    assert_eq!(cluster.read(2, "app/shop/count"), None, "one alone");
    cluster
        .finish(cluster.replica(2).answer(&asked, answer()))
        .unwrap();
    cluster.carry();
    for node in 1..=4 {
        let counted = cluster.read(node, "app/shop/count");
        assert_eq!(counted.as_deref(), Some(&b"."[..]), "{node}");
        assert!(cluster.replica(node).requests().is_empty(), "{node}");
    }
    let late = cluster.finish(cluster.replica(3).answer(&asked, answer()));
    assert!(late.unwrap_err().to_string().contains("awaits"));
}

#[test]
fn every_member_s_node_is_given_what_an_app_publishes_while_it_is_news() {
    use crate::replica::fixture::{called, controlled, install, logged};

    let cluster = Cluster::shaped((controlled, |config| config));
    cluster.net.cut.lock().push(4);
    // No other test logs as much.
    for (nonce, command) in [
        (1, install()),
        (2, called("post", "02")),
        (3, called("tells", "0")),
    ] {
        let bytes = command.encode().unwrap().payload().to_vec();
        let signed = SignedIngress::sign(&caller(), &whom(), ingress(EXPIRY, nonce, bytes));
        let ran = cluster.finish(cluster.replica(1).offer(signed)).unwrap();
        assert!(matches!(ran, Settled::Applied(_)), "{ran:?}");
        cluster.carry();
    }
    let given = |node: u64| -> Vec<Posted> {
        let given = cluster.net.posted.lock().clone();
        let given = given.into_iter().filter(|(to, ..)| to.get() == node);
        given
            .map(|(_, space, posted)| {
                assert_eq!(space, shard().space());
                posted
            })
            .collect()
    };
    let told = given(1);
    assert_eq!(told.len(), 2, "{told:?}");
    assert_eq!((given(2), given(3)), (told.clone(), told), "alike");
    let id = shard().id().get();
    assert_eq!(logged(id, "posting 02"), 3, "each keeps what it ran");
    // One that catches up long after has no news.
    let _before = cluster
        .net
        .clock
        .fetch_add(11_000_000_000, Ordering::Relaxed);
    cluster.net.cut.lock().clear();
    for _ in 0..8 {
        cluster.beat();
        cluster.carry();
    }
    assert!(cluster.read(4, "app/shop/n").is_some(), "it caught up");
    assert_eq!(given(4), []);
    assert_eq!(logged(id, "posting 02"), 3);
}

#[test]
fn what_was_published_is_news_for_so_long() {
    let time = Time::new(5);
    let last = time.after(super::NEWS);
    assert!(super::is_news(time, last));
    let past = last.after(Duration::from_nanos(1));
    assert!(!super::is_news(time, past));
}

/// The split of the fixture's shard at `at`, the first of the replicas of
/// `cluster` having posted the key it votes with in the new shard: each of
/// the others that sees so posts its own.
fn division(cluster: &Cluster, at: &[u8]) -> Division {
    cluster.posted(Tenure::Heir(shard().epoch()));
    let holding = &cluster.replica(1).holding;
    let division = holding.consent(|consent| consent.division(&shard(), at.to_vec()));
    division.unwrap()
}

#[test]
fn the_committee_amends_the_terms_every_member_decides_on() {
    let cluster = Cluster::new();
    let amendment = Amendment::new(0, Setting::Mix(SpaceId::new(3)));
    let signed = |node| cluster.replica(node).consent(&amendment).unwrap();
    let signatures: Vec<_> = (1..=3).map(signed).collect();
    let short = AmendmentCertificate::new(amendment.clone(), signatures.iter().take(2).cloned());
    let refused = cluster.finish(cluster.replica(4).amend(short));
    assert!(refused.is_err(), "a quorum signs");
    cluster.carry();
    let height = cluster.replica(4).height().get();
    assert_eq!(height, 0, "it gives the committee none it would refuse");
    let certificate = AmendmentCertificate::new(amendment.clone(), signatures);
    let serial = cluster.finish(cluster.replica(4).amend(certificate.clone()));
    assert_eq!(serial.unwrap(), 1, "amended");
    cluster.carry();
    let mut expected = Terms::first();
    assert_eq!(expected.amend(&certificate, &vouchers()), Ok(1));
    for node in 1..=4 {
        assert_eq!(cluster.replica(node).terms(), expected, "{node}");
    }
    let again = cluster.finish(cluster.replica(1).amend(certificate));
    assert!(
        again.unwrap_err().to_string().contains("amend"),
        "not twice"
    );
    // A node no committee holds signs nothing as a member.
    let dir = tempfile::tempdir().unwrap();
    let fifth = open(&dir, 5, &cluster.net, PLAIN);
    let stranger = Rejection::Stranger(NodeId::new(5));
    assert_eq!(fifth.consent(&amendment).err(), Some(stranger));
}

#[test]
fn a_shard_that_follows_no_registry_takes_no_listing() {
    let cluster = Cluster::new();
    let listed = Listed::new(Vec::new()).unwrap();
    assert_eq!(
        cluster.replica(1).listing(&listed),
        Err(Unlisted::Unfollowed)
    );
    let error = cluster.finish(cluster.replica(1).list(&listed));
    let error = error.unwrap_err().to_string();
    assert!(error.contains("follows no registry"), "{error}");
    assert_eq!(cluster.replica(2).terms().following(), None, "unchanged");
}

#[test]
fn a_replica_takes_in_what_its_transport_gathered_as_it_does_each_alone() {
    let cluster = Cluster::new();
    let mut waited = cluster.put(1, put(1, "a", b"1"));
    assert!(poll(&mut waited).is_none());
    // Every message on its way goes to the member it is for with the
    // others for that member, until none is on its way.
    for _ in 0..64 {
        let flights: Vec<_> = cluster.net.flights.lock().drain(..).collect();
        if flights.is_empty() {
            break;
        }
        for node in 1..=4 {
            let gathered = flights.iter().filter(|(_, to, _)| to.get() == node);
            let gathered = gathered.map(|(from, _, message)| (*from, message.clone()));
            cluster
                .replica(node)
                .receive_all([cluster.replica(node).foresee(gathered)]);
        }
    }
    assert!(applied(&mut waited));
    for node in 1..=4 {
        assert_eq!(cluster.read(node, "a").as_deref(), Some(b"1".as_slice()));
    }
}

#[test]
fn a_replica_checks_ahead_while_its_state_is_held_and_no_block_twice() {
    let cluster = Cluster::new();
    let _given = cluster.put(1, put(1, "a", b"1"));
    let replica = cluster.replica(2);
    let before = replica.intake.foresight();
    let block = loop {
        let next = cluster.net.flights.lock().pop_front();
        let (from, to, message) = next.expect("a block is made");
        if let Message::Lean(lean) = &message {
            let author = cluster.replica(from.get()).inner.lock();
            break author.member.core.block(lean.header().id()).cloned();
        }
        cluster.replica(to.get()).receive(from, message);
    };
    let block = block.expect("its author has it");
    let id = BTreeSet::from([block.header().id()]);
    let author = block.header().author();
    let held = replica.inner.lock();
    let foreseen = replica.foresee([(author, Message::Blocks(vec![block]))]);
    assert_eq!(replica.sighted.lock().among(&id), id, "not again");
    drop(held);
    replica.receive_all([foreseen]);
    assert!(
        id.iter()
            .all(|id| replica.inner.lock().member.core.knows(*id))
    );
    let after = replica.intake.foresight();
    assert!(!Arc::ptr_eq(&before, &after), "as the member does now");
}

#[test]
fn a_replica_says_that_it_sits_in_its_epoch() {
    let cluster = Cluster::new();
    let presence = cluster.replica(2).presence();
    assert!(presence.is_some(), "it is of the committee");
}

#[test]
fn whoever_waits_for_a_proof_has_it_once_it_shows_what_they_ask() {
    let cluster = Cluster::new();
    let replica = cluster.replica(2);
    let claim = Claim::Keys(Span::FULL.into());
    let once = |shown: bool| {
        let shows = move |_: &Certified| shown;
        Box::pin(replica.certify_once(&claim, Weight::Quorum, shows))
    };
    let (mut any, mut other) = (once(true), once(false));
    let mut context = Context::from_waker(noop_waker_ref());
    assert!(any.as_mut().poll(&mut context).is_pending(), "none yet");
    assert!(other.as_mut().poll(&mut context).is_pending());
    cluster.run(1, put(1, "a", b"1"));
    for _ in 0..4 {
        cluster.beat();
    }
    let proof = replica.certify(&claim, Weight::Quorum);
    assert!(proof.is_some());
    assert_eq!(any.as_mut().poll(&mut context), Poll::Ready(proof));
    assert!(other.as_mut().poll(&mut context).is_pending(), "not shown");
    replica.halt(&mut replica.inner.lock(), &full());
    assert_eq!(other.as_mut().poll(&mut context), Poll::Ready(None));
}

#[test]
fn a_member_proves_what_the_committee_says_it_applied() {
    for when in When::EACH {
        let cluster = Cluster::when(PLAIN, when);
        let replica = cluster.replica(2);
        assert_eq!(replica.attested(Weight::OneHonest), None);
        assert_eq!(
            replica.certify(&Claim::State, Weight::Quorum),
            None,
            "nothing certified"
        );
        cluster.run(1, put(1, "a", b"1"));
        for _ in 0..4 {
            cluster.beat();
        }
        let first = replica.attested(Weight::Quorum).unwrap();
        assert_eq!(first.applied().height(), replica.height());
        let certified = replica
            .certify(&Claim::Keys(Span::FULL.into()), Weight::Quorum)
            .unwrap();
        let mut bytes = Vec::new();
        certified.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        let read = Certified::decode(&mut reader).unwrap();
        reader.finish().unwrap();
        assert_eq!(read, certified, "round trip");
        let vouched = read.open(&vouchers(), Weight::Quorum).unwrap();
        assert!(vouched.state().is_ok(), "of the state the committee names");
        assert_eq!(vouched.time(), first.time(), "as fresh as its oldest block");
        assert!(first.time() > Time::ZERO);
        let elsewhere = Vouchers::new(
            Epoch::FIRST,
            vouchers().committee().clone(),
            Domain::new([7; 32]),
        );
        assert!(
            read.open(&elsewhere, Weight::Quorum).is_err(),
            "another committee's word"
        );
        assert!(
            replica
                .listed(&[Span::FULL.into(), Span::FULL.into()])
                .is_some()
        );
        assert_eq!(
            replica.listed(&vec![Span::FULL.into(); 17]),
            None,
            "too many spans"
        );
        // A certificate of a ledger the replica has moved on from proves the
        // state it held there, which it keeps for a few heights.
        cluster.run(3, put(2, "b", b"2"));
        for _ in 0..4 {
            cluster.beat();
        }
        let second = replica.attested(Weight::Quorum).unwrap();
        assert!(second.applied().height() > first.applied().height());
        assert!(replica.certify(&Claim::State, Weight::Quorum).is_some());
        replica.inner.lock().attested = Words::new(None, Some(first));
        let then = replica
            .certify(&Claim::Keys(Span::FULL.into()), Weight::Quorum)
            .unwrap();
        let earlier = then.open(&vouchers(), Weight::Quorum).unwrap();
        let at = earlier.state().unwrap().version();
        assert_eq!(
            earlier.keys(at, &Span::FULL.into()),
            Ok(Keys::Read(vec![(b"a".to_vec(), b"1".to_vec())])),
            "as it was then: without `b`"
        );
        for (key, value) in [(b"a", Some(b"1".to_vec())), (b"b", None), (b"c", None)] {
            let one =
                Span::new(key.as_slice(), End::Before([key.as_slice(), &[0]].concat())).unwrap();
            let proof = replica
                .certify(&Claim::Keys(one.clone().into()), Weight::Quorum)
                .unwrap();
            let shown = proof
                .open(&vouchers(), Weight::Quorum)
                .unwrap()
                .keys(at, &one.into());
            let expected: Vec<(Vec<u8>, Vec<u8>)> = value
                .into_iter()
                .map(|value| (key.to_vec(), value))
                .collect();
            assert_eq!(shown, Ok(Keys::Read(expected)), "{key:?} alone");
        }
    }
}

#[test]
fn a_replica_takes_commands_and_transactions_as_any_shard_does() {
    let cluster = Cluster::new();
    let replica = cluster.replica(1);
    assert_eq!(replica.node(), NodeId::new(1));
    assert_eq!(replica.shard(), shard());
    assert_eq!(replica.route(), Route::Here);
    assert_eq!(replica.duty(), Duty::Mine);
    let members = replica.members();
    assert!((1..=4).all(|node| members.votes(NodeId::new(node))));
    assert!(!members.votes(NodeId::new(5)));
    let write = Write::Kv(WriteBatch::new().put("a", "1"));
    let _put = cluster.finish(replica.propose(write)).unwrap();
    cluster.carry();
    let held = |state: oleaph_shard::Reading<'_, oleaph_storage::Fielded>| {
        state.kv().get(b"a").unwrap().map(|value| value.to_vec())
    };
    let read = cluster.finish(cluster.replica(3).read(held)).unwrap();
    assert_eq!(read.as_deref(), Some(b"1".as_slice()));
    // A transaction reads what the heights made and what it wrote.
    let mut txn = cluster.finish(replica.begin()).unwrap();
    assert_eq!(txn.get(b"a").unwrap().as_deref(), Some(b"1".as_slice()));
    txn.put("b", "2");
    txn.delete("a");
    assert_eq!(txn.get(b"b").unwrap().as_deref(), Some(b"2".as_slice()));
    assert_eq!(txn.get(b"a").unwrap(), None);
    let committed = cluster.finish(txn.commit()).unwrap();
    cluster.carry();
    assert_eq!(cluster.read(2, "a"), None);
    assert_eq!(cluster.read(2, "b").as_deref(), Some(b"2".as_slice()));
    // One that wrote nothing commits without a block.
    let height = replica.height();
    let mut reads = cluster.finish(replica.begin()).unwrap();
    let all = reads.range(Bound::Unbounded, Bound::Unbounded).unwrap();
    assert_eq!(all, [(b"b".to_vec(), b"2".to_vec())]);
    assert_eq!(cluster.finish(reads.commit()).unwrap(), committed);
    cluster.carry();
    assert_eq!(replica.height(), height);
    // One that read what another wrote since does not commit.
    let mut late = cluster.finish(cluster.replica(2).begin()).unwrap();
    assert!(late.get(b"b").unwrap().is_some());
    cluster.run(3, put(7, "b", b"3"));
    late.put("c", "4");
    assert!(cluster.finish(late.commit()).is_err());
    cluster.carry();
    assert_eq!(cluster.read(1, "c"), None);
    // A node no committee holds is no place to give commands.
    let dir = tempfile::tempdir().unwrap();
    let fifth = open(&dir, 5, &cluster.net, PLAIN);
    assert_eq!(fifth.duty(), Duty::Others);
}

#[test]
fn a_command_the_shard_does_not_allow_is_told_as_any_that_aborts() {
    let cluster = Cluster::new();
    let forget = Write::Collect(Collect::Forget(Deadline::from_nanos(u64::MAX)));
    let told = cluster.finish(cluster.replica(1).propose(forget));
    let barred = Outcome::Aborted(Abort::Barred(Barred::Unallowed));
    assert_eq!(told.unwrap(), barred);
}

#[test]
fn a_committee_of_one_runs_the_commands_it_is_given() {
    let net = Arc::new(Net::default());
    let dir = tempfile::tempdir().unwrap();
    let one = NodeId::new(1);
    let members = [(one, key(1).verifying_key())].into();
    let alone = Vouchers::new(
        Epoch::FIRST,
        Committee::new(members).unwrap(),
        Domain::new([1; 32]),
    );
    let config = Config::new(one, key(1), alone);
    let ledger = Ledger::new(ShardState::default());
    let voter = Voter::new(config, keyring(dir.path(), 1));
    let member = Restart::new(dir.path(), &Options::default(), voter, &ledger)
        .and_then(|restart| restart.member(BEAT))
        .unwrap();
    let bus = Bus {
        node: one,
        key: caller(),
        net: Arc::clone(&net),
    };
    let replica = Replica::start(member, BTreeMap::new(), PACE, bus);
    // Each of its blocks is a quorum's: it makes those that commit the
    // command, with no other's to wait for, and no more.
    for (nonce, key) in (1..).zip(["a", "b"]) {
        let ingress = put(nonce, key, b"1").into_ingress();
        let signed = SignedIngress::sign(&caller(), &replica.addressee(), ingress);
        let mut waited: Waited<'_> = Box::pin(replica.offer(signed));
        assert!(applied(&mut waited), "{key}");
        assert_eq!(replica.height().get(), u64::from(nonce));
    }
    let round = replica.inner.lock().member.core.round();
    assert!(round < Round::new(16), "{round:?}");
    let held = |state: oleaph_shard::Reading<'_, oleaph_storage::Fielded>| {
        state.kv().get(b"b").unwrap().map(|value| value.to_vec())
    };
    let mut read = std::pin::pin!(replica.read(held));
    let mut context = Context::from_waker(noop_waker_ref());
    let Poll::Ready(read) = read.as_mut().poll(&mut context) else {
        panic!("it reads what it ran");
    };
    assert_eq!(read.unwrap().as_deref(), Some(b"1".as_slice()));
    // It ends its epoch by its own word, and makes the first height of
    // the next with no command.
    let same = Committee::new([(one, key_in(1, 1).verifying_key())].into()).unwrap();
    let made = Change::new(Epoch::new(1), same, peers(&[1])).unwrap();
    let consent = Endorsement::sign(&key(1), Domain::new([1; 32]), one, &made);
    let change = ChangeCertificate::new(made, vec![consent]);
    let mut changed = std::pin::pin!(replica.change(change));
    let Poll::Ready(epoch) = changed.as_mut().poll(&mut context) else {
        panic!("it makes the change");
    };
    assert_eq!(epoch.unwrap(), Epoch::new(1));
    assert_eq!(replica.epoch(), Epoch::new(1));
    assert_eq!(replica.height().get(), 4);
    assert!(replica.attested(Weight::OneHonest).is_some());
}

mod overdue;
mod owed;
mod pledges;
mod renew;
mod sharing;
mod split;
mod strays;
mod watching;

#[test]
fn a_shard_that_rests_lets_keys_go_from_its_nodes_memory() {
    let within = |ledger: Ledger| ledger.within(Allowance::new(0).share());
    let cluster = Cluster::shaped((within, PLAIN.1));
    cluster.run(1, put(1, "a", b"1"));
    let replica = cluster.replica(1);
    let is_filed = || replica.holding.ledger().kv().fields().is_some();
    let height = replica.height();
    assert!(!is_filed(), "its files are being written");
    for _ in 0..2 {
        replica.beat();
        replica.holding.runner().depot().wait();
    }
    replica.beat();
    assert!(is_filed());
    assert_eq!(replica.height(), height, "it still rests");
}

/// The others hold theirs in memory whole meanwhile, and nobody can tell.
#[test]
fn a_replica_lets_go_of_its_graph_and_goes_on_as_the_others_do() {
    let add = |nonce, vgp| {
        let vgp = oleaph_graph::Vgp::new(vgp);
        let labels = Vec::new();
        let command = Write::Graph(oleaph_graph::Change::AddNode { vgp, labels }).encode();
        let command = command.unwrap().payload().to_vec();
        SignedIngress::sign(&caller(), &whom(), ingress(EXPIRY, nonce, command))
    };
    let cluster = Cluster::new();
    for nonce in 1..=3 {
        cluster.run(1, add(nonce, u32::from(nonce)));
    }
    let replica = cluster.replica(1);
    let before = replica.graph_in_memory();
    assert!(before > 0, "it holds a graph");
    let dir = tempfile::tempdir().unwrap();
    let swap = Arc::new(Swap::new(dir.path()).unwrap());
    replica.shed_graph(&swap, before).unwrap();
    assert_eq!(replica.graph_in_memory(), before, "it has room");
    // What was looked at stays once.
    for _ in 0..2 {
        replica.shed_graph(&swap, 0).unwrap();
    }
    let after = replica.graph_in_memory();
    assert!(after < before, "{after} of {before}");
    let held = |node| cluster.replica(node).holding.copy();
    assert_eq!(held(1), held(2), "it reads as it did");
    replica.shed_graph(&swap, 0).unwrap();
    cluster.run(1, add(4, 2));
    assert_eq!(held(1), held(2), "and goes on");
}

//= docs/bft.md#read-and-write
//# It then hands the writes it is given to the others, and the page says `1`
//# until it caught up.
#[test]
fn a_replica_that_hears_late_is_behind_until_it_hears_in_time() {
    let cluster = Cluster::new();
    let replica = cluster.replica(1);
    assert_eq!(replica.standing(), Standing::Abreast);
    replica.hears(Standing::Behind);
    assert_eq!(replica.standing(), Standing::Behind);
    replica.hears(Standing::Abreast);
    assert_eq!(replica.standing(), Standing::Abreast);
}
