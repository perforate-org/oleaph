//! A simulated cluster: nodes in temporary directories, a simulated
//! network, and what a test drives: writes, splits, crashes, restarts,
//! partitions, and nodes joining and leaving.

use oleaph_levels::{Course, Release};
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use oleaph_client::{
    Call, Ended, Reply, Request, Shards, Task, Transacted, Untold, Witnesses, answer, resolve,
    resolve_expired,
};
use oleaph_consensus::{Duty, Members, Replicated as _, Route, Transaction as _};
use oleaph_consensus::{FastId, GivenUp};
use oleaph_crypto::{KeyPurpose, NodeSecret, SigningKey, VoteSecret};
use oleaph_meta::{
    Assurance, Created, Durability, Keeping, MetaError, Placement, Registry, Reported, SpaceName,
    allocate,
};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_raft::{
    Compaction, Error, Member, NodeId, Peer, Progress, Recall, Replica, Role, Settings, Status,
    Store, Txn,
};
use oleaph_shard::{Halves, Shard, ShardId, ShardMap, ShardState, SpaceId};
use oleaph_storage::{
    Allowance, AnyMedium, AppName, Command, Deadline, Digest, Editions, Install, KvOp, KvStateOn,
    Lock, Restrata, Room, Spans, TxnId, WriteBatch,
};
use oleaph_wal::disk::power_loss;
use openraft_rt_sim::SimRuntime;
use parking_lot::Mutex;

use crate::Sim;
use crate::clock::now;
use crate::holdings::Holdings;
use crate::network::{Endpoint, Faults, Garbled, Network};

/// Why the simulation could not go on.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SimError {
    /// A replica failed in a way the simulation does not inject.
    #[error("replica {node}: {source}")]
    Replica {
        /// The replica.
        node: NodeId,
        /// What failed.
        source: Error,
    },
    /// The file system failed.
    #[error("simulation I/O failed: {0}")]
    Io(#[from] std::io::Error),
    /// A message did not decode: the encoding is broken.
    #[error(transparent)]
    Garbled(#[from] Garbled),
    /// The meta shard did not charter a committee's space.
    #[error("the meta shard did not charter the committee's space")]
    Uncharted,
    /// Replicas came to different states by the same log.
    #[error("the replicas of {shard} are not alike, as {node} finds")]
    Unlike {
        /// One that stopped as it was unlike the others, or that leads them.
        node: NodeId,
        /// Their shard.
        shard: ShardId,
    },
    /// The cluster did not settle in time.
    #[error("the cluster did not settle: {0:?}")]
    Unsettled(BTreeMap<ShardId, Vec<(NodeId, Status)>>),
}

/// The outcome of a client request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Outcome {
    /// A quorum holds the request durably and it applied.
    Acked,
    /// The request was never logged, or applied and changed nothing: no
    /// leader took it, it did not fit the shard, or a transaction across
    /// shards held a lock it needed.
    Rejected,
    /// The request may or may not take effect: it timed out, or its leader
    /// lost leadership after logging it.
    Unknown,
}

/// What a client asks a shard's leader to do.
#[derive(Debug, Clone)]
enum Op {
    Write(SpaceId, WriteBatch),
    Split { at: Vec<u8>, right: ShardId },
    AddLearner(ShardId, NodeId, Peer),
    Promote(ShardId, NodeId),
    Replace(ShardId, Moving),
    Remove(ShardId, NodeId),
}

/// The voter that leaves a shard, and the learner that votes in its place.
#[derive(Debug, Clone, Copy)]
struct Moving {
    gone: NodeId,
    by: NodeId,
}

/// Why an attempt did not settle a request.
#[derive(Debug, Clone, Copy)]
enum Retry {
    /// Try this node next, or the leader if there is none.
    To(Option<NodeId>),
    /// The shard split: look the shard up again.
    Reroute,
}

/// An error that may name the node to try instead.
trait Redirect {
    /// The leader to try, when the error names one.
    fn leader(&self) -> Option<NodeId>;
}

impl Redirect for Error {
    fn leader(&self) -> Option<NodeId> {
        let Self::NotLeader { leader } = self else {
            return None;
        };
        *leader
    }
}

impl Redirect for oleaph_consensus::Error {
    fn leader(&self) -> Option<NodeId> {
        self.redirect().flatten()
    }
}

impl Redirect for MetaError {
    fn leader(&self) -> Option<NodeId> {
        let Self::Consensus(error) = self else {
            return None;
        };
        error.leader()
    }
}

/// A replica that named the leader to try instead, if it knows one.
#[derive(Debug)]
struct Redirected(Option<NodeId>);

impl Redirect for Redirected {
    fn leader(&self) -> Option<NodeId> {
        self.0
    }
}

/// A store on the simulated network.
type SimStore = Store<Sim, Endpoint>;

/// A cluster of nodes on one simulated network. Every node holds a
/// replica of every shard, unless a join or a leave stopped half way.
#[derive(Debug)]
pub struct Cluster {
    root: tempfile::TempDir,
    settings: Settings,
    network: Network,
    /// The nodes in the cluster, and the nodes on their way in. A node
    /// that left is forgotten.
    members: BTreeMap<NodeId, Member>,
    /// The release that each node runs once it starts, if not this one.
    releases: BTreeMap<NodeId, Release>,
    /// The stores that are up. A crashed node keeps its directory.
    up: BTreeMap<NodeId, SimStore>,
    /// Where the client thinks each key of each space is.
    maps: Mutex<BTreeMap<SpaceId, ShardMap>>,
    /// How the client thinks each space is kept.
    assurances: Mutex<BTreeMap<SpaceId, Assurance>>,
    /// The version of each app the client installed, by its digest.
    installed: Mutex<BTreeMap<AppName, Digest>>,
    /// The replicas of each shard whose space takes writes on the
    /// fast path, as the client thinks.
    fast: Mutex<BTreeMap<ShardId, BTreeSet<NodeId>>>,
    /// The number of the last write the client sent on the fast path.
    fast_writes: Mutex<u64>,
    /// The writes on the fast path the client gave up on, which no write
    /// that applied since named.
    given_up: Mutex<BTreeSet<u64>>,
    /// The id of the last transaction across shards it coordinated.
    txns: Mutex<u128>,
    /// The shards it has yet to tell of transactions it committed.
    untold: Untold,
}

/// The most steps [`Cluster::restrata`] takes with one replica at a call.
const RESTRATA_STEPS: usize = 8;

/// How long a joining node may take to catch up before it gives up.
const CATCH_UP_TIMEOUT: Duration = Duration::from_secs(10);

/// How often a joining node checks whether it caught up.
const CATCH_UP_POLL: Duration = Duration::from_millis(100);

/// How long a client waits for a request.
const CLIENT_TIMEOUT: Duration = Duration::from_secs(3);

/// How long a node waits for something to tell a client that asked for it to
/// wait: well within [`CLIENT_TIMEOUT`].
const MOST_AWAIT: Duration = Duration::from_secs(1);

/// How many replicas a client tries before it gives up on a request.
/// With [`ROUTE_BACKOFF`] this spans a few elections and stays inside
/// [`CLIENT_TIMEOUT`].
const ROUTE_TRIES: u32 = 30;

/// How long a client waits before trying the next replica.
const ROUTE_BACKOFF: Duration = Duration::from_millis(50);

impl Cluster {
    /// Starts `size` nodes, numbered from 1, and founds the cluster with
    /// all of them as voters of its first shard. Network faults are drawn
    /// from `seed`.
    ///
    /// # Errors
    ///
    /// When a node cannot start.
    pub fn start(seed: u64, size: u64, faults: Faults) -> Result<Self, SimError> {
        // Snapshots and purges every few dozen entries, so that runs
        // exercise catching up from a snapshot, sent by its manifest and
        // the chunks a replica lacks.
        let settings = Settings::default().compacting(Compaction::every(40));
        let members = (1..=size)
            .map(|id| (NodeId::new(id), member(NodeId::new(id))))
            .collect();
        let mut cluster = Self {
            root: tempfile::tempdir()?,
            settings,
            network: Network::new(seed, faults),
            members,
            releases: BTreeMap::new(),
            up: BTreeMap::new(),
            maps: Mutex::new(BTreeMap::from([(SpaceId::DEFAULT, ShardMap::new())])),
            assurances: Mutex::new(BTreeMap::from([(SpaceId::DEFAULT, Assurance::Cft)])),
            installed: Mutex::default(),
            fast: Mutex::new(BTreeMap::new()),
            fast_writes: Mutex::new(0),
            given_up: Mutex::new(BTreeSet::new()),
            txns: Mutex::new(0),
            untold: Untold::new(apart),
        };
        for id in cluster.ids() {
            cluster.restart(id)?;
        }
        // Every other node keeps the first shard's keys in pages, and so
        // the shards it splits into, so that replicas in memory and in
        // pages apply the same entries side by side.
        for (id, store) in &cluster.up {
            if id.get() % 2 == 1 {
                store
                    .keep_in_pages(ShardId::FIRST)
                    .map_err(|source| SimError::Replica { node: *id, source })?;
            }
        }
        let voters: Vec<(NodeId, Peer)> = cluster
            .members
            .iter()
            .map(|(id, member)| (*id, peer(member)))
            .collect();
        if let Some((id, first)) = cluster.up.iter().next() {
            first
                .found(voters)
                .map_err(|source| SimError::Replica { node: *id, source })?;
        }
        Ok(cluster)
    }

    /// Makes the network between the nodes, and between the client and
    /// them, as unreliable as `faults` says from now on.
    pub fn set_faults(&self, faults: Faults) {
        self.network.set_faults(faults);
    }

    /// Every node, up or down.
    #[must_use]
    pub fn ids(&self) -> Vec<NodeId> {
        self.members.keys().copied().collect()
    }

    /// The nodes that are up.
    #[must_use]
    pub fn up(&self) -> Vec<NodeId> {
        self.up.keys().copied().collect()
    }

    /// The nodes that are down.
    #[must_use]
    pub fn down(&self) -> Vec<NodeId> {
        self.members
            .keys()
            .filter(|id| !self.up.contains_key(id))
            .copied()
            .collect()
    }

    /// The shards of every space as the client last saw them, by
    /// space and then by key.
    #[must_use]
    pub fn shards(&self) -> Vec<Shard> {
        let maps = self.maps.lock();
        maps.values().flat_map(ShardMap::iter).cloned().collect()
    }

    /// Stops `id`: it answers nothing until it is restarted, and comes back
    /// from its directory.
    ///
    /// Writes that reached the file system but were not synced survive:
    /// [`Cluster::lose_power`] throws those away. The WAL's recovery tests
    /// cover torn and damaged tails.
    ///
    /// # Errors
    ///
    /// When the node fails to stop.
    pub fn crash(&mut self, id: NodeId) -> Result<(), SimError> {
        self.network.disconnect(id);
        if let Some(store) = self.up.remove(&id) {
            store
                .crash()
                .map_err(|source| SimError::Replica { node: id, source })?;
        }
        Ok(())
    }

    /// Cuts `id`'s power: it stops as [`Cluster::crash`] stops it, and
    /// its directory then loses what was not durable yet, as after a
    /// power loss: writes not synced, and files created, renamed or
    /// removed in a directory not synced since.
    ///
    /// # Errors
    ///
    /// When the node fails to stop, or its files cannot be put back.
    pub fn lose_power(&mut self, id: NodeId) -> Result<(), SimError> {
        self.crash(id)?;
        power_loss::lose(&self.dir(id))?;
        Ok(())
    }

    /// Has `id` run `release` from when it starts the next time.
    pub fn give(&mut self, id: NodeId, release: Release) {
        let _before = self.releases.insert(id, release);
    }

    /// Has every shard of crash fault tolerant spaces take `course`: those
    /// that did, as far as their leaders answered.
    pub async fn head(&self, course: Course) -> BTreeSet<ShardId> {
        let mut taken = BTreeSet::new();
        for shard in self.groups() {
            let take = move |replica: Arc<Replica<Sim>>| async move {
                replica.take_course(course).await?;
                Ok::<_, Error>(replica.course())
            };
            if self.on_leader(shard, take).await == Some(course) {
                let _new: bool = taken.insert(shard);
            }
        }
        taken
    }

    /// The course that the disk of `id` holds each of its shards on. Each
    /// replica begins to write an image of its state, if it can.
    #[must_use]
    pub fn imaged(&self, id: NodeId) -> BTreeMap<ShardId, Option<Course>> {
        let replicas = self.up.get(&id).into_iter().flat_map(Store::replicas);
        let held = replicas.map(|replica| {
            replica.compact();
            let footing = replica.footing();
            (replica.shard_id(), footing.map(|footing| footing.course()))
        });
        held.collect()
    }

    /// Starts `id` again from its directory. Starting a node that is up
    /// does nothing.
    ///
    /// # Errors
    ///
    /// When the node cannot recover.
    pub fn restart(&mut self, id: NodeId) -> Result<(), SimError> {
        let Some(member) = self.members.get(&id).cloned() else {
            return Ok(());
        };
        if self.up.contains_key(&id) {
            return Ok(());
        }
        let endpoint = Endpoint::new(id, self.network.clone());
        power_loss::watch(&self.dir(id))?;
        let release = self.releases.get(&id).copied().unwrap_or(Release::OURS);
        let store = Store::open(
            member,
            &self.dir(id),
            self.settings.releasing(release),
            endpoint,
        )
        .map_err(|source| SimError::Replica { node: id, source })?;
        self.network.connect(id, store.inbox());
        drop(self.up.insert(id, store));
        Ok(())
    }

    /// Cuts `id` off from every other node.
    pub fn isolate(&self, id: NodeId) {
        self.network.isolate(id, self.ids());
    }

    /// Restores every link.
    pub fn heal(&self) {
        self.network.heal();
    }

    /// Writes `batch` through whichever replica leads the shard of its
    /// first key, following leader hints and splits. Gives up after three
    /// seconds of simulated time. A batch whose keys lie in different
    /// shards is rejected.
    pub async fn write(&self, batch: WriteBatch) -> Outcome {
        self.write_in(SpaceId::DEFAULT, batch).await
    }

    /// Writes `batch`, whose keys are keys of `space`, as
    /// [`Cluster::write`] does.
    pub async fn write_in(&self, space: SpaceId, batch: WriteBatch) -> Outcome {
        self.submit(Op::Write(space, batch)).await
    }

    /// Makes a crash fault tolerant space called `name` on the meta
    /// shard's voters, as a node's console does: the meta shard records
    /// it and its first shard, and the meta shard's leader starts that
    /// shard. The shard, or `None` when the name is taken or a step failed.
    pub async fn create_space(&self, name: &SpaceName) -> Option<Shard> {
        let leader = self.leader_of(ShardId::META)?;
        let members = self.leader_replica(ShardId::META)?.members();
        let voters: BTreeMap<NodeId, Peer> = members
            .peers()
            .filter(|(id, _)| members.votes(*id))
            .map(|(id, peer)| (id, peer.clone()))
            .collect();
        let replicas = voters.keys().copied().collect();
        let created = self
            .on_leader(ShardId::META, |meta| {
                let replicas = &replicas;
                async move { oleaph_meta::create(&meta, name, replicas, 0).await }
            })
            .await?;
        let Created::Founded(shard) = created else {
            return None;
        };
        let store = self.up.get(&leader)?;
        store
            .found_shard(shard.clone(), voters, Course::first(Release::OURS))
            .ok()?;
        self.adopt().await;
        Some(shard)
    }

    /// Records the Byzantine fault tolerant space `name`, with id
    /// `space` and its one shard `shard` decided by the meta shard's
    /// voters, as a charter's member does. What the meta shard made of
    /// it, or `None` when no leader answered.
    pub async fn charter_space(
        &self,
        name: &SpaceName,
        space: SpaceId,
        shard: ShardId,
    ) -> Option<Created> {
        let members = self.leader_replica(ShardId::META)?.members();
        let voters: BTreeSet<NodeId> = members
            .peers()
            .map(|(id, _)| id)
            .filter(|id| members.votes(*id))
            .collect();
        let created = self
            .on_leader(ShardId::META, |meta| {
                let voters = &voters;
                async move { oleaph_meta::charter(&meta, name, space, shard, voters).await }
            })
            .await?;
        self.adopt().await;
        Some(created)
    }

    /// Has the replicas of the space called `name` keep its writes as
    /// `durability` says, as a node's console does. What the meta shard
    /// made of it, or `None` when no leader answered.
    pub async fn keep(&self, name: &SpaceName, durability: Durability) -> Option<Keeping> {
        self.on_leader(ShardId::META, |meta| async move {
            oleaph_meta::keep(&meta, name, durability).await
        })
        .await
    }

    /// Writes `batch` through `id` alone, without following leader hints.
    /// Gives up after three seconds of simulated time.
    pub async fn write_to(&self, id: NodeId, batch: WriteBatch) -> Outcome {
        self.submit_to(id, Op::Write(SpaceId::DEFAULT, batch)).await
    }

    /// Splits the shard that holds `at`, so that the keys from `at` on
    /// move to a new shard, whose id the meta shard allocates. `Rejected`
    /// when `at` is where a shard starts, or no id could be had; an id
    /// allocated for a split that then fails is not handed out again.
    pub async fn split(&self, at: &[u8]) -> Outcome {
        let Some(right) = self
            .on_leader(ShardId::META, |meta| async move { allocate(&meta).await })
            .await
        else {
            return Outcome::Rejected;
        };
        self.submit(Op::Split {
            at: at.to_vec(),
            right,
        })
        .await
    }

    /// Brings a new node into every shard the way an operator would:
    /// [`Cluster::add_learner`], then [`Cluster::promote`] until the
    /// learner caught up, shard by shard.
    ///
    /// `Acked` means it votes in every shard. Otherwise it may stay a
    /// learner, or not be in a membership at all; [`Cluster::settle`]
    /// sorts that out.
    ///
    /// # Errors
    ///
    /// When the new node cannot start.
    pub async fn join(&mut self, id: NodeId) -> Result<Outcome, SimError> {
        match self.add_learner(id).await? {
            Outcome::Acked => {}
            other @ (Outcome::Rejected | Outcome::Unknown) => return Ok(other),
        }
        let promoted = SimRuntime::timeout(CATCH_UP_TIMEOUT, async {
            loop {
                match self.promote(id).await {
                    Outcome::Rejected => SimRuntime::sleep(CATCH_UP_POLL).await,
                    other @ (Outcome::Acked | Outcome::Unknown) => return other,
                }
            }
        });
        Ok(promoted.await.unwrap_or(Outcome::Rejected))
    }

    /// Starts the new node `id`, empty, and has the leader of every shard
    /// add it as a learner.
    ///
    /// # Errors
    ///
    /// When the new node cannot start.
    pub async fn add_learner(&mut self, id: NodeId) -> Result<Outcome, SimError> {
        self.add_node(id)?;
        let peer = peer(&member(id));
        Ok(self
            .every_shard(|shard| Op::AddLearner(shard, id, peer.clone()))
            .await)
    }

    /// Starts the new node `id`, empty and in no shard, for replicas to
    /// move to. [`Cluster::settle`] forgets it if none did.
    ///
    /// # Errors
    ///
    /// When the new node cannot start.
    pub fn add_node(&mut self, id: NodeId) -> Result<(), SimError> {
        let _: Option<Member> = self.members.insert(id, member(id));
        self.restart(id)
    }

    /// Asks the leader of every shard to make the learner `id` a voter.
    /// `Rejected` while the learner has not caught up somewhere.
    pub async fn promote(&self, id: NodeId) -> Outcome {
        self.every_shard(|shard| Op::Promote(shard, id)).await
    }

    /// Moves the replica of `shard` on `from` to `to`, a node already in
    /// the cluster, the way the nodes themselves do: `to` joins the shard as
    /// a learner, and votes in place of `from` once it caught up, in one
    /// change. `from`'s replica stays behind until it hears that it was left
    /// out ([`Cluster::inquire`]). `Rejected` when `to` is in the shard's
    /// membership already, or the shard has no leader.
    pub async fn move_replica(&self, shard: ShardId, from: NodeId, to: NodeId) -> Outcome {
        let held = self
            .leader_replica(shard)
            .map(|leader| leader.members().peer(to).is_some());
        if held != Some(false) {
            return Outcome::Rejected;
        }
        let added = self
            .submit(Op::AddLearner(shard, to, peer(&member(to))))
            .await;
        if added != Outcome::Acked {
            return added;
        }
        let replace = Op::Replace(shard, Moving { gone: from, by: to });
        let replaced = SimRuntime::timeout(CATCH_UP_TIMEOUT, async {
            loop {
                match self.submit(replace.clone()).await {
                    Outcome::Rejected => SimRuntime::sleep(CATCH_UP_POLL).await,
                    other @ (Outcome::Acked | Outcome::Unknown) => return other,
                }
            }
        });
        replaced.await.unwrap_or(Outcome::Rejected)
    }

    /// Has every replica that is up ask whether its shard left it out, as a
    /// node does for those it suspects: one that was drops its state, and
    /// the others go on.
    pub fn inquire(&self) {
        let peers = self.members.keys().map(|id| (*id, peer(&member(*id))));
        let peers: Vec<(NodeId, Peer)> = peers.collect();
        for replica in self.up.values().flat_map(Store::replicas) {
            replica.inquire(peers.clone());
        }
    }

    /// The nodes up whose replica of `shard` holds a state, members of the
    /// shard or not.
    #[must_use]
    pub fn keepers_of(&self, shard: ShardId) -> BTreeSet<NodeId> {
        let held = self
            .replicas(shard)
            .filter(|(_, replica)| replica.is_initialized());
        held.map(|(id, _)| id).collect()
    }

    /// Takes `id` out of every shard that holds it, the meta shard among
    /// them. Once every leader acknowledges the change, `id` is shut down
    /// and forgotten.
    ///
    /// # Errors
    ///
    /// When the removed node fails to stop.
    pub async fn leave(&mut self, id: NodeId) -> Result<Outcome, SimError> {
        let outcome = self.holding(id, |shard| Op::Remove(shard, id)).await;
        self.left(id, outcome)
    }

    /// Takes `id` out of the first shard through `via` alone, without
    /// following leader hints, as [`Cluster::leave`] does.
    ///
    /// # Errors
    ///
    /// When the removed node fails to stop.
    pub async fn leave_via(&mut self, via: NodeId, id: NodeId) -> Result<Outcome, SimError> {
        let outcome = self.submit_to(via, Op::Remove(ShardId::FIRST, id)).await;
        self.left(id, outcome)
    }

    fn left(&mut self, id: NodeId, outcome: Outcome) -> Result<Outcome, SimError> {
        if outcome == Outcome::Acked {
            self.forget(id)?;
        }
        Ok(outcome)
    }

    /// The voters of the first shard, as its leader knows them, if it has
    /// a leader.
    #[must_use]
    pub fn voters(&self) -> Option<Vec<NodeId>> {
        self.voters_of(ShardId::FIRST)
    }

    /// The voters of `shard`, as [`Cluster::voters`] finds them.
    #[must_use]
    pub fn voters_of(&self, shard: ShardId) -> Option<Vec<NodeId>> {
        let leader = self.leader_replica(shard)?;
        let members = leader.members();
        Some(
            members
                .peers()
                .map(|(id, _)| id)
                .filter(|id| members.votes(*id))
                .collect(),
        )
    }

    /// Where a learner stands in the first shard, as its leader sees it.
    #[must_use]
    pub fn progress(&self, id: NodeId) -> Option<Progress> {
        Some(self.leader_replica(ShardId::FIRST)?.progress(id))
    }

    /// Reads the first shard through its leader with `read`,
    /// linearizably; `None` when no leader answers in time.
    pub async fn read<R: Send>(
        &self,
        read: impl FnOnce(&KvStateOn<AnyMedium>) -> R + Send,
    ) -> Option<R> {
        self.read_in(ShardId::FIRST, read).await
    }

    /// Reads `shard` through its leader with `read`, as [`Cluster::read`]
    /// does the first shard.
    pub async fn read_in<R: Send>(
        &self,
        shard: ShardId,
        read: impl FnOnce(&KvStateOn<AnyMedium>) -> R + Send,
    ) -> Option<R> {
        let replica = self.leader_replica(shard)?;
        SimRuntime::timeout(CLIENT_TIMEOUT, replica.read(|state| read(state.kv())))
            .await
            .ok()?
            .ok()
    }

    /// Installs the version `body` of `app` on the first shard, before it
    /// splits: what that came to, as [`Cluster::propose_in`] tells. The
    /// client knows of the version from then on.
    pub async fn install(&self, app: AppName, body: Vec<u8>) -> Option<oleaph_storage::Outcome> {
        let digest = Digest::component(&body);
        let _was = self.installed.lock().insert(app.clone(), digest);
        let install = Command::Install(Install::App { app, body });
        self.propose_in(ShardId::FIRST, install).await
    }

    /// Proposes `command` to the leader of `shard`, as a node's chores
    /// do, following leader hints: what it came to, or `None` when no
    /// leader answered in time.
    pub async fn propose_in(
        &self,
        shard: ShardId,
        command: Command,
    ) -> Option<oleaph_storage::Outcome> {
        self.on_leader(shard, |replica| {
            let command = command.clone();
            async move { replica.propose(command).await }
        })
        .await
    }

    /// Reads the first shard through node `id`'s replica with `read`,
    /// linearizably: `None` when it does not lead, or cannot make sure it
    /// still does in time.
    pub async fn read_on<R: Send>(
        &self,
        id: NodeId,
        read: impl FnOnce(&KvStateOn<AnyMedium>) -> R + Send,
    ) -> Option<R> {
        let (_, replica) = self.replicas(ShardId::FIRST).find(|(on, _)| *on == id)?;
        SimRuntime::timeout(CLIENT_TIMEOUT, replica.read(|state| read(state.kv())))
            .await
            .ok()?
            .ok()
    }

    /// Runs `body` as one transaction on the leader of the first shard:
    /// begins it there, lets `body` read and write, and commits. Gives up
    /// after three seconds of simulated time. A failing `body` writes
    /// nothing.
    pub async fn transact<F>(&self, body: F) -> Transacted
    where
        F: FnOnce(&mut Txn<'_, Replica<Sim>>) -> oleaph_consensus::Result<()> + Send,
    {
        self.transact_in(ShardId::FIRST, body).await
    }

    /// Runs `body` as one transaction on the leader of `shard`, as
    /// [`Cluster::transact`] does on the first shard. Its keys must all be
    /// keys of the shard.
    pub async fn transact_in<F>(&self, shard: ShardId, body: F) -> Transacted
    where
        F: FnOnce(&mut Txn<'_, Replica<Sim>>) -> oleaph_consensus::Result<()> + Send,
    {
        let Some(replica) = self.leader_replica(shard) else {
            return Transacted::Rejected;
        };
        let attempt = async {
            let mut txn = replica.begin().await?;
            body(&mut txn)?;
            txn.commit().await
        };
        match SimRuntime::timeout(CLIENT_TIMEOUT, attempt).await {
            Ok(Ok(version)) => Transacted::Committed(version),
            Ok(Err(oleaph_consensus::Error::Storage(oleaph_storage::Error::Aborted(abort)))) => {
                let _resolved: bool = resolve_expired(self, replica.shard().id(), &abort).await;
                Transacted::Aborted
            }
            Ok(Err(oleaph_consensus::Error::Discarded { .. })) | Err(_) => Transacted::Unknown,
            Ok(Err(_)) => Transacted::Rejected,
        }
    }

    /// The leader of the first shard: of the newest term among the
    /// replicas that are up. A cut-off leader of an older term may still
    /// think it leads.
    #[must_use]
    pub fn leader(&self) -> Option<NodeId> {
        self.leader_of(ShardId::FIRST)
    }

    /// The leader of `shard`, as [`Cluster::leader`] finds it.
    #[must_use]
    pub fn leader_of(&self, shard: ShardId) -> Option<NodeId> {
        self.replicas(shard)
            .map(|(id, replica)| (id, replica.status()))
            .filter(|(_, status)| status.role() == Role::Leader)
            .max_by_key(|(_, status)| status.term())
            .map(|(id, _)| id)
    }

    /// Heals the network, restarts every node, and waits until every node
    /// in each shard's membership applied the same log as its leader. Nodes
    /// that no shard's membership holds, because they left or never
    /// finished joining, are shut down and forgotten, and nodes forgotten
    /// already are taken out of the shards that still hold them.
    ///
    /// # Errors
    ///
    /// [`SimError::Unsettled`] when that does not happen within a minute of
    /// simulated time, and [`SimError::Garbled`] at once when a message
    /// did not decode.
    pub async fn settle(&mut self) -> Result<(), SimError> {
        self.alike()?;
        self.heal();
        for id in self.down() {
            self.restart(id)?;
        }
        // A linearizable read waits until the leader committed an entry of
        // its own term, and with it everything before: membership changes
        // and splits included.
        for _ in 0..60 {
            self.learn().await;
            let mut committed = true;
            for shard in self.groups() {
                committed &= self.confirm(shard).await;
            }
            if committed {
                break;
            }
            SimRuntime::sleep(Duration::from_millis(500)).await;
        }
        for _ in 0..600 {
            if let Some(garbled) = self.network.garbled() {
                return Err(garbled.into());
            }
            // A split whose outcome was unknown may apply only now, and
            // with it a shard that still holds a node the cluster forgot.
            self.learn().await;
            self.remove_strays().await;
            self.forget_outsiders()?;
            self.resolve().await;
            self.inquire();
            self.alike()?;
            if self.converged() && self.unlocked() {
                return Ok(());
            }
            SimRuntime::sleep(Duration::from_millis(100)).await;
        }
        let statuses = self
            .groups()
            .into_iter()
            .map(|shard| {
                let statuses = self
                    .replicas(shard)
                    .map(|(id, replica)| (id, replica.status()))
                    .collect();
                (shard, statuses)
            })
            .collect();
        Err(SimError::Unsettled(statuses))
    }

    /// The shards whose replica on each node up keeps its keys in pages
    /// and checkpointed them.
    #[must_use]
    pub fn checkpointed(&self) -> BTreeMap<NodeId, BTreeSet<ShardId>> {
        self.up
            .iter()
            .map(|(id, store)| {
                let shards = store
                    .replicas()
                    .into_iter()
                    .filter(|replica| {
                        replica.read_local(|state| state.kv().checkpointed().is_some())
                    })
                    .map(|replica| replica.shard_id())
                    .collect();
                (*id, shards)
            })
            .collect()
    }

    /// What each node that is up holds: its replica of every shard whose
    /// membership, as the shard's leader knows it, includes the node. The
    /// meta shard holds no keys of the cluster's and is left out.
    ///
    /// # Errors
    ///
    /// [`SimError::Replica`] when a replica cannot read its keys.
    pub fn states(&self) -> Result<BTreeMap<NodeId, Holdings>, SimError> {
        let memberships = self.memberships();
        self.up
            .iter()
            .map(|(id, store)| {
                let held = store.replicas().into_iter().filter(|replica| {
                    replica.is_initialized()
                        && replica.shard_id() != ShardId::META
                        && memberships
                            .get(&replica.shard_id())
                            .is_some_and(|membership| membership.peer(*id).is_some())
                });
                let states = held
                    .map(|replica| {
                        replica
                            .copied()
                            .map_err(|source| SimError::Replica { node: *id, source })
                    })
                    .collect::<Result<Vec<ShardState>, _>>()?;
                Ok((*id, Holdings::new(states)))
            })
            .collect()
    }

    /// How many snapshot chunks replicas kept before the last of their
    /// snapshot: nonzero once a snapshot went in more than one request.
    #[must_use]
    pub fn chunks_kept(&self) -> u64 {
        self.network.chunks_kept()
    }

    /// How many duplicated requests reached a replica.
    #[must_use]
    pub fn echoes(&self) -> u64 {
        self.network.echoes()
    }

    /// Makes every replica that is up, of every shard but the meta shard,
    /// sync its log as `flush` says. A replica opened later starts as its
    /// log last said, or syncing each append if it is new: call this
    /// again after steps that open replicas.
    pub fn set_flush(&self, flush: oleaph_raft::Flush) {
        for store in self.up.values() {
            let replicas = store.replicas().into_iter();
            for replica in replicas.filter(|replica| replica.shard_id() != ShardId::META) {
                replica.set_flush(flush);
            }
        }
    }

    /// Has the leader of `shard` wait until no power loss takes back what it
    /// applied: whether it did.
    pub async fn firm(&self, shard: ShardId) -> bool {
        match self.leader_replica(shard) {
            Some(leader) => leader.firm().await.is_ok(),
            None => false,
        }
    }

    /// Moves the keys of every replica that is up, of every shard but the
    /// meta shard, a few steps towards keeping the keys of `paged` in
    /// pages alone and the rest in memory as far as each has `room`, as the
    /// node does with the operator's moves and the memory it has: where each replica's last step left it, by node and shard.
    /// It takes no simulated time and draws nothing at random.
    ///
    /// # Errors
    ///
    /// When a replica's pages cannot be made, or its keys read or kept.
    pub fn restrata(
        &self,
        paged: &Spans,
        room: Room,
    ) -> Result<BTreeMap<(NodeId, ShardId), Restrata>, SimError> {
        let replicas = self.up.iter().flat_map(|(id, store)| {
            store
                .replicas()
                .into_iter()
                .filter(|replica| replica.shard_id() != ShardId::META)
                .map(move |replica| (*id, replica))
        });
        let mut placed = BTreeMap::new();
        for (id, replica) in replicas {
            let last = (0..RESTRATA_STEPS)
                .try_fold(Restrata::Going, |last, _| match last {
                    Restrata::Going if replica.bring_back(paged, room)? == Restrata::Going => {
                        Ok(Restrata::Going)
                    }
                    Restrata::Going => replica.restrata(paged, room),
                    settled @ (Restrata::Settled | Restrata::Unpaged | Restrata::Unsettled | _) => {
                        Ok(settled)
                    }
                })
                .map_err(|source| SimError::Replica { node: id, source })?;
            let _again: Option<Restrata> = placed.insert((id, replica.shard_id()), last);
        }
        Ok(placed)
    }

    /// Where each replica of the first shard that is up stands.
    #[must_use]
    pub fn statuses(&self) -> Vec<(NodeId, Status)> {
        self.replicas(ShardId::FIRST)
            .map(|(id, replica)| (id, replica.status()))
            .collect()
    }

    /// Where each replica of the first shard that is up routes writes, and
    /// whether the shard's chores are its own, as the layers above
    /// consensus see it.
    #[must_use]
    pub fn routes(&self) -> Vec<(NodeId, Route, Duty)> {
        self.replicas(ShardId::FIRST)
            .map(|(id, replica)| (id, replica.route(), replica.duty()))
            .collect()
    }

    /// Stops every node.
    ///
    /// # Errors
    ///
    /// When a node fails to stop.
    pub fn shutdown(mut self) -> Result<(), SimError> {
        for id in self.up() {
            self.crash(id)?;
        }
        Ok(())
    }

    /// The replicas of `shard` on the nodes that are up.
    fn replicas(&self, shard: ShardId) -> impl Iterator<Item = (NodeId, Arc<Replica<Sim>>)> + '_ {
        self.up.iter().filter_map(move |(id, store)| {
            let replica = store
                .replicas()
                .into_iter()
                .find(|replica| replica.shard_id() == shard)?;
            Some((*id, replica))
        })
    }

    /// Resolves every transaction across shards that a shard's leader
    /// holds prepared past its deadline.
    async fn resolve(&self) {
        let now = now();
        let expired: Vec<(Shard, Lock)> = self
            .shards()
            .into_iter()
            .filter_map(|shard| {
                let replica = self.leader_replica(shard.id())?;
                Some((shard, replica))
            })
            .flat_map(|(shard, replica)| {
                replica.read_local(|state| {
                    state
                        .kv()
                        .pending()
                        .filter(|prepared| prepared.deadline().has_passed(now))
                        .map(|prepared| (shard.clone(), Lock::of(prepared)))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        for (shard, lock) in expired {
            resolve(self, shard.id(), &lock).await;
        }
    }

    /// Whether every shard has a leader, and none holds a transaction
    /// across shards prepared and undecided.
    #[must_use]
    pub fn unlocked(&self) -> bool {
        self.shards().iter().all(|shard| {
            self.leader_replica(shard.id())
                .is_some_and(|replica| !replica.read_local(|state| state.kv().is_locked()))
        })
    }

    fn leader_replica(&self, shard: ShardId) -> Option<Arc<Replica<Sim>>> {
        let leader = self.leader_of(shard)?;
        self.replicas(shard)
            .find(|(id, _)| *id == leader)
            .map(|(_, replica)| replica)
    }

    /// Has every node go on without what its disk lost in the shards that no
    /// one leads, as an operator does who has no other disk to bring back.
    ///
    /// # Errors
    ///
    /// When a node cannot note it on its disk, or read it.
    pub async fn forfeit(&self) -> Result<(), SimError> {
        let stuck = self.groups().into_iter();
        let stuck: Vec<ShardId> = stuck
            .filter(|shard| self.leader_of(*shard).is_none())
            .collect();
        for (id, store) in &self.up {
            let lost = store.replicas().into_iter().filter(|replica| {
                stuck.contains(&replica.shard_id()) && replica.status().recall() == Recall::Lost
            });
            for replica in lost {
                store
                    .forfeit(replica.shard_id())
                    .map_err(|source| SimError::Replica { node: *id, source })?;
            }
        }
        for _ in 0..30 {
            for (id, store) in &self.up {
                let _notices = store
                    .inbox()
                    .mend()
                    .map_err(|source| SimError::Replica { node: *id, source })?;
            }
            SimRuntime::sleep(Duration::from_millis(100)).await;
        }
        Ok(())
    }

    /// Has the replica of `shard` on `id` hold what `wrote` does and nothing
    /// else, as memory that fails may.
    ///
    /// # Errors
    ///
    /// When `wrote` cannot be written.
    pub fn errs(&self, id: NodeId, shard: ShardId, wrote: WriteBatch) -> Result<(), SimError> {
        let found = self.replicas(shard).find(|(node, _)| *node == id);
        let erred = found.map_or(Ok(()), |(_, replica)| replica.errs(wrote));
        erred.map_err(|source| SimError::Replica { node: id, source })
    }

    /// Fails once replicas found that they are not alike. They compare what
    /// they did by themselves, and no fault that is injected makes them differ.
    fn alike(&self) -> Result<(), SimError> {
        for shard in self.groups() {
            let mut replicas = self.replicas(shard);
            let found = replicas.find(|(_, it)| it.astray() || !it.unlike().is_empty());
            if let Some((node, _)) = found {
                return Err(SimError::Unlike { node, shard });
            }
        }
        Ok(())
    }

    /// The meta shard, then every shard the client knows of.
    fn groups(&self) -> Vec<ShardId> {
        std::iter::once(ShardId::META)
            .chain(self.shards().iter().map(Shard::id))
            .collect()
    }

    /// The membership of each shard's leader, the meta shard's among them,
    /// once it committed it.
    fn memberships(&self) -> BTreeMap<ShardId, Members> {
        self.groups()
            .into_iter()
            .filter_map(|shard| Some((shard, self.leader_replica(shard)?.settled_members()?)))
            .collect()
    }

    /// Forgets the nodes that no shard's membership holds, once every
    /// shard has a leader to tell.
    fn forget_outsiders(&mut self) -> Result<(), SimError> {
        let memberships = self.memberships();
        if memberships.len() != self.groups().len() {
            return Ok(());
        }
        let outsiders: Vec<NodeId> = self
            .ids()
            .into_iter()
            .filter(|id| {
                memberships
                    .values()
                    .all(|membership| membership.peer(*id).is_none())
            })
            .collect();
        for id in outsiders {
            self.forget(id)?;
        }
        Ok(())
    }

    /// Shuts `id` down and forgets it.
    fn forget(&mut self, id: NodeId) -> Result<(), SimError> {
        self.crash(id)?;
        let _: Option<Member> = self.members.remove(&id);
        Ok(())
    }

    /// Whether every node is up, the client knows every shard as the
    /// replicas hold it, every shard has a leader, and every node in a
    /// shard's membership applied the same last entry of it as the leader.
    fn converged(&self) -> bool {
        let memberships = self.memberships();
        self.up.len() == self.members.len()
            && self.mapped(&memberships)
            && memberships.len() == self.groups().len()
            && memberships.iter().all(|(shard, membership)| {
                let applied: Vec<_> = self
                    .replicas(*shard)
                    .filter(|(id, _)| membership.peer(*id).is_some())
                    .map(|(_, replica)| replica.status().applied())
                    .collect();
                applied.len() == membership.peers().count()
                    && applied.windows(2).all(|pair| pair.first() == pair.last())
            })
    }

    /// Whether the client's map holds every shard a replica that is up
    /// holds, as that replica holds it. Replicas a membership change left
    /// behind, which no leader updates any more, do not count.
    fn mapped(&self, memberships: &BTreeMap<ShardId, Members>) -> bool {
        let maps = self.maps.lock();
        self.up.iter().all(|(id, store)| {
            store
                .replicas()
                .iter()
                .filter(|replica| {
                    replica.is_initialized()
                        && replica.shard_id() != ShardId::META
                        && memberships
                            .get(&replica.shard_id())
                            .is_none_or(|membership| membership.peer(*id).is_some())
                })
                .all(|replica| {
                    let shard = replica.shard();
                    let map = maps.get(&shard.space());
                    map.and_then(|map| map.get(shard.id())) == Some(&shard)
                })
        })
    }

    /// Learns where every shard is from the meta shard, after every
    /// replica reported where its shard is, as a heartbeat would. Learns
    /// nothing once the meta shard leaves a report unanswered: it would
    /// leave the rest unanswered too, each after [`CLIENT_TIMEOUT`].
    async fn learn(&self) {
        for store in self.up.values() {
            let _planted: Result<(), Error> = store.plant();
        }
        for placement in self.heartbeats() {
            let Some(_reported) = self.report(&placement).await else {
                return;
            };
        }
        self.adopt().await;
    }

    /// Routes each space by the registry from now on, once it tiles
    /// every key of the space. The client knows where shards are only
    /// from the registry.
    async fn adopt(&self) {
        let Some(registry) = self.registry().await else {
            return;
        };
        let mut maps = self.maps.lock();
        for (_, space) in registry.spaces() {
            if let Some(map) = registry.map(space.id()) {
                drop(maps.insert(space.id(), map));
            }
        }
        drop(maps);
        *self.assurances.lock() = registry
            .spaces()
            .map(|(_, space)| (space.id(), space.assurance()))
            .collect();
        *self.fast.lock() = registry
            .spaces()
            .filter(|(_, space)| registry.durability(space.id()) == Durability::Fast)
            .filter_map(|(_, space)| registry.map(space.id()))
            .flat_map(|map| map.iter().map(Shard::id).collect::<Vec<_>>())
            .filter_map(|shard| Some((shard, registry.placement(shard)?.replicas().clone())))
            .collect();
    }

    /// Where each shard is, as each replica of it knows from what it
    /// applied. Only committed changes apply, so no replica knows of a
    /// newer placement than the shard's leader, and the registry keeps the
    /// newest report.
    fn heartbeats(&self) -> Vec<Placement> {
        self.up
            .values()
            .flat_map(SimStore::replicas)
            .filter(|replica| replica.is_initialized() && replica.shard_id() != ShardId::META)
            .map(|replica| Placement::of(&replica))
            .collect()
    }

    /// Reports `placement` to the meta shard, which keeps it if it is
    /// newer than what it records.
    /// `None` when its leader did not answer in time.
    async fn report(&self, placement: &Placement) -> Option<Reported> {
        self.on_leader(ShardId::META, |meta| async move {
            oleaph_meta::report(&meta, placement).await
        })
        .await
    }

    /// Reports both halves of a split that just applied on `store`.
    async fn report_split(&self, store: &SimStore, halves: &Halves) {
        for shard in [halves.left(), halves.right()] {
            if let Ok(Some(replica)) = store.replica(shard.id()) {
                let _reported: Option<Reported> = self.report(&Placement::of(&replica)).await;
            }
        }
    }

    /// The registry as the meta shard's leader holds it, if one answers
    /// in time.
    pub async fn registry(&self) -> Option<Registry> {
        self.on_leader(ShardId::META, |meta| async move {
            oleaph_meta::registry(&meta).await
        })
        .await
    }

    /// Runs `run` on the leader of `shard`, following leader hints and
    /// waiting [`ROUTE_BACKOFF`] between tries; `None` when no leader
    /// answered within [`ROUTE_TRIES`] or [`CLIENT_TIMEOUT`].
    async fn on_leader<T, E, F, Fut>(&self, shard: ShardId, run: F) -> Option<T>
    where
        F: Fn(Arc<Replica<Sim>>) -> Fut + Sync,
        Fut: Future<Output = Result<T, E>> + Send,
        T: Send,
        E: Redirect,
    {
        if self.network.garbled().is_some() {
            return None;
        }
        let tries = async {
            let mut hint = None;
            for _ in 0..ROUTE_TRIES {
                let id = hint
                    .or_else(|| self.leader_of(shard))
                    .or_else(|| self.up.keys().next().copied())?;
                match self.leader_attempt(shard, id, &run).await {
                    Ok(value) => return Some(value),
                    Err(next) => hint = next,
                }
                SimRuntime::sleep(ROUTE_BACKOFF).await;
            }
            None
        };
        // Boxed: the refreshes inside routing nest these futures deeper
        // than the compiler lays out.
        SimRuntime::timeout(CLIENT_TIMEOUT, Box::pin(tries))
            .await
            .ok()
            .flatten()
    }

    /// Runs `run` on `id`'s replica of `shard`: what it returned, or the
    /// node to try next.
    async fn leader_attempt<T, E, F, Fut>(
        &self,
        shard: ShardId,
        id: NodeId,
        run: &F,
    ) -> Result<T, Option<NodeId>>
    where
        F: Fn(Arc<Replica<Sim>>) -> Fut + Sync,
        Fut: Future<Output = Result<T, E>> + Send,
        T: Send,
        E: Redirect,
    {
        let next = self.next_up(id);
        let Some(store) = self.up.get(&id) else {
            return Err(next);
        };
        let Ok(Some(replica)) = store.replica(shard) else {
            return Err(next);
        };
        self.network.hop().await;
        let ran = run(replica).await.map_err(|error| error.leader().or(next));
        self.network.hop().await;
        ran
    }

    /// Whether the leader of `shard` confirms it leads and has committed
    /// everything before.
    async fn confirm(&self, shard: ShardId) -> bool {
        let Some(replica) = self.leader_replica(shard) else {
            return false;
        };
        let read = SimRuntime::timeout(
            CLIENT_TIMEOUT,
            replica.read(|state| KvStateOn::version(state.kv())),
        )
        .await;
        matches!(read, Ok(Ok(_)))
    }

    /// Takes the nodes the cluster forgot out of every shard that still
    /// holds them: a leave that ran before the client learned of a split
    /// missed the new shard.
    async fn remove_strays(&self) {
        let strays: Vec<(ShardId, NodeId)> = self
            .memberships()
            .into_iter()
            .flat_map(|(shard, membership)| {
                membership
                    .peers()
                    .map(|(id, _)| (shard, id))
                    .collect::<Vec<_>>()
            })
            .filter(|(_, id)| !self.members.contains_key(id))
            .collect();
        for (shard, id) in strays {
            let _outcome: Outcome = self.submit(Op::Remove(shard, id)).await;
        }
    }

    /// Submits `op` to every shard in turn, the meta shard first: `Acked`
    /// when every shard acknowledged it, otherwise the first other
    /// outcome.
    async fn every_shard(&self, op: impl Fn(ShardId) -> Op) -> Outcome {
        // A split whose outcome the client did not learn made a shard it
        // does not know of yet.
        self.learn().await;
        self.each(self.groups(), op).await
    }

    /// Submits `op` to every shard whose membership holds `id`, or whose
    /// membership is not known. Submits nothing while the registry lacks a
    /// shard, as right after a split: that one may hold `id` too, and would
    /// go on counting on it.
    async fn holding(&self, id: NodeId, op: impl Fn(ShardId) -> Op) -> Outcome {
        self.learn().await;
        if !self.is_whole().await {
            return Outcome::Rejected;
        }
        let memberships = self.memberships();
        let held = self.groups().into_iter().filter(|shard| {
            memberships
                .get(shard)
                .is_none_or(|membership| membership.peer(id).is_some())
        });
        self.each(held.collect(), op).await
    }

    /// Whether the registry has a shard for every key of every space.
    async fn is_whole(&self) -> bool {
        self.registry().await.is_some_and(|registry| {
            let mut spaces = registry.spaces();
            spaces.all(|(_, space)| registry.map(space.id()).is_some())
        })
    }

    /// Submits `op` to each of `shards` in turn: `Acked` when each
    /// acknowledged it, otherwise the first other outcome.
    async fn each(&self, shards: Vec<ShardId>, op: impl Fn(ShardId) -> Op) -> Outcome {
        for shard in shards {
            let outcome = self.submit(op(shard)).await;
            if outcome != Outcome::Acked {
                return outcome;
            }
        }
        Outcome::Acked
    }

    /// The shard `op` is for, if the client knows the shards of its
    /// space. The simulated client splits in the default space.
    fn shard_of(&self, op: &Op) -> Option<ShardId> {
        let (space, key) = match op {
            Op::AddLearner(shard, ..)
            | Op::Promote(shard, _)
            | Op::Replace(shard, _)
            | Op::Remove(shard, _) => {
                return Some(*shard);
            }
            Op::Write(space, batch) => (*space, batch.ops().first().map_or(&[][..], KvOp::key)),
            Op::Split { at, .. } => (SpaceId::DEFAULT, at.as_slice()),
        };
        self.locate(space, key)
    }

    /// Routes `op` to its shard's leader. Gives up after three seconds of
    /// simulated time.
    async fn submit(&self, op: Op) -> Outcome {
        if self.network.garbled().is_some() {
            return Outcome::Rejected;
        }
        SimRuntime::timeout(CLIENT_TIMEOUT, self.route(op))
            .await
            .unwrap_or(Outcome::Unknown)
    }

    /// Submits `op` to `id` alone. Gives up after three seconds of
    /// simulated time.
    async fn submit_to(&self, id: NodeId, op: Op) -> Outcome {
        if self.network.garbled().is_some() {
            return Outcome::Rejected;
        }
        let attempt = async {
            match self.attempt(id, op).await {
                Ok(outcome) => outcome,
                Err(Retry::To(_) | Retry::Reroute) => Outcome::Rejected,
            }
        };
        SimRuntime::timeout(CLIENT_TIMEOUT, attempt)
            .await
            .unwrap_or(Outcome::Unknown)
    }

    /// Tries the shard's newest leader first, then replicas in turn,
    /// following leader hints and splits and waiting [`ROUTE_BACKOFF`]
    /// between tries, until one takes `op` or [`ROUTE_TRIES`] are spent.
    async fn route(&self, op: Op) -> Outcome {
        let mut hint = None;
        for _ in 0..ROUTE_TRIES {
            let Some(shard) = self.shard_of(&op) else {
                break;
            };
            let target = hint
                .or_else(|| self.leader_of(shard))
                .or_else(|| self.up.keys().next().copied());
            let Some(id) = target else {
                break;
            };
            match self.attempt(id, op.clone()).await {
                Ok(outcome) => return outcome,
                Err(Retry::To(next)) => hint = next,
                Err(Retry::Reroute) => {
                    self.learn().await;
                    hint = None;
                }
            }
            SimRuntime::sleep(ROUTE_BACKOFF).await;
        }
        Outcome::Rejected
    }

    /// Submits `op` to `id`: the outcome when it took, logged or refused
    /// `op` for good, otherwise what to try next.
    async fn attempt(&self, id: NodeId, op: Op) -> Result<Outcome, Retry> {
        let shard = self.shard_of(&op).ok_or(Retry::Reroute)?;
        let store = self
            .up
            .get(&id)
            .ok_or_else(|| Retry::To(self.next_up(id)))?;
        let Ok(Some(replica)) = store.replica(shard) else {
            return Err(Retry::To(self.next_up(id)));
        };
        let result = match op {
            Op::Write(_, batch) => replica.write(batch).await.map(drop),
            Op::Split { at, right } => match store.split(shard, &at, right).await {
                Ok(halves) => {
                    self.report_split(store, &halves).await;
                    self.adopt().await;
                    Ok(())
                }
                Err(error) => Err(error),
            },
            Op::AddLearner(_, node, peer) => replica.add_learner(node, peer).await.map(drop),
            Op::Promote(_, node) => replica.promote(node).await.map(drop),
            Op::Replace(_, Moving { gone, by }) => replica.replace(gone, by).await.map(drop),
            Op::Remove(_, node) => replica.remove(node).await.map(drop),
        };
        match result {
            // Promoting a voter again is done already.
            Ok(())
            | Err(Error::NotCaughtUp {
                progress: Progress::Voter,
                ..
            }) => Ok(Outcome::Acked),
            Err(Error::Discarded { .. }) => Ok(Outcome::Unknown),
            // A lock whose coordinator gave up is resolved, and the write
            // tried again.
            Err(Error::Storage(oleaph_storage::Error::Aborted(abort)))
                if resolve_expired(self, replica.shard().id(), &abort).await =>
            {
                Err(Retry::To(Some(id)))
            }
            // A write that conflicts with a transaction across shards, or
            // a split while one holds locks, is refused, not lost.
            Err(Error::NotCaughtUp { .. } | Error::Storage(_) | Error::Locked) => {
                Ok(Outcome::Rejected)
            }
            Err(Error::Misrouted { .. }) => Err(Retry::Reroute),
            // A lost write never took effect: it goes to the leader again.
            Err(
                Error::NotLeader {
                    leader: Some(leader),
                }
                | Error::Lost {
                    leader: Some(leader),
                },
            ) => Err(Retry::To(Some(leader))),
            Err(_) => Err(Retry::To(self.next_up(id))),
        }
    }

    fn next_up(&self, after: NodeId) -> Option<NodeId> {
        next(self.up.keys().copied(), after)
    }

    fn dir(&self, id: NodeId) -> PathBuf {
        self.root.path().join(id.to_string())
    }
}

/// The node of `nodes`, in ascending order, that follows `after`, going
/// round to the first past the last.
fn next(nodes: impl Iterator<Item = NodeId> + Clone, after: NodeId) -> Option<NodeId> {
    nodes.clone().find(|id| *id > after).or_else(|| nodes.min())
}

/// The key of node `id` for `purpose`. It signs alike in every run, so
/// that a seed replays its run.
pub(crate) fn signing_key(id: NodeId, purpose: KeyPurpose) -> SigningKey {
    secret(id).signing_key(purpose).repeatable()
}

/// The secret of node `id`, derived from its id.
pub(crate) fn secret(id: NodeId) -> NodeSecret {
    NodeSecret::from_seed([u8::try_from(id.get()).unwrap_or(u8::MAX); 32])
}

/// The `nth` secret the node `id` draws to vote in a committee with: one no
/// other node draws, in a run of any seed.
pub(crate) fn drawn(id: NodeId, nth: u64) -> [u8; VoteSecret::LEN] {
    let mut bytes = [0; VoteSecret::LEN];
    let words = id.get().to_le_bytes().into_iter().chain(nth.to_le_bytes());
    for (byte, drawn) in bytes.iter_mut().zip(words) {
        *byte = drawn;
    }
    bytes
}

/// The member `id`, with its [`secret`].
pub(crate) fn member(id: NodeId) -> Member {
    Member::new(id, secret(id)).at(addr(id))
}

/// The peer of `member`.
pub(crate) fn peer(member: &Member) -> Peer {
    member.peer(addr(member.id()))
}

/// The address of `id`. The simulated network routes by id, so the
/// address only has to be unique.
fn addr(id: NodeId) -> SocketAddr {
    let port = 7000_u16.saturating_add(u16::try_from(id.get()).unwrap_or(u16::MAX));
    SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port)
}

/// Runs `task` on the simulated runtime, for a client that does not wait
/// for it.
#[expect(
    clippy::unnecessary_wraps,
    reason = "a runtime that does not run it gives it back"
)]
fn apart(task: Task) -> Result<(), Task> {
    drop(SimRuntime::spawn(task));
    Ok(())
}

/// The client reaches each shard's leader directly, answering its calls
/// as a node would.
impl Shards for Cluster {
    /// As the client's map of the space has it.
    fn locate(&self, space: SpaceId, key: &[u8]) -> Option<ShardId> {
        Some(self.maps.lock().get(&space)?.locate(key).id())
    }

    fn located(&self, space: SpaceId, key: &[u8]) -> Option<Shard> {
        Some(self.maps.lock().get(&space)?.locate(key).clone())
    }

    /// As the registry the client last read has it.
    fn assurance(&self, space: SpaceId) -> Option<Assurance> {
        self.assurances.lock().get(&space).copied()
    }

    /// As the client installed it: the shards' apps burn what they may by
    /// default.
    fn installed(&self, _space: SpaceId, app: &AppName) -> Option<(Editions, Allowance)> {
        let digest = *self.installed.lock().get(app)?;
        Some((Editions::new(digest), Allowance::DEFAULT))
    }

    async fn refresh(&self) -> Vec<Shard> {
        self.learn().await;
        self.shards()
    }

    async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
        self.on_leader(shard, |replica| led(replica, call.clone()))
            .await
    }

    fn now(&self) -> Deadline {
        now()
    }

    fn untold(&self) -> Option<&Untold> {
        Some(&self.untold)
    }

    /// On the simulated clock, as a client on a wall clock waits.
    async fn pause(&self, length: Duration) {
        SimRuntime::sleep(length).await;
    }

    /// The next of this cluster's ids.
    fn next_txn(&self) -> TxnId {
        let mut next = self.txns.lock();
        *next = next.saturating_add(1);
        TxnId::new(*next)
    }

    /// The next write's id, from the one gateway the client is, when the
    /// registry says `shard` takes writes on the fast path.
    fn fast(&self, shard: ShardId) -> Option<Witnesses> {
        let replicas = self.fast.lock().get(&shard)?.clone();
        let mut last = self.fast_writes.lock();
        *last = last.saturating_add(1);
        let given_up = self.given_up.lock().iter().copied().collect::<GivenUp>();
        Some(Witnesses::new(FastId::new(GATE, *last), replicas, given_up))
    }

    /// As a client does: names a write given up on in every write after,
    /// until one of them applied.
    fn finished(&self, write: &Witnesses, end: Ended) {
        let mut given_up = self.given_up.lock();
        match end {
            Ended::GaveUp => drop(given_up.insert(write.id().seq())),
            Ended::Applied | _ => {
                for seq in write.given_up().clone() {
                    let _named = given_up.remove(&seq);
                }
            }
        }
    }

    /// Answers a call on `node`'s replica of a shard, if it is up.
    async fn ask_one(&self, node: NodeId, request: Request) -> Option<Reply> {
        let Request::Shard(shard, call) = request else {
            return None;
        };
        let replica = self.up.get(&node)?.replica(shard).ok()??;
        self.network.hop().await;
        let reply = answer(&replica, call).await;
        self.network.hop().await;
        Some(reply)
    }
}

/// The reply of `replica` to `call`, or where to make it instead.
async fn led(replica: Arc<Replica<Sim>>, call: Call) -> Result<Reply, Redirected> {
    let made = call.clone();
    if let Call::Live(asked) = &call
        && let Some(within) = asked.within()
    {
        let stirred = asked.stirred(&replica);
        let _stirred = SimRuntime::timeout(within.min(MOST_AWAIT), stirred).await;
    }
    heard(&made, answer(&replica, call).await)
}

/// What a client makes of `reply` to `call`: where to make it instead, if
/// it says so. One that may have been carried out is made again only when
/// that does no harm, as a client on a network has it.
fn heard(call: &Call, reply: Reply) -> Result<Reply, Redirected> {
    match reply.redirect() {
        Some(_) if !call.is_repeatable() && matches!(reply, Reply::Discarded(_)) => Ok(reply),
        Some(leader) => Err(Redirected(leader)),
        None => Ok(reply),
    }
}

/// The gateway the simulated client writes on the fast path as.
const GATE: u64 = 1;

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use oleaph_raft::rt::AsyncRuntime as _;
    use oleaph_raft::{Error, NodeId};

    use super::{
        Call, Cluster, Command, Ended, Faults, Redirect as _, Reply, ShardId, Shards as _,
        SimRuntime, Witnesses, WriteBatch, heard, next,
    };

    // A fast check, so that a `heal` that does nothing fails here instead
    // of leaving every settle in the slower tests to time out.
    #[test]
    fn healing_reconnects_an_isolated_node() {
        SimRuntime::with_seed(3).block_on(async {
            let cluster = Cluster::start(3, 3, Faults::default()).unwrap();
            let [one, two] = [1, 2].map(NodeId::new);
            cluster.isolate(one);
            assert!(cluster.network.is_cut(one, two), "isolated");
            cluster.heal();
            assert!(!cluster.network.is_cut(one, two), "out");
            assert!(!cluster.network.is_cut(two, one), "in");
            cluster.shutdown().unwrap();
        });
    }

    #[test]
    fn a_write_given_up_on_is_named_until_one_that_names_it_applied() {
        SimRuntime::with_seed(3).block_on(async {
            let cluster = Cluster::start(1, 1, Faults::default()).unwrap();
            let shard = ShardId::FIRST;
            let _none = cluster.fast.lock().insert(shard, BTreeSet::new());
            let named = |write: &Witnesses| write.given_up().clone().into_iter().count();
            let lost = cluster.fast(shard).unwrap();
            assert_eq!(named(&lost), 0, "none was lost");
            cluster.finished(&lost, Ended::GaveUp);
            let next = cluster.fast(shard).unwrap();
            let given_up: Vec<_> = next.given_up().clone().into_iter().collect();
            assert_eq!(given_up, [lost.id().seq()]);
            cluster.finished(&next, Ended::Applied);
            assert_eq!(named(&cluster.fast(shard).unwrap()), 0, "told");
            cluster.shutdown().unwrap();
        });
    }

    #[test]
    fn a_write_that_may_have_applied_is_not_made_again() {
        let leader = Some(NodeId::new(2));
        let write = Call::Propose(Command::Kv(WriteBatch::new().put("k", "v")));
        let discarded = || Reply::Discarded(leader);
        let made = heard(&write, discarded());
        assert!(matches!(made, Ok(Reply::Discarded(_))), "{made:?}");
        let refused = heard(&write, Reply::NotLeader(leader));
        assert!(refused.is_err(), "nothing was carried out: {refused:?}");
        let read = heard(&Call::Begin, discarded());
        assert!(read.is_err(), "a read does no harm: {read:?}");
        let answered = heard(&write, Reply::Value(None));
        assert!(matches!(answered, Ok(Reply::Value(None))), "{answered:?}");
    }

    #[test]
    fn a_retry_goes_round_the_nodes_that_are_up() {
        let nodes = [1, 2, 4].map(NodeId::new);
        let after = |node| next(nodes.iter().copied(), NodeId::new(node)).map(NodeId::get);
        assert_eq!(after(1), Some(2), "the next");
        assert_eq!(after(2), Some(4), "past one that is down");
        assert_eq!(after(4), Some(1), "round to the first");
        assert_eq!(after(3), Some(4), "after one that is down");
        assert_eq!(next([].into_iter(), NodeId::new(1)), None, "none up");
    }

    #[test]
    fn only_a_refusal_that_names_the_leader_redirects() {
        let leader = NodeId::new(3);
        let named = Error::NotLeader {
            leader: Some(leader),
        };
        assert_eq!(named.leader(), Some(leader), "named");
        let unnamed = Error::NotLeader { leader: None };
        assert_eq!(unnamed.leader(), None, "unnamed");
        assert_eq!(Error::Locked.leader(), None, "another error");
    }
}
