//! Replicas on `oleaph-cft` under the deterministic simulator, sending
//! each other mail through an in-process transport that encodes it as the
//! network would.

use oleaph_levels::{Course, Release};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::Arc;
use std::time::Duration;

use std::pin::{Pin, pin};
use std::task::Poll;

use oleaph_cft::{
    Ballot, Base, Entry, Hard, Incarnation, Index, Journal, Keeping, Machine as _, Members,
    Payload, Position, Recall, Record, Recovered, Standing, Term,
};
use oleaph_consensus::{
    Accepted, Duty, FastId, FastPath, GivenUp, Replicated, Role, Route, Wait, Witnessed,
};
use oleaph_crypto::NodeSecret;
use oleaph_shard::SpaceId;
use oleaph_shard::{Applied, ShardId, Source};
use oleaph_storage::{
    Call, Collect, Command, DaemonCall, DaemonName, DaemonTurn, Deadline, Decide, Decision, Draft,
    Install, KvStateOn, Lineup, Prepare, Primary, Restrata, Revision, Room, Span, Spans, TxnId,
    WriteBatch,
};
use oleaph_turns::Whose;
use openraft_rt::AsyncRuntime as _;
use openraft_rt_sim::SimRuntime;
use parking_lot::Mutex;

use super::machine::herald::testing::{DRAWN, install, say};
use super::machine::{Ground, Held, Heralds, Nursery, ShardMachine};
use super::opening::{Planted, catch_up, founded, goes_with, opened};
use super::{Directory, Effect, Loaded, Reach, Replica};
use crate::config::{Drive, Settings};
use crate::error::Error;
use crate::keys::empty;
use crate::layout::{Home, Layout};
use crate::network::rpc::{Message, Request, Response};
use crate::network::{Connection, Failure, Transport};
use crate::replica::{Member, Stop};
use crate::types::testing::peer;
use crate::types::{Flush, NodeId, Peer, Progress};

crate::declare_config!(Test, SimRuntime);

const SHARD: ShardId = ShardId::FIRST;

/// The replicas the transport reaches, by node and shard.
type Reached = BTreeMap<(NodeId, ShardId), Arc<Replica<Test>>>;

/// The replicas the transport reaches, and the nodes cut off from the
/// others: what they send and what is sent to them is lost.
#[derive(Debug, Clone, Default)]
struct Wires(Arc<Mutex<Reached>>, Arc<Mutex<BTreeSet<NodeId>>>);

impl Wires {
    /// Whether the link from `from` to `to` is cut.
    fn cut(&self, from: NodeId, to: NodeId) -> bool {
        let isolated = self.1.lock();
        isolated.contains(&from) || isolated.contains(&to)
    }
}

impl Transport for Wires {
    type Connection = Wire;

    fn connect(&self, target: NodeId, _peer: &Peer) -> Wire {
        Wire {
            to: target,
            wires: self.clone(),
        }
    }
}

#[derive(Debug)]
struct Wire {
    to: NodeId,
    wires: Wires,
}

impl Connection for Wire {
    async fn call(&mut self, message: Message, _deadline: Duration) -> Result<Response, Failure> {
        // As the network carries it.
        let message = Message::decode(&message.encode().unwrap()).unwrap();
        let replica = self
            .wires
            .0
            .lock()
            .get(&(self.to, message.shard()))
            .cloned();
        let Some(replica) = replica else {
            return Err(Failure::Unreachable(io::Error::other("down")));
        };
        Ok(match message.into_request() {
            Request::Mail { from, .. } if self.wires.cut(from, self.to) => {
                return Err(Failure::Unreachable(io::Error::other("cut off")));
            }
            Request::Mail { from, peer, mails } => {
                replica.deliver(from, &peer, mails);
                Response::Received
            }
        })
    }
}

fn id(id: u64) -> NodeId {
    NodeId::new(id)
}

fn member(id: u64) -> Member {
    Member::new(
        NodeId::new(id),
        NodeSecret::from_seed([u8::try_from(id).unwrap(); 32]),
    )
}

/// Replicas of one shard, each in a directory of its own.
struct Cluster {
    root: tempfile::TempDir,
    wires: Wires,
    settings: Settings,
}

impl Cluster {
    /// The shard founded on n1 with the voters `voters`; nobody runs yet.
    fn founded(voters: &[u64]) -> Self {
        let cluster = Self {
            root: tempfile::tempdir().unwrap(),
            wires: Wires::default(),
            settings: Settings::timed(
                Duration::from_millis(20),
                Duration::from_millis(100)..Duration::from_millis(200),
            )
            .unwrap(),
        };
        let members = Members::new(voters.iter().copied().map(id).collect(), BTreeSet::new());
        let peers = voters
            .iter()
            .map(|&voter| (id(voter), peer(voter)))
            .collect();
        let held = Held::founding(Course::first(Release::OURS), Index::new(1), members, peers);
        let layout = cluster.layout(1);
        layout.sow_state(SHARD, &held, &empty(SHARD)).unwrap();
        let _planted = layout.plant_snapshot(SHARD).unwrap();
        layout.discard(SHARD).unwrap();
        cluster
    }

    fn layout(&self, node: u64) -> Layout {
        Layout::open(&self.root.path().join(node.to_string())).unwrap()
    }

    /// Starts node `node`'s replica.
    fn start(&self, node: u64) -> Arc<Replica<Test>> {
        self.start_of(node, SHARD)
    }

    /// Starts node `node`'s replica of `shard`.
    fn start_of(&self, node: u64, shard: ShardId) -> Arc<Replica<Test>> {
        let home = self.layout(node).home(shard);
        std::fs::create_dir_all(home.log()).unwrap();
        let reach = Reach::new(self.wires.clone(), Directory::default(), peer(node));
        let ground = Ground::new(home, Nursery::driven(Drive::Runtime), Heralds::default());
        let loaded = Loaded::read::<Test>(&member(node), shard, ground).unwrap();
        let first = |_, _| true;
        let replica = Replica::start(&member(node), (loaded, first), &self.settings, reach);
        let replica = Arc::new(replica.unwrap());
        let _former = self
            .wires
            .0
            .lock()
            .insert((id(node), shard), Arc::clone(&replica));
        replica
    }

    /// Stops node `node`'s replica as `stop` says.
    fn stop(&self, node: u64, stop: Stop) {
        let replica = self.wires.0.lock().remove(&(id(node), SHARD)).unwrap();
        replica.shutdown(stop).unwrap();
    }

    fn replica(&self, node: u64) -> Arc<Replica<Test>> {
        Arc::clone(&self.wires.0.lock()[&(id(node), SHARD)])
    }

    /// Cuts node `node` off from the others until [`Cluster::heal`].
    fn isolate(&self, node: u64) {
        let _new = self.wires.1.lock().insert(id(node));
    }

    /// Joins every node that was cut off again.
    fn heal(&self) {
        self.wires.1.lock().clear();
    }

    /// The replica that leads, once one does.
    async fn leader(&self) -> Arc<Replica<Test>> {
        self.leader_of(SHARD).await
    }

    /// The replica of `shard` that leads, once one does.
    async fn leader_of(&self, shard: ShardId) -> Arc<Replica<Test>> {
        for _ in 0..500 {
            let leader = self
                .wires
                .0
                .lock()
                .iter()
                .filter(|((_, of), _)| *of == shard)
                .map(|(_, replica)| replica)
                .find(|replica| {
                    replica
                        .core()
                        .is_ok_and(|status| status.standing() == Standing::Leader)
                })
                .cloned();
            if let Some(leader) = leader {
                return leader;
            }
            SimRuntime::sleep(Duration::from_millis(10)).await;
        }
        panic!("nobody leads");
    }

    /// Waits until `node` applied up to `index`.
    async fn applied(&self, node: u64, index: Index) {
        for _ in 0..500 {
            let replica = self.replica(node);
            let counts = replica.recall() == crate::types::Recall::Whole;
            if counts && replica.core().unwrap().applied() >= index {
                return;
            }
            SimRuntime::sleep(Duration::from_millis(10)).await;
        }
        panic!("n{node} did not apply {index}");
    }
}

fn put(key: &str) -> Command {
    Command::Kv(WriteBatch::new().put(key, key))
}

/// Every key `replica` holds.
fn keys(replica: &Replica<Test>) -> Vec<(Vec<u8>, Vec<u8>)> {
    replica.read_local(|state| {
        state
            .kv()
            .range(std::ops::Bound::Unbounded, std::ops::Bound::Unbounded)
            .map(|entry| {
                let (key, value) = entry.unwrap();
                (key.into_owned(), value.into_owned())
            })
            .collect()
    })
}

#[test]
fn the_founder_leads_and_the_others_take_the_shard_from_it() {
    SimRuntime::with_seed(1).block_on(async {
        let cluster = Cluster::founded(&[1, 2, 3]);
        let unseeded = cluster.start(2);
        assert!(!unseeded.is_initialized(), "n2 holds nothing yet");
        assert!(!unseeded.is_initialized(), "nor when asked again");
        let status = unseeded.status();
        assert_eq!(status.snapshot(), None, "nor a snapshot");
        assert_eq!(status.role(), Role::Learner, "a member of nothing");
        assert!(unseeded.settled_members().is_some(), "no change under way");
        let founder = cluster.start(1);
        assert!(founder.is_initialized(), "its seed holds the shard");
        assert_eq!(founder.status().snapshot(), Some(1), "as its snapshot");
        let _started = cluster.start(3);
        let leader = cluster.leader().await;
        assert_eq!(leader.id(), id(1), "only the founder can stand");
        assert_eq!(Replicated::node(&*leader), id(1));
        assert!(leader.status().term() > 0, "in a term it stood in");
        assert_eq!(leader.status().leader(), Some(id(1)), "as it knows");
        let mut last = Index::ZERO;
        for key in ["a", "b", "c"] {
            let (index, applied) = leader.replicate(put(key)).await.unwrap();
            assert!(matches!(applied, Applied::Data(_)), "{applied:?}");
            assert!(index > last, "each after the one before");
            last = index;
        }
        for node in 2..=3 {
            cluster.applied(node, last).await;
            assert_eq!(
                keys(&cluster.replica(node)),
                keys(&leader),
                "n{node} holds what the leader holds"
            );
        }
        assert_eq!(keys(&leader).len(), 3);
        // Its load counts the writes it proposed in the second they fell
        // in, which the ten whole seconds before one of these include.
        // Ten seconds on, every write fell in the ten whole seconds before.
        let window = Duration::from_secs(10);
        SimRuntime::sleep(window).await;
        assert!(
            leader.busy().rate().bytes() > 0,
            "it counts the bytes it wrote"
        );
        for _ in 0..10 {
            leader.served(oleaph_storage::Reach::of([b"a".as_slice()]).unwrap());
        }
        SimRuntime::sleep(window).await;
        let read = leader.busy().rate().reads() > 0;
        assert!(read, "and the reads it served");
        assert!(leader.is_initialized(), "it committed entries");
        cluster.stop(1, Stop::Cleanly);
        assert!(!leader.is_initialized(), "a stopped replica holds none");
    });
}

#[test]
fn a_leader_reads_every_write_before_and_a_follower_points_at_it() {
    SimRuntime::with_seed(2).block_on(async {
        let cluster = Cluster::founded(&[1, 2, 3]);
        for node in 1..=3 {
            let _started = cluster.start(node);
        }
        let leader = cluster.leader().await;
        let (index, _) = leader.replicate(put("k")).await.unwrap();
        let read = Replicated::read(&*leader, |state| {
            state.kv().get(b"k").unwrap().map(Cow::into_owned)
        })
        .await
        .unwrap();
        assert_eq!(read, Some(b"k".to_vec()));
        // From memory, then from pages.
        for paged in [Spans::default(), Spans::from(Span::FULL)] {
            while leader.restrata(&paged, Room::All).unwrap() == Restrata::Going {}
            let machine = Arc::clone(&leader);
            let apart = Replicated::read_apart(&*leader, Whose::of(1), move |state| {
                // The state itself is free for writes meanwhile.
                assert!(machine.machine.is_free(), "none waits for it");
                let value = state.kv().get(b"k").unwrap().map(Cow::into_owned);
                (state.source(), value)
            });
            assert_eq!(apart.await.unwrap(), (Source::Copy, Some(b"k".to_vec())));
        }
        cluster.applied(2, index).await;
        let follower = cluster.replica(2);
        assert_eq!(leader.route(), Route::Here);
        assert_eq!(leader.duty(), Duty::Mine);
        assert_eq!(leader.status().role(), Role::Leader);
        assert_eq!(follower.route(), Route::Leader(id(1)));
        assert_eq!(follower.duty(), Duty::Others);
        assert_eq!(follower.status().role(), Role::Follower);
        let members = leader.settled_members().unwrap();
        assert!((1..=3).all(|node| members.votes(id(node))), "{members:?}");
        for refused in [
            Replicated::read(&*follower, |_| ()).await.unwrap_err(),
            Replicated::read_apart(&*follower, Whose::of(1), |_| ())
                .await
                .unwrap_err(),
        ] {
            assert!(
                matches!(
                    refused,
                    oleaph_consensus::Error::NotLeader { leader: Some(at) } if at == id(1)
                ),
                "{refused:?}"
            );
        }
        let unwritten = follower.replicate(put("x")).await.unwrap_err();
        assert!(
            matches!(unwritten, Error::NotLeader { .. }),
            "{unwritten:?}"
        );
    });
}

/// What the last `draw` of the app drew from, as `replica` holds it.
fn drew(replica: &Replica<Test>) -> Vec<u8> {
    replica.read_local(|state| {
        let value = state.kv().get(DRAWN.as_bytes()).unwrap();
        value.map(Cow::into_owned).unwrap()
    })
}

//= docs/apps.md#draw-random-values
//# the leader takes 32 bytes from its operating system for each call, and the
//# log hands them to the other replicas.
/// The leader draws once, and its log tells the others what.
#[test]
fn every_replica_gives_a_call_the_same_to_draw_from() {
    SimRuntime::with_seed(31).block_on(async {
        let cluster = Cluster::founded(&[1, 2, 3]);
        let _started = [1, 2, 3].map(|node| cluster.start(node));
        let leader = cluster.leader().await;
        let _installed = leader.replicate(install()).await.unwrap();
        let mut drawn = Vec::new();
        for _ in 0..2 {
            let (index, _) = leader.replicate(say("draw")).await.unwrap();
            for node in [1, 2, 3] {
                cluster.applied(node, index).await;
            }
            let held = [1, 2, 3].map(|node| drew(&cluster.replica(node)));
            assert_eq!(held[0].len(), 32, "from the bytes of the log");
            assert_eq!([&held[1], &held[2]], [&held[0]; 2]);
            drawn.extend(held.into_iter().next());
        }
        assert_ne!(drawn[0], drawn[1], "each call from its own");
    });
}

#[test]
fn a_leader_tells_how_much_of_what_it_committed_a_member_lacks() {
    SimRuntime::with_seed(3).block_on(async {
        let cluster = Cluster::founded(&[1, 2, 3]);
        for node in 1..=3 {
            let _started = cluster.start(node);
        }
        let leader = cluster.leader().await;
        let away = (1..=3).find(|node| id(*node) != leader.id()).unwrap();
        let (index, _) = leader.replicate(put("a")).await.unwrap();
        cluster.applied(away, index).await;
        for _ in 0..500 {
            if leader.behind(id(away)) == Some(0) {
                break;
            }
            SimRuntime::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(leader.behind(id(away)), Some(0));
        cluster.isolate(away);
        for key in ["b", "c"] {
            let _written = leader.replicate(put(key)).await.unwrap();
        }
        assert_eq!(leader.behind(id(away)), Some(2));
        assert_eq!(leader.behind(leader.id()), Some(0));
        assert_eq!(leader.behind(id(9)), None, "no member");
        let follower = cluster.replica(away);
        assert_eq!(follower.behind(leader.id()), None, "it hears of none");
        assert_eq!(follower.behind(id(away)), None);
    });
}

#[test]
fn a_write_a_new_leader_never_saw_is_lost_and_may_be_sent_again() {
    SimRuntime::with_seed(3).block_on(async {
        let cluster = Cluster::founded(&[1, 2, 3]);
        for node in 1..=3 {
            let _started = cluster.start(node);
        }
        let old = cluster.leader().await;
        let (index, _) = old.replicate(put("first")).await.unwrap();
        for node in 1..=3 {
            cluster.applied(node, index).await;
        }
        let cut = old.id().get();
        cluster.isolate(cut);
        let stranded = Arc::clone(&old);
        let lost = SimRuntime::spawn(async move { stranded.replicate(put("lost")).await });
        let mut new = cluster.leader().await;
        while new.id() == old.id() {
            SimRuntime::sleep(Duration::from_millis(10)).await;
            new = cluster.leader().await;
        }
        let (won, _) = new.replicate(put("won")).await.unwrap();
        cluster.heal();
        let error = lost.await.unwrap().unwrap_err();
        assert!(matches!(error, Error::Lost { .. }), "{error:?}");
        let error = oleaph_consensus::Error::from(error);
        assert!(error.may_run_again(), "it never took effect");
        assert!(error.redirect().is_some(), "it names where to send it");
        cluster.applied(cut, won).await;
        let held = keys(&old);
        assert!(
            held.iter().all(|(key, _)| key != b"lost"),
            "nobody holds it: {held:?}"
        );
    });
}

#[test]
fn a_learner_catches_up_becomes_a_voter_and_leaves() {
    SimRuntime::with_seed(3).block_on(async {
        let cluster = Cluster::founded(&[1, 2, 3]);
        for node in 1..=3 {
            let _started = cluster.start(node);
        }
        let leader = cluster.leader().await;
        for key in ["a", "b"] {
            let _written = leader.replicate(put(key)).await.unwrap();
        }
        assert_eq!(leader.progress(id(4)), Progress::Stranger);
        let _learner = cluster.start(4);
        let _added = leader.add_learner(id(4), peer(4)).await.unwrap();
        let _again = leader.add_learner(id(4), peer(4)).await.unwrap();
        for _ in 0..500 {
            if leader.progress(id(4)) == Progress::CaughtUp {
                break;
            }
            SimRuntime::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(leader.progress(id(4)), Progress::CaughtUp);
        assert_eq!(
            keys(&cluster.replica(4)),
            keys(&leader),
            "it took the shard"
        );
        let _promoted = leader.promote(id(4)).await.unwrap();
        assert_eq!(leader.progress(id(4)), Progress::Voter);
        let voter = leader.add_learner(id(4), peer(4)).await.unwrap_err();
        assert!(matches!(voter, Error::Raft(_)), "{voter:?}");
        let refused = leader.promote(id(4)).await.unwrap_err();
        assert!(matches!(refused, Error::NotCaughtUp { .. }), "{refused:?}");
        let _removed = leader.remove(id(4)).await.unwrap();
        for _ in 0..500 {
            if leader.progress(id(4)) == Progress::Stranger {
                break;
            }
            SimRuntime::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(leader.progress(id(4)), Progress::Stranger, "it left");
        assert_eq!(cluster.replica(2).progress(id(4)), Progress::Unknown);
        assert_eq!(leader.core().unwrap().voters().len(), 3);
        assert_eq!(
            leader.peer(id(4)),
            Some(peer(4)),
            "it still knows where n4 is"
        );
    });
}

#[test]
fn a_replica_tells_its_members_once_their_change_is_settled() {
    SimRuntime::with_seed(3).block_on(async {
        let cluster = Cluster::founded(&[1, 2, 3]);
        for node in 1..=3 {
            let _started = cluster.start(node);
        }
        let leader = cluster.leader().await;
        let _written = leader.replicate(put("a")).await.unwrap();
        let before = leader.footing().unwrap();
        assert_eq!(before.replicas(), &BTreeSet::from([1, 2, 3].map(id)));
        assert_eq!(before.shard(), &leader.shard());
        let _learner = cluster.start(4);
        let _added = leader.add_learner(id(4), peer(4)).await.unwrap();
        let after = leader.footing().unwrap();
        assert_eq!(after.replicas(), &BTreeSet::from([1, 2, 3, 4].map(id)));
        assert!(after.membership() > before.membership());
        for node in 1..=4 {
            cluster.applied(node, leader.core().unwrap().commit()).await;
            let told = cluster.replica(node).footing().unwrap();
            assert_eq!(told.membership(), after.membership(), "n{node}");
        }
        cluster.isolate(leader.core().unwrap().leader().unwrap().get());
        // It may never commit.
        let mut change = std::pin::pin!(leader.remove(id(4)));
        assert!(once(change.as_mut()).await.is_none());
        SimRuntime::sleep(Duration::from_millis(20)).await;
        assert_eq!(leader.footing(), None);
    });
}

/// So few entries call for no image by themselves.
#[test]
fn a_replica_asked_to_writes_an_image_however_little_changed() {
    SimRuntime::with_seed(5).block_on(async {
        let cluster = Cluster::founded(&[1]);
        let _started = cluster.start(1);
        let leader = cluster.leader().await;
        let lineup = Lineup::new(Revision::new(7), BTreeMap::new());
        let taken = Command::Install(Install::Versions(lineup));
        let _taken = leader.replicate(taken).await.unwrap();
        let revision = || leader.footing().unwrap().revision().get();
        SimRuntime::sleep(Duration::from_millis(50)).await;
        assert_eq!(revision(), 0, "not asked yet");
        leader.compact();
        for _ in 0..500 {
            if revision() == 7 {
                return;
            }
            SimRuntime::sleep(Duration::from_millis(10)).await;
        }
        panic!("no image");
    });
}

/// Moves the keys of `replica` a step towards keeping none in memory.
fn cramped(replica: &Replica<Test>) -> Restrata {
    replica.restrata(&Spans::default(), Room::Bytes(0)).unwrap()
}

/// Waits until `replica` keeps none in memory.
async fn emptied(replica: &Replica<Test>) {
    for _ in 0..500 {
        if cramped(replica) == Restrata::Settled {
            return;
        }
        SimRuntime::sleep(Duration::from_millis(10)).await;
    }
    panic!("its keys never settled");
}

/// What a write changed leaves memory once an image holds it.
#[test]
fn a_replica_short_of_room_writes_the_image_its_keys_wait_for() {
    SimRuntime::with_seed(6).block_on(async {
        let cluster = Cluster::founded(&[1]);
        let _started = cluster.start(1);
        let leader = cluster.leader().await;
        let _first = leader.replicate(put("a")).await.unwrap();
        emptied(&leader).await;
        // Whatever it was asked for so far is done.
        SimRuntime::sleep(Duration::from_millis(50)).await;
        let _second = leader.replicate(put("b")).await.unwrap();
        assert_eq!(cramped(&leader), Restrata::Unsettled, "no image yet");
        emptied(&leader).await;
        assert_eq!(keys(&leader).len(), 2);
    });
}

/// Keys return to memory as it has room, and read the same.
#[test]
fn a_replica_with_room_again_brings_its_keys_back() {
    SimRuntime::with_seed(6).block_on(async {
        let cluster = Cluster::founded(&[1]);
        let _started = cluster.start(1);
        let leader = cluster.leader().await;
        let _first = leader.replicate(put("a")).await.unwrap();
        emptied(&leader).await;
        let in_memory = || leader.read_local(|state| state.in_memory().total());
        let paged = in_memory();
        let back = || leader.bring_back(&Spans::default(), Room::All).unwrap();
        assert_eq!(back(), Restrata::Going);
        assert!(
            in_memory() > paged,
            "{} is no more than {paged}",
            in_memory()
        );
        assert_eq!(back(), Restrata::Settled);
        assert_eq!(keys(&leader).len(), 1);
    });
}

#[test]
fn a_replica_lets_go_of_a_graph_that_nobody_looks_at() {
    SimRuntime::with_seed(6).block_on(async {
        let cluster = Cluster::founded(&[1]);
        let _started = cluster.start(1);
        let leader = cluster.leader().await;
        let add = Command::Graph(oleaph_graph::Change::AddNode {
            vgp: oleaph_graph::Vgp::new(1),
            labels: Vec::new(),
        });
        let _added = leader.replicate(add).await.unwrap();
        let in_memory = || leader.read_local(oleaph_shard::ShardStateOn::graph_in_memory);
        let before = in_memory();
        let dir = tempfile::tempdir().unwrap();
        let swap = Arc::new(oleaph_graph::Swap::new(dir.path()).unwrap());
        // What was looked at stays once.
        leader.shed_graph(&swap, 0).unwrap();
        leader.shed_graph(&swap, 0).unwrap();
        let after = in_memory();
        assert!(after < before, "{after} of {before}");
    });
}

#[test]
fn a_replica_that_crashed_comes_back_from_its_journal() {
    SimRuntime::with_seed(4).block_on(async {
        let cluster = Cluster::founded(&[1, 2, 3]);
        for node in 1..=3 {
            let _started = cluster.start(node);
        }
        let leader = cluster.leader().await;
        let (index, _) = leader.replicate(put("a")).await.unwrap();
        cluster.applied(3, index).await;
        cluster.stop(3, Stop::AsACrash);
        let (later, _) = leader.replicate(put("b")).await.unwrap();
        let back = cluster.start(3);
        cluster.applied(3, later).await;
        assert_eq!(keys(&back), keys(&leader));
        cluster.stop(1, Stop::Cleanly);
        let next = cluster.leader().await;
        assert_ne!(next.id(), id(1), "another leads once n1 stopped");
        let (after, _) = next.replicate(put("c")).await.unwrap();
        assert!(after > later);
    });
}

#[test]
fn replicas_that_all_crashed_find_each_other_by_what_their_logs_hold() {
    SimRuntime::with_seed(6).block_on(async {
        let cluster = Cluster::founded(&[1]);
        for node in 1..=3 {
            let _started = cluster.start(node);
        }
        let leader = cluster.leader().await;
        for node in 2..=3 {
            let _added = leader.add_learner(id(node), peer(node)).await.unwrap();
            while leader.progress(id(node)) != Progress::CaughtUp {
                SimRuntime::sleep(Duration::from_millis(10)).await;
            }
            let _promoted = leader.promote(id(node)).await.unwrap();
        }
        let (index, _) = leader.replicate(put("k")).await.unwrap();
        for node in 1..=3 {
            cluster.applied(node, index).await;
        }
        for node in 1..=3 {
            cluster.stop(node, Stop::AsACrash);
        }
        // None applies the end of its log before it hears that others hold it
        // too, and a node hears only those that a replica of its own lists.
        for node in 1..=3 {
            let started = cluster.start(node);
            for other in 1..=3 {
                let is_listed = started.lists(id(other), peer(other).key().key());
                assert!(is_listed, "n{node} does not list n{other}");
            }
        }
        let next = cluster.leader().await;
        assert!(next.replicate(put("l")).await.is_ok(), "it goes on");
    });
}

#[test]
fn a_split_starts_the_new_shard_on_the_same_members() {
    SimRuntime::with_seed(5).block_on(async {
        let cluster = Cluster::founded(&[1, 2, 3]);
        for node in 1..=3 {
            let _started = cluster.start(node);
        }
        let leader = cluster.leader().await;
        for key in ["a", "k", "p", "z"] {
            let _written = leader.replicate(put(key)).await.unwrap();
        }
        let right = ShardId::new(2);
        let halves = leader.split(b"m", right).await.unwrap();
        assert_eq!(halves.right().id(), right);
        let index = leader.core().unwrap().commit();
        // Every replica sows the new shard's first state as it applies the
        // split; each node plants it, as its store does, and starts it.
        for node in 1..=3 {
            cluster.applied(node, index).await;
            let layout = cluster.layout(node);
            let seeds = layout.seeds().unwrap();
            assert_eq!(
                seeds,
                [(right, crate::layout::Seed::Encoded)],
                "n{node} sowed one seed"
            );
            let _planted = layout.plant_snapshot(right).unwrap();
            layout.discard(right).unwrap();
            let _started = cluster.start_of(node, right);
        }
        let leads = cluster.leader_of(right).await;
        let (_, applied) = leads.replicate(put("q")).await.unwrap();
        assert!(matches!(applied, Applied::Data(_)), "{applied:?}");
        let (_, misrouted) = leads.replicate(put("b")).await.unwrap();
        assert!(matches!(misrouted, Applied::Misrouted(_)), "{misrouted:?}");
        assert_eq!(
            keys(&leads)
                .into_iter()
                .map(|(key, _)| key)
                .collect::<Vec<_>>(),
            [b"p".to_vec(), b"q".to_vec(), b"z".to_vec()],
            "the right half, and what it took since"
        );
        assert_eq!(keys(&leader).len(), 2, "the left half kept the rest");
        assert_eq!(leader.shard_id(), SHARD);
        assert_eq!(leads.shard_id(), right);
        // Whoever asks a machine for its nursery is given the same one.
        leader.machine.nursery().stand(right);
        let stands = leader.machine.nursery().sprout(right);
        assert_eq!(stands, oleaph_cft::Sprout::Stands);
        // A split that does not apply leaves no replica here to stand.
        let unsplit = ShardId::new(3);
        let refused = leader.split(b"x", unsplit).await;
        assert!(
            matches!(refused, Err(Error::Misrouted { .. })),
            "{refused:?}"
        );
        let sprout = leader.machine.nursery().sprout(unsplit);
        assert_eq!(sprout, oleaph_cft::Sprout::Votes);
    });
}

/// A prepare of a transaction on this one shard, read at `at`, that
/// locks `key`.
fn prepare(at: oleaph_storage::Version, key: &str) -> Command {
    let mut draft = Draft::new(at);
    draft.put(key, "locked");
    let primary = Primary::new(SpaceId::DEFAULT, key);
    let deadline = Deadline::from_millis(1 << 62);
    let part = draft.into_part(SpaceId::DEFAULT);
    Command::Prepare(Prepare::alone(TxnId::new(1), primary, deadline, part).unwrap())
}

/// A power loss takes no step that another shard goes by, except that a
/// shard was told of a commit, which it asks for again.
#[test]
fn what_another_shard_goes_by_binds() {
    let at = Deadline::from_millis(7);
    let decide = |decision| {
        let primary = Primary::new(SpaceId::DEFAULT, "k");
        Command::Decide(Decide::new(TxnId::new(1), primary, at, decision))
    };
    let binding = [
        prepare(oleaph_storage::Version::ZERO, "k"),
        decide(Decision::Abort),
        Command::Collect(Collect::Fence(at)),
        Command::Collect(Collect::Forget(at)),
        Command::Tick,
    ];
    for step in binding {
        assert!(matches!(Effect::of(&step), Effect::Binds), "{step:?}");
    }
    for step in [decide(Decision::Committed(at)), put("k")] {
        assert!(matches!(Effect::of(&step), Effect::Writes), "{step:?}");
    }
}

/// Polls `future` once: what it gives, if it is ready.
async fn once<F: Future>(future: Pin<&mut F>) -> Option<F::Output> {
    let mut future = Some(future);
    std::future::poll_fn(|cx| {
        let polled = future.take().unwrap().poll(cx);
        Poll::Ready(match polled {
            Poll::Ready(output) => Some(output),
            Poll::Pending => None,
        })
    })
    .await
}

#[test]
fn a_leader_kept_so_answers_a_write_it_alone_holds() {
    SimRuntime::with_seed(11).block_on(async {
        let cluster = Cluster::founded(&[1, 2, 3]);
        for node in 1..=3 {
            let _started = cluster.start(node);
        }
        let leader = cluster.leader().await;
        let _first = leader.replicate(put("k")).await.unwrap();
        leader.set_flush(Flush::Leader(Duration::from_secs(3600)));
        let alone = leader.id().get();
        for node in (1..=3).filter(|&node| node != alone) {
            cluster.stop(node, Stop::AsACrash);
        }
        let mut write = pin!(leader.write(WriteBatch::new().put("a", "1")));
        let Some(Ok(index)) = once(write.as_mut()).await else {
            panic!("not answered at once");
        };
        assert!(
            leader.core().unwrap().commit().get() < index,
            "answered before a quorum held it"
        );
        let outside = leader.write(WriteBatch::new().put("b", "2"));
        let mut outside = pin!(outside);
        assert!(
            matches!(once(outside.as_mut()).await, Some(Ok(_))),
            "and the next"
        );
    });
}

#[test]
fn what_a_replica_made_firm_is_on_its_disk() {
    SimRuntime::with_seed(14).block_on(async {
        let cluster = Cluster::founded(&[1]);
        let _started = cluster.start(1);
        let leader = cluster.leader().await;
        leader.set_flush(Flush::Every(Duration::from_secs(3600)));
        let on_disk = || {
            let core = leader.core().unwrap();
            core.durable() >= core.commit()
        };
        let _written = leader.replicate(put("a")).await.unwrap();
        assert!(!on_disk(), "it is synced in an hour");
        leader.firm().await.unwrap();
        assert!(on_disk());
        let commit = || leader.core().unwrap().commit();
        let at = commit();
        leader.firm().await.unwrap();
        assert_eq!(commit(), at, "it is still");
        let _another = leader.replicate(put("b")).await.unwrap();
        leader.firm().await.unwrap();
        assert!(on_disk(), "and what came since");

        // What delivers a message is, as another shard forgets it then.
        let call = Call::app(
            "shop".parse().unwrap(),
            b"take".to_vec(),
            Vec::new(),
            Vec::new(),
        );
        let _plain = leader.replicate(Command::Call(call.clone())).await;
        assert!(!on_disk(), "nobody else goes by it");
        let daemon: DaemonName = "bot".parse().unwrap();
        let turn = DaemonCall::new(daemon.clone(), DaemonTurn::new(1, 1, 1), [0; 32]);
        let served = call.from_daemon(daemon, Some(turn));
        let _served = leader.replicate(Command::Call(served)).await;
        assert!(on_disk(), "the daemon goes by the answer");
    });
}

#[test]
fn a_leader_kept_so_waits_for_a_prepare_under_way_before_it_answers_a_write() {
    SimRuntime::with_seed(12).block_on(async {
        let cluster = Cluster::founded(&[1, 2, 3]);
        for node in 1..=3 {
            let _started = cluster.start(node);
        }
        let leader = cluster.leader().await;
        let _first = leader.replicate(put("k")).await.unwrap();
        leader.set_flush(Flush::Leader(Duration::from_secs(3600)));
        let at = Replicated::read(&*leader, |state| KvStateOn::version(state.kv()))
            .await
            .unwrap();
        let alone = leader.id().get();
        for node in (1..=3).filter(|&node| node != alone) {
            cluster.stop(node, Stop::AsACrash);
        }
        let mut prepared = pin!(leader.replicate(prepare(at, "a")));
        assert!(
            once(prepared.as_mut()).await.is_none(),
            "the prepare waits for a quorum"
        );
        let mut write = pin!(leader.write(WriteBatch::new().put("a", "1")));
        assert!(
            once(write.as_mut()).await.is_none(),
            "the write may run into its lock: it waits to apply"
        );
        let mut other = pin!(leader.write(WriteBatch::new().put("b", "1")));
        assert!(
            once(other.as_mut()).await.is_none(),
            "so does any write checked before it applied"
        );
    });
}

#[test]
fn a_leader_kept_so_aborts_a_write_its_state_tells_runs_into_a_lock() {
    SimRuntime::with_seed(13).block_on(async {
        let cluster = Cluster::founded(&[1, 2, 3]);
        for node in 1..=3 {
            let _started = cluster.start(node);
        }
        let leader = cluster.leader().await;
        let at = Replicated::read(&*leader, |state| KvStateOn::version(state.kv()))
            .await
            .unwrap();
        let (_, prepared) = leader.replicate(prepare(at, "a")).await.unwrap();
        assert!(
            matches!(
                prepared,
                Applied::Data(oleaph_storage::Outcome::Prepared { .. })
            ),
            "{prepared:?}"
        );
        leader.set_flush(Flush::Leader(Duration::from_secs(3600)));
        let aborted = leader
            .write(WriteBatch::new().put("a", "1"))
            .await
            .unwrap_err();
        assert!(
            matches!(aborted, Error::Storage(_)),
            "the write applies and aborts: {aborted:?}"
        );
        let written = leader.write(WriteBatch::new().put("b", "1")).await;
        assert!(written.is_ok(), "a key it does not lock: {written:?}");
    });
}

#[test]
fn a_lone_voter_answers_a_write_without_waiting_for_its_clock() {
    SimRuntime::with_seed(21).block_on(async {
        let cluster = Cluster::founded(&[1]);
        let _started = cluster.start(1);
        let leader = cluster.leader().await;
        // Its journal is synced as the write is handed over, not at the
        // next pulse.
        let mut write = pin!(leader.replicate(put("a")));
        assert!(
            matches!(once(write.as_mut()).await, Some(Ok(_))),
            "answered at once"
        );
    });
}

//= docs/cluster.md#what-happened-to-the-nodes
//# A replica of a `cft` shard stops by itself when it cannot do what the
//# others do
#[test]
fn a_replica_whose_log_holds_what_it_cannot_read_says_what_broke_it() {
    SimRuntime::with_seed(22).block_on(async {
        let cluster = Cluster::founded(&[1]);
        let _started = cluster.start(1);
        let leader = cluster.leader().await;
        assert!(leader.replicate(put("a")).await.is_ok());
        assert_eq!(leader.broke(), None, "it runs");
        let _unanswered = leader.handle.propose(vec![0xff]);
        let mut broke = None;
        for _ in 0..100 {
            broke = leader.broke();
            if broke.is_some() {
                break;
            }
            SimRuntime::sleep(Duration::from_millis(10)).await;
        }
        let broke = broke.unwrap();
        assert!(broke.starts_with("the machine failed: "), "{broke}");
        assert!(
            leader.replicate(put("b")).await.is_err(),
            "it serves no more"
        );
    });
}

/// What a follower of `replica`'s changes is handed now.
fn followed(replica: &Replica<Test>) -> crate::Followed {
    replica.follow_changes(crate::Following::Keys, |_, followed| followed)
}

#[test]
fn a_replica_that_lost_nothing_applies_each_entry_for_the_first_time() {
    SimRuntime::with_seed(23).block_on(async {
        let cluster = Cluster::founded(&[1]);
        let _started = cluster.start(1);
        let leader = cluster.leader().await;
        let _written = leader.replicate(put("a")).await.unwrap();
        assert!(leader.first_applies(Index::new(1)));
        assert!(
            !leader.first_applies(Index::ZERO),
            "there is no entry there"
        );
    });
}

#[test]
fn a_follower_hears_of_each_key_written_until_it_stops() {
    SimRuntime::with_seed(22).block_on(async {
        let cluster = Cluster::founded(&[1]);
        let _started = cluster.start(1);
        let leader = cluster.leader().await;
        assert_eq!(followed(&leader), crate::Followed::Everything, "at first");
        let _written = leader.replicate(put("a")).await.unwrap();
        assert_eq!(
            followed(&leader),
            crate::Followed::Keys(vec![b"a".to_vec()]),
            "the key written since"
        );
        assert_eq!(
            followed(&leader),
            crate::Followed::Keys(Vec::new()),
            "nothing since"
        );
        leader.unfollow_changes(crate::Following::Keys);
        let _unheard = leader.replicate(put("b")).await.unwrap();
        assert_eq!(
            followed(&leader),
            crate::Followed::Everything,
            "once it stopped, it starts over"
        );
    });
}

#[test]
fn a_write_on_the_fast_path_is_appended_by_the_leader_and_recorded_by_the_others() {
    SimRuntime::with_seed(21).block_on(async {
        let cluster = Cluster::founded(&[1, 2, 3]);
        for node in 1..=3 {
            let _started = cluster.start(node);
        }
        let leader = cluster.leader().await;
        let _first = leader.replicate(put("k")).await.unwrap();
        // Whose records count, the leader can tell once they acknowledged its
        // log, which one of them may do after the write is committed.
        for node in 1..=3 {
            while leader.behind(id(node)).is_some_and(|behind| behind > 0) {
                SimRuntime::sleep(Duration::from_millis(10)).await;
            }
        }
        let term = leader.core().unwrap().term().get();
        let batch = WriteBatch::new().put("a", "1");
        let write = FastId::new(7, 1);
        let Ok(Accepted::Appended {
            term: appended,
            index,
            witnesses,
            needed,
        }) = FastPath::accept(
            &*leader,
            write,
            GivenUp::default(),
            batch.clone(),
            Wait::Appended,
        )
        .await
        else {
            panic!("the leader appends it");
        };
        assert_eq!(appended, term, "in its term");
        let others: Vec<u64> = (1..=3).filter(|&node| node != leader.id().get()).collect();
        assert_eq!(
            witnesses.keys().copied().collect::<Vec<_>>(),
            others.iter().map(|&node| id(node)).collect::<Vec<_>>(),
            "among the others"
        );
        assert_eq!(needed, 2, "both of them");
        for &node in &others {
            let witnessed = FastPath::witness(&*cluster.replica(node), write, batch.clone()).await;
            assert!(
                matches!(
                    witnessed,
                    Ok(Witnessed::Recorded { term: at, incarnation })
                        if at == term && witnesses.get(&id(node)) == Some(&incarnation)
                ),
                "n{node} records it in the leader's term, as the leader knows it: {witnessed:?}"
            );
        }
        let led = FastPath::witness(&*leader, FastId::new(7, 2), batch.clone()).await;
        assert!(
            matches!(led, Ok(Witnessed::Declined)),
            "the leader witnesses nothing: {led:?}"
        );
        let refused = FastPath::accept(
            &*cluster.replica(others[0]),
            write,
            GivenUp::default(),
            batch,
            Wait::Appended,
        )
        .await;
        assert!(
            matches!(refused, Err(oleaph_consensus::Error::NotLeader { .. })),
            "a follower appends nothing: {refused:?}"
        );
        for node in 1..=3 {
            cluster.applied(node, Index::new(index)).await;
            assert!(
                keys(&cluster.replica(node)).contains(&(b"a".to_vec(), b"1".to_vec())),
                "n{node} applied it"
            );
        }
        let version = Replicated::read(&*leader, |state| KvStateOn::version(state.kv()))
            .await
            .unwrap();
        let again = WriteBatch::new().put("a", "2");
        let settled =
            FastPath::accept(&*leader, write, GivenUp::default(), again, Wait::Applied).await;
        assert!(
            matches!(
                settled,
                Ok(Accepted::Applied(oleaph_storage::Outcome::Committed(at))) if at == version
            ),
            "asked again, it waits until it applied it, which it did once: {settled:?}"
        );
        assert!(
            keys(&leader).contains(&(b"a".to_vec(), b"1".to_vec())),
            "as it was"
        );
    });
}

#[test]
fn a_write_of_nothing_withholds_the_writes_given_up_on() {
    SimRuntime::with_seed(23).block_on(async {
        let cluster = Cluster::founded(&[1, 2, 3]);
        for node in 1..=3 {
            let _started = cluster.start(node);
        }
        let leader = cluster.leader().await;
        let _first = leader.replicate(put("k")).await.unwrap();
        // What a gateway sends before a write that goes another way.
        let given_up = std::iter::once(5).collect::<GivenUp>();
        let nothing = FastPath::accept(
            &*leader,
            FastId::new(9, 6),
            given_up,
            WriteBatch::new(),
            Wait::Applied,
        )
        .await;
        assert!(
            matches!(
                nothing,
                Ok(Accepted::Applied(oleaph_storage::Outcome::Committed(_)))
            ),
            "it applies, changing nothing: {nothing:?}"
        );
        let late = FastPath::accept(
            &*leader,
            FastId::new(9, 5),
            GivenUp::default(),
            WriteBatch::new().put("b", "1"),
            Wait::Applied,
        )
        .await;
        assert!(
            matches!(
                late,
                Ok(Accepted::Applied(oleaph_storage::Outcome::Aborted(
                    oleaph_storage::Abort::Withheld
                )))
            ),
            "the write given up on never applies: {late:?}"
        );
        assert!(
            !keys(&leader).iter().any(|(key, _)| key == b"b"),
            "nothing of it"
        );
    });
}

#[test]
fn a_witness_declines_a_write_that_clashes_or_expires() {
    SimRuntime::with_seed(22).block_on(async {
        let cluster = Cluster::founded(&[1, 2, 3]);
        for node in 1..=3 {
            let _started = cluster.start(node);
        }
        let leader = cluster.leader().await;
        let _first = leader.replicate(put("k")).await.unwrap();
        let follower = (1..=3).find(|&node| node != leader.id().get()).unwrap();
        let witness = cluster.replica(follower);
        let batch = WriteBatch::new().put("a", "1");
        let first = FastPath::witness(&*witness, FastId::new(7, 1), batch.clone()).await;
        assert!(matches!(first, Ok(Witnessed::Recorded { .. })), "{first:?}");
        let clash = FastPath::witness(&*witness, FastId::new(8, 1), batch).await;
        assert!(
            matches!(clash, Ok(Witnessed::Declined)),
            "it holds another write of the key: {clash:?}"
        );
        let expiring = WriteBatch::new().put_for(
            "b",
            "1",
            oleaph_storage::Lifetime::Until(Deadline::from_millis(1 << 62)),
        );
        let expires = FastPath::witness(&*witness, FastId::new(9, 1), expiring).await;
        assert!(
            matches!(expires, Ok(Witnessed::Declined)),
            "a value that expires goes the slow way: {expires:?}"
        );
    });
}

#[test]
fn a_leader_answers_a_write_on_the_fast_path_that_runs_into_a_lock_once_it_applied() {
    SimRuntime::with_seed(23).block_on(async {
        let cluster = Cluster::founded(&[1, 2, 3]);
        for node in 1..=3 {
            let _started = cluster.start(node);
        }
        let leader = cluster.leader().await;
        let at = Replicated::read(&*leader, |state| KvStateOn::version(state.kv()))
            .await
            .unwrap();
        let _prepared = leader.replicate(prepare(at, "a")).await.unwrap();
        let locked = WriteBatch::new().put("a", "1");
        let applied = FastPath::accept(
            &*leader,
            FastId::new(7, 1),
            GivenUp::default(),
            locked,
            Wait::Appended,
        )
        .await;
        assert!(
            matches!(
                applied,
                Ok(Accepted::Applied(oleaph_storage::Outcome::Aborted(_)))
            ),
            "it applies and aborts: {applied:?}"
        );
    });
}

#[test]
fn a_leader_that_heard_from_too_few_orders_a_write_on_the_fast_path_once() {
    SimRuntime::with_seed(24).block_on(async {
        let cluster = Cluster::founded(&[1, 2, 3]);
        for node in [1, 2] {
            let _started = cluster.start(node);
        }
        let leader = cluster.leader().await;
        let (before, _) = leader.replicate(put("k")).await.unwrap();
        let applied = FastPath::accept(
            &*leader,
            FastId::new(7, 1),
            GivenUp::default(),
            WriteBatch::new().put("a", "1"),
            Wait::Appended,
        )
        .await;
        assert!(
            matches!(
                applied,
                Ok(Accepted::Applied(oleaph_storage::Outcome::Committed(_)))
            ),
            "without n3 it can name no witnesses, and answers once it applied: {applied:?}"
        );
        let (after, _) = leader.replicate(put("k")).await.unwrap();
        assert_eq!(after.get() - before.get(), 2, "the log holds it once");
    });
}

/// A shard's first state, which is a seed whose log starts at index 1, and
/// the journal of the replica that was planted with it.
struct Sprout {
    _root: tempfile::TempDir,
    home: Home,
    machine: ShardMachine,
}

/// The incarnation a journal that holds no other begins in.
const BIRTH: Incarnation = Incarnation::new(50);

impl Sprout {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let layout = Layout::open(root.path()).unwrap();
        let members = Members::new([id(1)].into(), [].into());
        let held = Held::founding(
            Course::first(Release::OURS),
            Index::new(1),
            members,
            BTreeMap::new(),
        );
        layout.sow_state(SHARD, &held, &empty(SHARD)).unwrap();
        let _planted = layout.plant_snapshot(SHARD).unwrap();
        let home = layout.home(SHARD);
        let machine = ShardMachine::open(Self::ground(&home), SHARD).unwrap();
        Self {
            _root: root,
            home,
            machine,
        }
    }

    fn ground(home: &Home) -> Ground {
        Ground::new(
            home.clone(),
            Nursery::driven(Drive::Runtime),
            Heralds::default(),
        )
    }

    fn journal(&self) -> (Journal, Recovered) {
        oleaph_cft::recover_journal(self.home.log(), oleaph_wal::Options::default(), BIRTH).unwrap()
    }

    /// What the replica opens its log on when its journal holds `records`.
    fn opened(&self, records: &[Record<'_>]) -> (Recovered, Planted) {
        let (mut journal, _) = self.journal();
        journal.write(records.iter().copied()).unwrap();
        journal.sync().unwrap();
        drop(journal);
        let ((after, recovered), planted) =
            founded(self.journal(), &self.machine, &self.home, |_, _| false).unwrap();
        drop(after);
        assert_eq!(self.journal().1, recovered, "it is in the journal");
        assert!(!self.home.is_sown(), "its log names the seed");
        (recovered, planted)
    }
}

#[test]
fn a_journal_starts_after_the_seed_only_while_it_holds_no_log() {
    let (new, first) = Sprout::new().opened(&[]);
    assert_eq!(new.base.last().index(), Index::new(1), "after the seed");
    let founding = Hard::default()
        .kept(Keeping::Synced, Recall::Founding)
        .incarnated(BIRTH);
    assert_eq!(new.hard, founding, "it founds the shard");
    assert_eq!(first, Planted::Now);

    let voted = founding.kept(Keeping::Synced, Recall::Empty);
    let voted = Hard::new(Term::new(3), Some(Ballot::new(id(2), Incarnation::new(0))))
        .kept(voted.keeping(), voted.recall())
        .incarnated(BIRTH);
    let (early, again) = Sprout::new().opened(&[Record::Hard(voted)]);
    assert_eq!(early.base, new.base, "after the seed, too");
    assert_eq!(
        early.hard,
        voted.kept(Keeping::Synced, Recall::Founding),
        "its vote stands"
    );
    assert_eq!(again, Planted::Before, "it may have heard a leader");

    let later = Base::new(Position::new(Index::new(9), Term::new(3)), None);
    let (older, planted) = Sprout::new().opened(&[Record::Restart {
        hard: voted,
        base: &later,
        entries: &[],
        testimony: &[],
    }]);
    assert_eq!(older.base, later, "its log goes on where it was");
    assert_eq!(planted, Planted::Before);
}

#[test]
fn a_replica_whose_log_is_gone_beside_its_first_state_founds_nothing_again() {
    let sprout = Sprout::new();
    let (_, first) = sprout.opened(&[]);
    assert_eq!(first, Planted::Now);
    std::fs::remove_dir_all(sprout.home.log()).unwrap();
    let (again, planted) = sprout.opened(&[]);
    assert_eq!(again.hard.recall(), Recall::Lost, "it may have held more");
    assert_eq!(planted, Planted::Before);
}

/// A state that applied the change at 2 and the entry at 4, in term 2,
/// beside a log that holds up to 1 and `more` entries of `term`: the log
/// before and after.
fn caught_up((more, term): (usize, u64)) -> (Recovered, Recovered) {
    let sprout = Sprout::new();
    let (_, _planted) = sprout.opened(&[]);
    let mut machine = sprout.machine.clone();
    machine.enter(Term::new(2));
    machine.change(Index::new(2), &voters([1, 2]));
    machine.withhold(Index::new(4), FastId::new(1, 1));
    let (mut journal, mut before) = sprout.journal();
    before.entries = vec![Entry::new(Term::new(term), Payload::Blank); more];
    journal.rewrite(&before).unwrap();
    let mut after = before.clone();
    catch_up((&mut journal, &mut after), &sprout.machine).unwrap();
    drop(journal);
    assert_eq!(sprout.journal().1, after, "it is in the journal");
    (before, after)
}

fn voters<const N: usize>(ids: [u64; N]) -> Members {
    Members::new(ids.map(id).into(), BTreeSet::new())
}

#[test]
fn a_log_that_lacks_what_its_state_holds_goes_on_after_that() {
    let last = Position::new(Index::new(4), Term::new(2));
    let base = Base::new(last, Some((Index::new(2), voters([1, 2]))));
    // In term 1, others than those it applied, which its disk still held.
    for lacks in [(0, 2), (2, 2), (3, 1), (5, 1)] {
        let (before, after) = caught_up(lacks);
        assert_eq!(after.base, base, "the state stands for it");
        assert_eq!(after.entries, [], "all of it");
        let given_up = before.hard.gave_up(before.ending());
        assert_eq!(after.hard, given_up, "it votes as if it held that log");
        assert_eq!(after.hard.ended(), before.ending());
    }
    for holds in [(3, 2), (5, 2)] {
        let (before, after) = caught_up(holds);
        assert_eq!(after, before, "its log holds all of the state");
    }
}

/// A journal whose disk lost a record that it had synced.
fn damaged() -> Recovered {
    let dir = tempfile::tempdir().unwrap();
    let open = || {
        let options = oleaph_wal::Options::default();
        oleaph_cft::recover_journal(dir.path().to_path_buf(), options, BIRTH).unwrap()
    };
    let (mut journal, _) = open();
    let log = [Entry::new(
        Term::new(1),
        Payload::Command([7; 32].as_slice().into()),
    )];
    for _ in 0..3 {
        let restart = Record::Restart {
            hard: Hard::default(),
            base: &Base::default(),
            entries: &log,
            testimony: &[],
        };
        journal.write([restart]).unwrap();
        journal.sync().unwrap();
    }
    drop(journal);
    for file in std::fs::read_dir(dir.path()).unwrap() {
        let path = file.unwrap().path();
        let Ok(mut held) = std::fs::read(&path) else {
            continue;
        };
        if let Some(at) = held.windows(32).position(|part| part == [7; 32]) {
            held[at] ^= 1;
            std::fs::write(&path, held).unwrap();
        }
    }
    let (_, recovered) = open();
    assert!(recovered.damage.is_some(), "it was synced");
    recovered
}

#[test]
fn a_state_goes_with_a_log_that_holds_it_or_that_it_may_take_the_place_of() {
    let sprout = Sprout::new();
    let whole = sprout.journal().1;
    let mut torn = whole.clone();
    torn.damage = damaged().damage;
    let with = |of: &Recovered, (count, term): (usize, u64)| {
        let mut log = of.clone();
        log.entries = vec![Entry::new(Term::new(term), Payload::Blank); count];
        log
    };
    let goes = |me, log: &Recovered| goes_with(&sprout.machine, id(me), log);
    assert!(goes(1, &torn), "a first state, and no log yet");
    assert!(!goes(1, &with(&torn, (1, 5))), "a log without that state");

    let mut machine = sprout.machine.clone();
    machine.enter(Term::new(2));
    machine.change(Index::new(2), &voters([1, 2]));
    machine.withhold(Index::new(4), FastId::new(1, 1));
    assert!(goes(1, &with(&whole, (4, 2))), "the log holds it");
    assert!(goes(3, &with(&torn, (4, 2))), "whatever else it lost");
    assert!(goes(1, &with(&whole, (3, 2))), "it goes on after the state");
    assert!(
        !goes(3, &with(&whole, (3, 2))),
        "but not where the members left it out"
    );
    assert!(
        !goes(1, &with(&torn, (3, 2))),
        "nor where the shard may have lost it too"
    );
    assert!(!goes(1, &torn), "nor where nothing of the log is left");
    let mut later = whole;
    later.base = Base::new(Position::new(Index::new(9), Term::new(3)), None);
    assert!(!goes(1, &later), "the log's snapshot holds more");
}

#[test]
fn a_state_that_does_not_go_with_its_log_is_set_aside_with_it() {
    let sprout = Sprout::new();
    let mut journal = sprout.journal();
    let change = Some((Index::new(2), voters([1, 2])));
    journal.1.base = Base::new(Position::new(Index::new(9), Term::new(3)), change);
    let ground = Sprout::ground(&sprout.home);
    let (machine, unread) = opened(id(1), SHARD, &ground, &mut journal).unwrap();
    assert_eq!(unread, None, "it was read");
    assert_eq!(machine.base(), Base::default(), "nothing is applied");
    assert_eq!(journal.1.base, Base::default(), "nor in the log");
    assert_eq!(journal.1.hard.recall(), Recall::Lost);
}

#[test]
fn a_hold_at_what_a_state_applied_keeps_the_term_of_that() {
    let sprout = Sprout::new();
    let mut machine = sprout.machine;
    machine.enter(Term::new(2));
    machine.withhold(Index::new(4), FastId::new(1, 1));
    machine.enter(Term::new(3));
    let _held = machine.hold(Index::new(4)).unwrap();
    let last = |index, term| Position::new(Index::new(index), Term::new(term));
    assert_eq!(machine.base().last(), last(4, 2), "no entry came since");
    let _later = machine.hold(Index::new(5)).unwrap();
    assert_eq!(machine.base().last(), last(5, 3), "a blank did");
}
