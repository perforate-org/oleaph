//! A node's store: its replica of every shard it holds, one Raft group
//! each, behind one transport.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::sync::Arc;

use oleaph_crypto::KeyPurpose;
use oleaph_metrics::Exposition;
use oleaph_shard::{Halves, Shard, ShardId, ShardState};
use oleaph_storage::KvState;
use openraft::async_runtime::Mutex as _;
use openraft::{AsyncRuntime, RaftTypeConfig};
use parking_lot::Mutex;

use crate::backup::Backup;
use crate::config::Config;
use crate::error::{Error, Result};
use crate::layout::{Layout, Seed};
use crate::network::rpc::{Message, Refusal, Response};
use crate::network::{Network, Transport};
use crate::replica::{Diverged, Member, Replica, Stop};
use crate::snapshot::{SnapshotBytes, SnapshotDir};
use crate::state_machine::SEED_LEADER;
use crate::types::{LogId, Membership, NodeId, Peer, SnapshotMeta, StoredMembership};

/// The async mutex of `C`'s runtime.
type AsyncMutex<C, T> = <<C as RaftTypeConfig>::AsyncRuntime as AsyncRuntime>::Mutex<T>;

/// The replicas a store holds, by shard.
type Replicas<C> = Mutex<BTreeMap<ShardId, Arc<Replica<C>>>>;

/// The replicas of one node, one per shard, in one directory.
///
/// Every replica sends through the same transport, and every message
/// that arrives names its shard, so one [`Inbox`] serves them all.
///
/// - **Splits.** When a shard splits, each of its replicas sows the new
///   shard's seed, the right half as of the split, and the store plants it
///   as the new shard's first snapshot and opens the new shard's replica.
///   The new shard has the same members, so its replicas elect a leader
///   among themselves and go on from the seed.
/// - **Shards it hears of.** A message for a shard the node does not hold
///   yet opens an empty replica for it, which the leader then sends a
///   snapshot. That is how a node that missed a split, because it received
///   a snapshot taken after it, comes to hold the new shard. If the node
///   then applies the split itself after all, its seed replaces the empty
///   replica, unless the replica received a snapshot first.
#[derive(Debug)]
pub struct Store<C: Config, T> {
    shared: Arc<Shared<C, T>>,
}

struct Shared<C: Config, T> {
    member: Member,
    layout: Layout,
    config: Arc<openraft::Config>,
    transport: T,
    replicas: Arc<Replicas<C>>,
    /// Held while a replica opens or a seed is planted, so that a shard
    /// opens once.
    opening: AsyncMutex<C, ()>,
}

impl<C: Config, T: Transport<C>> Store<C, T> {
    /// Opens the store of `member` in `root`: every replica it holds, and
    /// every seed a split left to plant. Replicas reach their peers through
    /// `transport`.
    ///
    /// # Errors
    ///
    /// When a replica's log or snapshot is damaged, and when Raft cannot
    /// start.
    pub async fn open(
        member: Member,
        root: &Path,
        config: Arc<openraft::Config>,
        transport: T,
    ) -> Result<Self> {
        let layout = Layout::open(root)?;
        let shards = layout.shards()?;
        let store = Self {
            shared: Arc::new(Shared {
                member,
                layout,
                config,
                transport,
                replicas: Arc::default(),
                opening: AsyncMutex::<C, ()>::new(()),
            }),
        };
        {
            let _opening = store.shared.opening.lock().await;
            for shard in shards {
                let _replica: Arc<Replica<C>> = store.shared.open(shard).await?;
            }
        }
        store.shared.plant().await?;
        Ok(store)
    }

    /// Starts a new cluster: opens the replicas of [`ShardId::META`], which
    /// will hold the registry of every shard, and of [`ShardId::FIRST`],
    /// which holds every key, each with `voters` as its first membership.
    /// Call it on one node, once.
    ///
    /// # Errors
    ///
    /// [`Error::Initialized`] when the node already holds a shard.
    pub async fn found(&self, voters: impl IntoIterator<Item = (NodeId, Peer)>) -> Result<()> {
        let voters: BTreeMap<NodeId, Peer> = voters.into_iter().collect();
        let founding = {
            let _opening = self.shared.opening.lock().await;
            if !self.shared.replicas.lock().is_empty() {
                return Err(Error::Initialized);
            }
            [
                self.shared.open(ShardId::META).await?,
                self.shared.open(ShardId::FIRST).await?,
            ]
        };
        for replica in founding {
            replica.initialize(voters.clone()).await?;
        }
        Ok(())
    }

    /// Starts `shard`, the first shard of a new namespace, holding no key
    /// yet, with `voters` as its first membership. Call it on one of the
    /// voters, once: like [`Store::found`], it seeds this node's replica,
    /// which then campaigns, and the other voters receive the shard from
    /// its leader.
    ///
    /// # Errors
    ///
    /// [`Error::Initialized`] when the node holds `shard` already, and
    /// [`Error::NoVoters`] when `voters` is empty.
    pub async fn found_shard(
        &self,
        shard: Shard,
        voters: impl IntoIterator<Item = (NodeId, Peer)>,
    ) -> Result<()> {
        let nodes: BTreeMap<NodeId, Peer> = voters.into_iter().collect();
        if nodes.is_empty() {
            return Err(Error::NoVoters);
        }
        let ids = nodes.keys().copied().collect();
        let membership =
            Membership::new(vec![ids], nodes).map_err(|error| Error::Raft(Box::new(error)))?;
        let seeded = LogId::new(SEED_LEADER, 0);
        let meta = SnapshotMeta {
            last_log_id: Some(seeded),
            last_membership: StoredMembership::new(Some(seeded), membership),
        };
        let id = shard.id();
        let seed = SnapshotBytes::encode(&meta, &ShardState::new(shard, KvState::default()))?;
        {
            let _opening = self.shared.opening.lock().await;
            let held = self.shared.replicas.lock().get(&id).cloned();
            if held.is_some_and(|replica| replica.is_initialized()) {
                return Err(Error::Initialized);
            }
            self.shared.layout.sow(id, &seed)?;
        }
        self.shared.plant().await
    }

    /// Has this node's replica of `shard` keep its keys in pages on disk
    /// from when it next opens, rather than in memory: the keys it holds
    /// then go into pages, and its pages' checkpoints are its snapshots.
    /// A namespace does not choose yet; this chooses for one replica.
    ///
    /// # Errors
    ///
    /// When the directory cannot be made.
    pub fn keep_in_pages(&self, shard: ShardId) -> Result<()> {
        self.shared.layout.keep_in_pages(shard)
    }

    /// The node's replica of `shard`, if it holds one.
    ///
    /// # Errors
    ///
    /// When a seed cannot be planted.
    pub async fn replica(&self, shard: ShardId) -> Result<Option<Arc<Replica<C>>>> {
        self.shared.plant().await?;
        Ok(self.shared.replicas.lock().get(&shard).cloned())
    }

    /// Plants every seed the node's splits sowed, opening the replicas of
    /// the shards they start. Delivering a message, looking a replica up
    /// and splitting plant too.
    ///
    /// # Errors
    ///
    /// When a seed cannot be planted.
    pub async fn plant(&self) -> Result<()> {
        self.shared.plant().await
    }

    /// Every replica the node holds now, by shard.
    #[must_use]
    pub fn replicas(&self) -> Vec<Arc<Replica<C>>> {
        self.shared.replicas.lock().values().cloned().collect()
    }

    /// Splits `shard` at `at` through this node's replica, which must
    /// lead: the keys from `at` on go to the new shard `right`. Returns the
    /// two halves once the split applied here and the new shard's replica
    /// opened.
    ///
    /// `right` must name no shard that ever existed.
    ///
    /// # Errors
    ///
    /// [`Error::Misrouted`] when the node holds no replica of `shard`, or
    /// the split does not apply to it as it is now; otherwise as
    /// [`Replica::write`].
    pub async fn split(&self, shard: ShardId, at: &[u8], right: ShardId) -> Result<Halves> {
        let replica = self
            .replica(shard)
            .await?
            .ok_or(Error::NoReplica { shard })?;
        let halves = replica.split(at, right).await?;
        self.shared.plant().await?;
        Ok(halves)
    }

    /// A backup of every shard the node holds a state of, each as its
    /// replica last applied it, which may lag the shard's leader. Each
    /// state is copied into memory, wherever its replica keeps it.
    ///
    /// # Errors
    ///
    /// [`Error::Medium`] when a replica's state cannot be read.
    pub fn back_up(&self) -> Result<Backup> {
        let shards = self
            .replicas()
            .into_iter()
            .filter(|replica| replica.is_initialized())
            .map(|replica| {
                let state = replica.copied()?;
                // Applied after the state was read, so at least as far.
                let applied = replica.status().applied().unwrap_or_default();
                Ok((state, applied))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Backup::new(shards))
    }

    /// What every replica the node holds a state of is doing, as a page in
    /// the Prometheus text format: by shard, whether it leads, its term,
    /// its log positions, the shard's size, and how long syncs of its log
    /// and its commits took.
    #[must_use]
    pub fn metrics(&self) -> String {
        let mut out = Exposition::default();
        for replica in self.replicas() {
            if replica.is_initialized() {
                replica.expose(&mut out);
            }
        }
        out.into_text()
    }

    /// The id of the node.
    #[must_use]
    pub fn id(&self) -> NodeId {
        self.shared.member.id()
    }

    /// Where messages from other nodes are delivered.
    #[must_use]
    pub fn inbox(&self) -> Inbox<C, T> {
        Inbox {
            shared: Arc::clone(&self.shared),
        }
    }

    /// Stops every replica, and marks each log as stopped cleanly.
    ///
    /// # Errors
    ///
    /// When a Raft core panicked, or a log fails.
    pub async fn shutdown(self) -> Result<()> {
        self.stop(Stop::Cleanly).await
    }

    /// Stops every replica as a crash would: no log is marked as stopped
    /// cleanly, so a replica that synced its log only every so often
    /// opens again forgetful. For simulations.
    ///
    /// # Errors
    ///
    /// When a Raft core panicked.
    pub async fn crash(self) -> Result<()> {
        self.stop(Stop::AsACrash).await
    }

    async fn stop(self, stop: Stop) -> Result<()> {
        let replicas: Vec<Arc<Replica<C>>> = {
            let _opening = self.shared.opening.lock().await;
            std::mem::take(&mut *self.shared.replicas.lock())
                .into_values()
                .collect()
        };
        for replica in replicas {
            replica.shutdown(stop).await?;
        }
        Ok(())
    }
}

impl<C: Config, T: fmt::Debug> fmt::Debug for Shared<C, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Shared")
            .field("member", &self.member.id())
            .field("layout", &self.layout)
            .field("transport", &self.transport)
            .field("replicas", &self.replicas)
            .finish_non_exhaustive()
    }
}

impl<C: Config, T: Transport<C>> Shared<C, T> {
    /// Opens the replica of `shard` from its home, empty if it has none,
    /// and adds it to the store. The caller holds `opening`.
    async fn open(&self, shard: ShardId) -> Result<Arc<Replica<C>>> {
        let network = Network::new(self.transport.clone(), shard);
        let home = self.layout.home(shard);
        let replica =
            Replica::open(&self.member, shard, home, Arc::clone(&self.config), network).await?;
        let replica = Arc::new(replica);
        drop(self.replicas.lock().insert(shard, Arc::clone(&replica)));
        Ok(replica)
    }

    /// Plants every seed sown since the last call.
    async fn plant(&self) -> Result<()> {
        let seeds = self.layout.seeds()?;
        if seeds.is_empty() {
            return Ok(());
        }
        let _opening = self.opening.lock().await;
        for (shard, seed) in seeds {
            self.plant_one(shard, &seed).await?;
        }
        Ok(())
    }

    /// Plants `seed` as the first snapshot of `shard` and opens its
    /// replica, unless the replica already holds a state. An empty replica
    /// that a message opened is stopped first, and opened again on the
    /// seed. The caller holds `opening`.
    async fn plant_one(&self, shard: ShardId, seed: &Seed) -> Result<()> {
        let open = self.replicas.lock().get(&shard).cloned();
        if let Some(replica) = open {
            if replica.is_initialized() {
                return self.layout.discard(shard);
            }
            drop(self.replicas.lock().remove(&shard));
            replica.shutdown(Stop::Cleanly).await?;
        }
        match seed {
            Seed::Encoded(bytes) => {
                let snapshots = SnapshotDir::open(&self.layout.home(shard).snapshot())?;
                if snapshots.load()?.is_none() {
                    snapshots.store(bytes)?;
                }
            }
            Seed::Paged => self.layout.plant_pages(shard)?,
        }
        self.layout.discard(shard)?;
        let _replica: Arc<Replica<C>> = self.open(shard).await?;
        Ok(())
    }

    /// Stops `replica` of `shard`, which diverged from its leader, and
    /// opens it again, empty: its leader then sends it the shard as a
    /// snapshot. It keeps its vote, and withholds it until it caught up,
    /// as it dropped entries it acknowledged. Nothing happens when the
    /// store no longer holds `replica`: a message before started it over.
    async fn start_over(&self, shard: ShardId, replica: &Arc<Replica<C>>) -> Result<()> {
        let _opening = self.opening.lock().await;
        let held = self.replicas.lock().get(&shard).cloned();
        if !held.is_some_and(|held| Arc::ptr_eq(&held, replica)) {
            return Ok(());
        }
        drop(self.replicas.lock().remove(&shard));
        replica.shutdown(Stop::AsACrash).await?;
        let key = self.member.secret().signing_key(KeyPurpose::WalSigning);
        replica.start_over(&self.layout.home(shard), key)?;
        let _replica: Arc<Replica<C>> = self.open(shard).await?;
        Ok(())
    }

    /// The replica `message` is for, opened empty if the node does not
    /// hold it yet.
    async fn recipient(&self, message: &Message<C>) -> Result<Arc<Replica<C>>> {
        self.plant().await?;
        let shard = message.shard();
        let held = self.replicas.lock().get(&shard).cloned();
        if let Some(replica) = held {
            return Ok(replica);
        }
        let _opening = self.opening.lock().await;
        let open = self.replicas.lock().get(&shard).cloned();
        match open {
            Some(replica) => Ok(replica),
            None => self.open(shard).await,
        }
    }
}

/// Delivers messages from other nodes to the replicas of one store. Clones
/// deliver to the same store.
#[derive(Debug)]
pub struct Inbox<C: Config, T> {
    shared: Arc<Shared<C, T>>,
}

impl<C: Config, T> Clone for Inbox<C, T> {
    fn clone(&self) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
        }
    }
}

impl<C: Config, T: Transport<C>> Inbox<C, T> {
    /// Handles `message` from another node.
    pub async fn handle(&self, message: Message<C>) -> Response<C> {
        let shard = message.shard();
        let Ok(replica) = self.shared.recipient(&message).await else {
            return Response::Refused(Refusal::Stopped);
        };
        match replica.handle(message.into_request()).await {
            Ok(response) => response,
            // The leader sends again, to the replica started over.
            Err(Diverged) => match self.shared.start_over(shard, &replica).await {
                Ok(()) | Err(_) => Response::Refused(Refusal::Stopped),
            },
        }
    }

    /// The store's replica of `shard`, if it holds one that holds a
    /// state: where a call from another node for that shard goes.
    #[must_use]
    pub fn replica(&self, shard: ShardId) -> Option<Arc<Replica<C>>> {
        let held = self.shared.replicas.lock().get(&shard).cloned();
        held.filter(|replica| replica.is_initialized())
    }

    /// The memberships of the store's replicas, as they change.
    #[must_use]
    pub fn memberships(&self) -> Memberships<C> {
        Memberships {
            replicas: Arc::clone(&self.shared.replicas),
        }
    }
}

/// The memberships of one store's replicas: who may send to the store.
/// It knows nothing of the transport, so the transport can consult it.
/// Clones read the same store.
#[derive(Debug)]
pub struct Memberships<C: Config> {
    replicas: Arc<Replicas<C>>,
}

impl<C: Config> Clone for Memberships<C> {
    fn clone(&self) -> Self {
        Self {
            replicas: Arc::clone(&self.replicas),
        }
    }
}

impl<C: Config> Memberships<C> {
    /// Every node in the membership of some replica, committed or not.
    #[must_use]
    pub fn nodes(&self) -> BTreeMap<NodeId, Peer> {
        let replicas: Vec<Arc<Replica<C>>> = self.replicas.lock().values().cloned().collect();
        let mut nodes = BTreeMap::new();
        for replica in replicas {
            for (id, peer) in replica.membership().nodes() {
                let _known: Option<Peer> = nodes.insert(*id, peer.clone());
            }
        }
        nodes
    }
}

#[cfg(test)]
mod tests {
    use oleaph_storage::Sure as _;
    use std::borrow::Cow;
    use std::io;
    use std::sync::Arc;
    use std::time::Duration;

    use oleaph_consensus::{Replicated as _, Route};
    use oleaph_shard::{Epoch, NamespaceId, Shard, ShardId, ShardState, Split};
    use openraft::AsyncRuntime as _;
    use openraft::raft::VoteRequest;
    use openraft_rt_sim::SimRuntime;

    use super::Store;
    use crate::error::Error;
    use crate::network::chunk::Outgoing;
    use crate::network::rpc::{Message, Refusal, Request, Response};
    use crate::network::{Connection, Failure, Transport};
    use crate::replica::Member;
    use crate::snapshot::{Snapshot, SnapshotBytes};
    use crate::types::testing::membership;
    use crate::types::{
        Flush, LeaderId, LogId, NodeId, Peer, Recall, SnapshotMeta, StoredMembership, Vote,
    };
    use oleaph_crypto::NodeSecret;
    use oleaph_storage::WriteBatch;

    crate::declare_config!(Test, SimRuntime);

    /// Reaches no one.
    #[derive(Debug, Clone, Copy)]
    struct Nowhere;

    impl Transport<Test> for Nowhere {
        type Connection = Self;

        fn connect(&self, _target: NodeId, _peer: &Peer) -> Self {
            *self
        }
    }

    impl Connection<Test> for Nowhere {
        async fn call(
            &mut self,
            _message: Message<Test>,
            _deadline: Duration,
        ) -> Result<Response<Test>, Failure> {
            Err(Failure::Unreachable(io::Error::other("nowhere")))
        }
    }

    async fn open(root: &std::path::Path) -> Store<Test, Nowhere> {
        let member = Member::new(NodeId::new(1), NodeSecret::from_seed([1; 32]));
        let config = Arc::new(openraft::Config::default().validate().unwrap());
        Store::open(member, root, config, Nowhere).await.unwrap()
    }

    /// The seed a split of the first shard at `m` sows for shard 2.
    fn seed() -> SnapshotBytes {
        let (_, right) = ShardState::default()
            .split(
                &Split::new("m", ShardId::new(2), Epoch::ZERO),
                oleaph_storage::Memory::default(),
            )
            .sure()
            .unwrap();
        let seeded = LogId::new(
            LeaderId {
                term: 0,
                node_id: NodeId::new(0),
            },
            3,
        );
        let meta = SnapshotMeta {
            last_log_id: Some(seeded),
            last_membership: StoredMembership::new(Some(seeded), membership(&[1, 2], &[])),
        };
        SnapshotBytes::encode(&meta, &right).unwrap()
    }

    fn vote(shard: ShardId) -> Message<Test> {
        let request = Request::Vote(VoteRequest::new(Vote::new(1, NodeId::new(2)), None));
        Message::new(shard, request)
    }

    /// Founds a namespace shard of one voter, this node, and returns it
    /// once it leads.
    async fn leading(store: &Store<Test, Nowhere>, shard: &Shard) -> Arc<crate::Replica<Test>> {
        let voters: Vec<(NodeId, Peer)> = membership(&[1], &[])
            .nodes()
            .map(|(id, peer)| (*id, peer.clone()))
            .collect();
        store.found_shard(shard.clone(), voters).await.unwrap();
        let replica = store.replica(shard.id()).await.unwrap().unwrap();
        while replica.status().role() != oleaph_consensus::Role::Leader {
            SimRuntime::sleep(Duration::from_millis(10)).await;
        }
        replica
    }

    /// Opens the store in `root` again, and its replica of `shard`.
    async fn reopened(
        root: &std::path::Path,
        shard: &Shard,
    ) -> (Store<Test, Nowhere>, Arc<crate::Replica<Test>>) {
        let store = open(root).await;
        let replica = store.replica(shard.id()).await.unwrap().unwrap();
        (store, replica)
    }

    /// Opens the store in `root`, its replicas taking a snapshot every
    /// `every` entries and keeping none of the log behind it.
    async fn snapshotting(root: &std::path::Path, every: u64) -> Store<Test, Nowhere> {
        let member = Member::new(NodeId::new(1), NodeSecret::from_seed([1; 32]));
        let config = openraft::Config {
            snapshot_policy: openraft::SnapshotPolicy::LogsSinceLast(every),
            max_in_snapshot_log_to_keep: 0,
            ..openraft::Config::default()
        };
        Store::open(member, root, Arc::new(config.validate().unwrap()), Nowhere)
            .await
            .unwrap()
    }

    /// The values `replica` holds of `keys`.
    fn values(replica: &crate::Replica<Test>, keys: &[String]) -> Vec<Option<Vec<u8>>> {
        replica.read_local(|state| {
            keys.iter()
                .map(|key| state.kv().get(key.as_bytes()).unwrap().map(Cow::into_owned))
                .collect()
        })
    }

    /// How many overlay files the pages under `dir` keep.
    fn overlays(dir: &std::path::Path) -> usize {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    overlays(&path)
                } else {
                    usize::from(path.extension().is_some_and(|ext| ext == "overlay"))
                }
            })
            .sum()
    }

    #[test]
    fn a_replica_in_pages_opens_at_its_checkpoint_and_replays_the_log_after_it() {
        SimRuntime::with_seed(5).block_on(async {
            let root = tempfile::tempdir().unwrap();
            let store = snapshotting(root.path(), 2).await;
            let shard = Shard::whole(NamespaceId::new(4), ShardId::new(9));
            store.keep_in_pages(shard.id()).unwrap();
            let replica = leading(&store, &shard).await;
            let keys: Vec<String> = (0..25).map(|key| format!("k{key:02}")).collect();
            for key in &keys {
                let _written = replica
                    .write(WriteBatch::new().put(key.as_str(), key.as_str()))
                    .await
                    .unwrap();
            }
            assert!(
                waited(100, Duration::from_millis(10), || replica
                    .status()
                    .snapshot()
                    .is_some_and(|snapshot| snapshot >= 20))
                .await,
                "it took snapshots"
            );
            let written = values(&replica, &keys);
            assert!(written.iter().all(Option::is_some), "{written:?}");
            let checkpoint = replica.read_local(|state| {
                let bytes = state.kv().checkpointed().unwrap();
                <SnapshotMeta as crate::codec::Meta>::read(&mut oleaph_codec::Reader::new(bytes))
                    .unwrap()
            });
            assert_eq!(
                checkpoint.last_log_id.map(|log_id| log_id.index),
                replica.status().snapshot(),
                "its pages are checkpointed as of its snapshot"
            );
            assert!(
                overlays(root.path()) < 8,
                "the checkpoints' files are folded"
            );
            drop(replica);
            store.shutdown().await.unwrap();

            let (again, back) = reopened(root.path(), &shard).await;
            assert!(
                back.read_local(|state| state.kv().checkpointed().is_some()),
                "it keeps its keys in pages still"
            );
            while back.status().role() != oleaph_consensus::Role::Leader {
                SimRuntime::sleep(Duration::from_millis(10)).await;
            }
            let _after = back
                .write(WriteBatch::new().put("after", "v"))
                .await
                .unwrap();
            assert_eq!(values(&back, &keys), written, "as it was");
            drop(back);
            again.shutdown().await.unwrap();
        });
    }

    #[test]
    fn a_log_synced_every_so_often_is_synced_by_a_timer_and_forgets_after_a_crash() {
        SimRuntime::with_seed(3).block_on(async {
            let root = tempfile::tempdir().unwrap();
            oleaph_wal::disk::power_loss::watch(root.path()).unwrap();
            let store = open(root.path()).await;
            let shard = Shard::whole(NamespaceId::new(4), ShardId::new(9));
            let replica = leading(&store, &shard).await;
            assert_eq!(replica.recall(), Recall::Whole, "a new log");
            replica
                .set_flush(Flush::Every(Duration::from_millis(20)))
                .unwrap();
            let _written = replica
                .write(WriteBatch::new().put("k", "v"))
                .await
                .unwrap();
            SimRuntime::sleep(Duration::from_millis(100)).await;
            drop(replica);
            store.crash().await.unwrap();
            oleaph_wal::disk::power_loss::lose(root.path()).unwrap();

            let (restarted, back) = reopened(root.path(), &shard).await;
            assert_eq!(back.recall(), Recall::Forgetful, "it crashed");
            // It applies its log again once it leads.
            while back.status().role() != oleaph_consensus::Role::Leader {
                SimRuntime::sleep(Duration::from_millis(10)).await;
            }
            let _after = back
                .write(WriteBatch::new().put("after", "v"))
                .await
                .unwrap();
            assert!(
                back.read_local(|state| state.kv().get(b"k").unwrap().is_some()),
                "the timer synced the write"
            );
            drop(back);
            restarted.shutdown().await.unwrap();
            let (again, forgetful) = reopened(root.path(), &shard).await;
            assert_eq!(forgetful.recall(), Recall::Forgetful, "until it catches up");
            drop(forgetful);
            again.shutdown().await.unwrap();
        });
    }

    /// A replica of `shard` in `root` that crashed while syncing its log
    /// only every so often, opened again: it led term 1 alone.
    async fn forgetful(
        root: &std::path::Path,
        shard: &Shard,
    ) -> (Store<Test, Nowhere>, Arc<crate::Replica<Test>>) {
        let store = open(root).await;
        let replica = leading(&store, shard).await;
        replica
            .set_flush(Flush::Every(Duration::from_millis(20)))
            .unwrap();
        drop(replica);
        store.crash().await.unwrap();
        let (restarted, back) = reopened(root, shard).await;
        assert_eq!(back.recall(), Recall::Forgetful, "it crashed");
        (restarted, back)
    }

    fn granted(response: &Response<Test>) -> bool {
        let (Response::Vote(answer) | Response::PreVote(answer)) = response else {
            panic!("not a vote: {response:?}");
        };
        answer.vote_granted
    }

    /// Waits up to `tries` steps of `step` for `done`, and says whether it
    /// came.
    async fn waited(tries: u32, step: Duration, done: impl Fn() -> bool) -> bool {
        for _ in 0..tries {
            if done() {
                return true;
            }
            SimRuntime::sleep(step).await;
        }
        done()
    }

    /// An append from the leader of `term`, node 2, after `prev`, with a
    /// blank entry of its term when `entries` is set.
    fn append(term: u64, prev: LogId, entries: u64) -> Request<Test> {
        let leader = LeaderId {
            term,
            node_id: NodeId::new(2),
        };
        let entries = (1..=entries)
            .map(|offset| crate::Entry {
                log_id: LogId::new(leader, prev.index.checked_add(offset).unwrap()),
                payload: openraft::EntryPayload::Blank,
            })
            .collect();
        Request::AppendEntries(openraft::raft::AppendEntriesRequest {
            vote: Vote::new_committed(term, NodeId::new(2)),
            prev_log_id: Some(prev),
            entries,
            leader_commit: Some(prev),
        })
    }

    #[test]
    fn a_forgetful_replica_withholds_its_vote_until_a_later_leader_leads_it() {
        SimRuntime::with_seed(3).block_on(async {
            let root = tempfile::tempdir().unwrap();
            let shard = Shard::whole(NamespaceId::new(4), ShardId::new(9));
            let (store, replica) = forgetful(root.path(), &shard).await;
            let timeout = Duration::from_millis(openraft::Config::default().election_timeout_max);
            let candidate =
                |term| Request::Vote(VoteRequest::new(Vote::new(term, NodeId::new(3)), None));
            let pre = Request::PreVote(VoteRequest::new(Vote::new(7, NodeId::new(3)), None));
            assert!(
                !granted(&send(&store, shard.id(), pre).await),
                "no pre-vote"
            );
            assert!(
                !granted(&send(&store, shard.id(), candidate(7)).await),
                "no vote"
            );
            // Its metrics show the log once the Raft core has read it.
            SimRuntime::sleep(Duration::from_millis(10)).await;
            let led = LeaderId {
                term: 1,
                node_id: NodeId::new(1),
            };
            let last = LogId::new(led, replica.status().last_log().unwrap());
            let Response::Vote(withheld) = send(&store, shard.id(), candidate(8)).await else {
                panic!("not a vote");
            };
            assert_eq!(withheld.last_log_id, Some(last), "it shows its log");

            let same_term = send(&store, shard.id(), append(1, last, 1)).await;
            assert!(
                matches!(same_term, Response::AppendEntries(_)),
                "{same_term:?}"
            );
            assert_eq!(replica.recall(), Recall::Forgetful, "a leader of its term");
            let old_entry = send(&store, shard.id(), append(2, last, 0)).await;
            assert!(
                matches!(old_entry, Response::AppendEntries(_)),
                "{old_entry:?}"
            );
            assert_eq!(
                replica.recall(),
                Recall::Forgetful,
                "no entry of term 2 yet"
            );
            let later = send(&store, shard.id(), append(2, last, 1)).await;
            assert!(matches!(later, Response::AppendEntries(_)), "{later:?}");
            assert_eq!(
                replica.recall(),
                Recall::Whole,
                "it holds an entry of term 2"
            );
            // It campaigns again: alone in its membership, it leads once
            // the leader of term 2 falls silent.
            let leads = || replica.status().role() == oleaph_consensus::Role::Leader;
            assert!(waited(20, timeout, leads).await, "it campaigns");
            let status = replica.status();
            assert_eq!(status.role(), oleaph_consensus::Role::Leader, "{status:?}");
            assert!(status.term() > 2, "{status:?}");
            drop(replica);
            store.shutdown().await.unwrap();
        });
    }

    #[test]
    fn a_replica_told_of_another_entry_where_it_holds_one_committed_starts_over() {
        SimRuntime::with_seed(3).block_on(async {
            let root = tempfile::tempdir().unwrap();
            let store = open(root.path()).await;
            let shard = Shard::whole(NamespaceId::new(4), ShardId::new(9));
            let replica = leading(&store, &shard).await;
            let index = replica
                .write(WriteBatch::new().put("lost", "v"))
                .await
                .unwrap();
            let held = replica.status().term();
            let written = LogId::new(
                LeaderId {
                    term: held,
                    node_id: NodeId::new(1),
                },
                index,
            );
            // A leader that agrees where this replica holds entries
            // committed is followed.
            let agrees = send(&store, shard.id(), append(5, written, 0)).await;
            assert!(matches!(agrees, Response::AppendEntries(_)), "{agrees:?}");
            // An older leader's log may differ: Raft refuses it.
            let stale = LogId::new(
                LeaderId {
                    term: 3,
                    node_id: NodeId::new(3),
                },
                written.index,
            );
            let older = send(&store, shard.id(), append(4, stale, 0)).await;
            assert!(matches!(older, Response::AppendEntries(_)), "{older:?}");
            let same = store.replica(shard.id()).await.unwrap().unwrap();
            assert!(Arc::ptr_eq(&same, &replica), "kept");
            drop(same);
            // A leader of a quorum that lost the write wrote another entry
            // in its place, and names it as of an older leader: openraft
            // would take it as matching.
            let lost = LogId::new(
                LeaderId {
                    term: 0,
                    node_id: NodeId::new(2),
                },
                written.index,
            );
            let diverged = send(&store, shard.id(), append(6, lost, 0)).await;
            assert!(
                matches!(diverged, Response::Refused(Refusal::Stopped)),
                "{diverged:?}"
            );
            let started = store.replica(shard.id()).await.unwrap().unwrap();
            assert!(!Arc::ptr_eq(&started, &replica), "started over");
            assert!(!started.is_initialized(), "empty");
            assert_eq!(started.recall(), Recall::Forgetful, "it dropped entries");
            let step = Duration::from_millis(10);
            let kept = || started.status().term() >= held;
            assert!(waited(10, step, kept).await, "it keeps its vote");
            assert_eq!(started.status().last_log(), None, "no entry");
            // Once more, as a message on its way when it started over.
            let late = store.shared.start_over(shard.id(), &replica).await;
            assert!(late.is_ok(), "{late:?}");
            let still = store.replica(shard.id()).await.unwrap().unwrap();
            assert!(Arc::ptr_eq(&still, &started), "only once");
            drop((replica, started, still));
            store.shutdown().await.unwrap();

            let reopened = open(root.path()).await;
            let back = reopened.replica(shard.id()).await.unwrap().unwrap();
            assert!(!back.is_initialized(), "still empty");
            assert_eq!(back.recall(), Recall::Forgetful, "until it catches up");
            drop(back);
            reopened.shutdown().await.unwrap();
        });
    }

    #[test]
    fn a_forgetful_replica_alone_waits_then_leads_and_recalls() {
        SimRuntime::with_seed(3).block_on(async {
            let root = tempfile::tempdir().unwrap();
            let shard = Shard::whole(NamespaceId::new(4), ShardId::new(9));
            let (store, replica) = forgetful(root.path(), &shard).await;
            let timeout = openraft::Config::default().election_timeout_max;
            SimRuntime::sleep(Duration::from_millis(timeout * 2)).await;
            assert_ne!(
                replica.status().role(),
                oleaph_consensus::Role::Leader,
                "it waits for a leader first"
            );
            let recalls = || replica.recall() == Recall::Whole;
            let step = Duration::from_millis(100);
            assert!(waited(100, step, recalls).await, "it recalls once it leads");
            let status = replica.status();
            assert_eq!(status.role(), oleaph_consensus::Role::Leader, "{status:?}");
            assert!(status.term() > 1, "a later term: {status:?}");
            drop(replica);
            store.shutdown().await.unwrap();
        });
    }

    #[test]
    fn a_recovering_replica_recalls_only_by_leading_or_matching_a_later_leader() {
        SimRuntime::with_seed(3).block_on(async {
            let root = tempfile::tempdir().unwrap();
            let shard = Shard::whole(NamespaceId::new(4), ShardId::new(9));
            let store = open(root.path()).await;
            // Node 2 never answers, so this replica never leads.
            let voters: Vec<(NodeId, Peer)> = membership(&[1, 2], &[])
                .nodes()
                .map(|(id, peer)| (*id, peer.clone()))
                .collect();
            store.found_shard(shard.clone(), voters).await.unwrap();
            let replica = store.replica(shard.id()).await.unwrap().unwrap();
            replica
                .set_flush(Flush::Every(Duration::from_millis(20)))
                .unwrap();
            drop(replica);
            store.crash().await.unwrap();
            let (restarted, back) = reopened(root.path(), &shard).await;
            assert_eq!(back.recall(), Recall::Forgetful, "it crashed");

            // No leader for a whole wait: it campaigns, in vain.
            let timeout = openraft::Config::default().election_timeout_max;
            SimRuntime::sleep(Duration::from_millis(timeout * 5)).await;
            let campaigned = back.status().term();
            assert!(campaigned > 0, "it campaigns: {:?}", back.status());
            // A later leader that holds none of its own term's entries
            // here yet leads it: it follows, but does not recall.
            let heartbeat = Request::AppendEntries(openraft::raft::AppendEntriesRequest {
                vote: Vote::new_committed(campaigned + 5, NodeId::new(2)),
                prev_log_id: None,
                entries: Vec::new(),
                leader_commit: None,
            });
            let followed = send(&restarted, shard.id(), heartbeat).await;
            assert!(
                matches!(followed, Response::AppendEntries(_)),
                "{followed:?}"
            );
            SimRuntime::sleep(Duration::from_millis(timeout * 7)).await;
            assert_eq!(back.recall(), Recall::Forgetful, "{:?}", back.status());
            assert_ne!(back.status().role(), oleaph_consensus::Role::Leader);
            drop(back);
            restarted.shutdown().await.unwrap();
        });
    }

    #[test]
    fn a_log_stopped_cleanly_recalls_everything() {
        SimRuntime::with_seed(3).block_on(async {
            let root = tempfile::tempdir().unwrap();
            let store = open(root.path()).await;
            let shard = Shard::whole(NamespaceId::new(4), ShardId::new(9));
            let replica = leading(&store, &shard).await;
            replica
                .set_flush(Flush::Every(Duration::from_millis(20)))
                .unwrap();
            drop(replica);
            store.shutdown().await.unwrap();
            let (restarted, back) = reopened(root.path(), &shard).await;
            assert_eq!(back.recall(), Recall::Whole, "stopped cleanly");
            drop(back);
            restarted.crash().await.unwrap();
        });
    }

    #[test]
    fn a_namespace_shard_starts_from_its_seed_once() {
        SimRuntime::with_seed(3).block_on(async {
            let root = tempfile::tempdir().unwrap();
            let store = open(root.path()).await;
            let shard = Shard::whole(NamespaceId::new(4), ShardId::new(9));
            let me = membership(&[1], &[]);
            let voters: Vec<(NodeId, Peer)> =
                me.nodes().map(|(id, peer)| (*id, peer.clone())).collect();
            store
                .found_shard(shard.clone(), voters.clone())
                .await
                .unwrap();
            let started = store.replica(shard.id()).await.unwrap().unwrap();
            assert!(started.is_initialized(), "from its seed");
            assert_eq!(started.shard(), shard, "the namespace's shard");
            assert!(
                matches!(
                    store.found_shard(shard.clone(), voters).await,
                    Err(Error::Initialized)
                ),
                "once"
            );
            assert!(
                matches!(
                    store
                        .found_shard(Shard::whole(NamespaceId::new(4), ShardId::new(10)), [])
                        .await,
                    Err(Error::NoVoters)
                ),
                "on no voters"
            );
            store.shutdown().await.unwrap();
        });
    }

    #[test]
    fn a_message_opens_an_empty_replica_that_a_seed_then_replaces() {
        SimRuntime::with_seed(1).block_on(async {
            let root = tempfile::tempdir().unwrap();
            let store = open(root.path()).await;
            assert_eq!(store.id(), NodeId::new(1), "id");
            assert!(
                format!("{store:?}").contains("member: NodeId(1)"),
                "debug: {store:?}"
            );
            let shard = ShardId::new(2);
            let _response = store.inbox().handle(vote(shard)).await;
            let empty = store.replica(shard).await.unwrap().unwrap();
            assert!(!empty.is_initialized(), "the message opened it empty");

            store
                .shared
                .layout
                .home(ShardId::FIRST)
                .sow(shard, &seed())
                .unwrap();
            assert!(
                !store
                    .replicas()
                    .iter()
                    .any(|replica| replica.is_initialized()),
                "not planted yet"
            );
            store.plant().await.unwrap();
            // Store::replicas does not plant, so only Store::plant did.
            let planted = store
                .replicas()
                .into_iter()
                .find(|replica| replica.shard_id() == shard)
                .unwrap();
            assert!(planted.is_initialized(), "the seed replaced it");
            assert_eq!(
                planted.shard().span().start(),
                b"m",
                "the right half: {}",
                planted.shard()
            );
            assert_eq!(planted.node(), NodeId::new(1), "this node");
            assert_eq!(planted.route(), Route::Unknown, "no leader yet");
            store.shutdown().await.unwrap();
        });
    }

    #[test]
    fn a_seed_left_from_before_is_planted_on_open_and_a_held_shard_keeps_its_state() {
        SimRuntime::with_seed(2).block_on(async {
            let root = tempfile::tempdir().unwrap();
            let store = open(root.path()).await;
            let shard = ShardId::new(2);
            store
                .shared
                .layout
                .home(ShardId::FIRST)
                .sow(shard, &seed())
                .unwrap();
            store.shutdown().await.unwrap();

            let reopened = open(root.path()).await;
            let replicas = reopened.replicas();
            assert_eq!(replicas.len(), 1, "planted on open");
            let held = replicas.first().unwrap();
            assert!(held.is_initialized(), "from the seed");

            // A second seed for a shard that holds a state already is dropped.
            let other = ShardState::new(
                Shard::new(
                    NamespaceId::DEFAULT,
                    shard,
                    oleaph_storage::Span::FULL,
                    Epoch::ZERO,
                ),
                oleaph_storage::KvState::default(),
            );
            let meta = SnapshotMeta::default();
            let stale = SnapshotBytes::encode(&meta, &other).unwrap();
            reopened
                .shared
                .layout
                .home(ShardId::FIRST)
                .sow(shard, &stale)
                .unwrap();
            reopened.plant().await.unwrap();
            let kept = reopened.replica(shard).await.unwrap().unwrap();
            assert_eq!(kept.shard().span().start(), b"m", "kept: {}", kept.shard());
            reopened.shutdown().await.unwrap();
        });
    }

    /// Sends `request` to the replica of `shard`.
    /// The names of the entries under `dir`, at any depth, a directory's
    /// with a slash after it.
    fn names(dir: &std::path::Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .unwrap()
            .flat_map(|entry| {
                let path = entry.unwrap().path();
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                if path.is_dir() {
                    let mut found = vec![format!("{name}/")];
                    found.extend(names(&path));
                    found
                } else {
                    vec![name]
                }
            })
            .collect()
    }

    /// A replica that keeps its keys in pages puts a snapshot sent to it in
    /// new pages, which take the place of its own: their checkpoint is
    /// its snapshot, with no file, then and once opened again.
    #[test]
    fn a_snapshot_sent_to_pages_takes_their_place() {
        SimRuntime::with_seed(4).block_on(async {
            let root = tempfile::tempdir().unwrap();
            let shard = ShardId::new(2);
            let sown = seed();
            let (meta, _) = sown.decode::<SnapshotMeta>().unwrap();
            let outgoing = Outgoing::of(&Snapshot {
                meta: meta.clone(),
                snapshot: sown.into(),
            })
            .unwrap();
            let leader = Vote::new_committed(2, NodeId::new(2));
            let manifest = || Request::Manifest {
                vote: leader,
                manifest: outgoing.manifest().clone(),
            };
            let store = open(root.path()).await;
            store.keep_in_pages(shard).unwrap();
            let Response::Lacks(lacks) = send(&store, shard, manifest()).await else {
                panic!("a replica that holds nothing lacks chunks");
            };
            let mut last = None;
            for index in lacks {
                let chunk = outgoing.chunk(index).unwrap().unwrap();
                last = Some(
                    send(
                        &store,
                        shard,
                        Request::InstallSnapshot {
                            vote: leader,
                            chunk,
                        },
                    )
                    .await,
                );
            }
            assert!(
                matches!(&last, Some(Response::InstallSnapshot(_))),
                "{last:?}"
            );
            let held = send(&store, shard, manifest()).await;
            assert!(
                matches!(&held, Response::InstallSnapshot(_)),
                "its pages hold every chunk: {held:?}"
            );
            // An older snapshot of the same keys is put in new pages from
            // the replica's own, and not installed: the pages go.
            let (_, halves) = seed().decode::<SnapshotMeta>().unwrap();
            let earlier = LogId::new(meta.last_log_id.unwrap().leader_id, 2);
            let older = SnapshotMeta {
                last_log_id: Some(earlier),
                last_membership: StoredMembership::new(
                    Some(earlier),
                    meta.last_membership.membership().clone(),
                ),
            };
            let outdated = Outgoing::of(&Snapshot {
                meta: older.clone(),
                snapshot: SnapshotBytes::encode(&older, &halves).unwrap().into(),
            })
            .unwrap();
            let declined = send(
                &store,
                shard,
                Request::Manifest {
                    vote: leader,
                    manifest: outdated.manifest().clone(),
                },
            )
            .await;
            assert!(
                matches!(&declined, Response::InstallSnapshot(_)),
                "{declined:?}"
            );
            let replica = store.replica(shard).await.unwrap().unwrap();
            let seeded = meta.last_log_id.map(|log_id| log_id.index);
            assert_eq!(replica.status().snapshot(), seeded, "kept");
            assert_eq!(replica.shard().span().start(), b"m", "the seed's half");
            assert_eq!(replica.status().snapshot(), seeded);
            drop(replica);
            store.shutdown().await.unwrap();
            let after = names(root.path());
            assert!(after.iter().any(|name| name == "pages/"), "{after:?}");
            assert!(
                !after
                    .iter()
                    .any(|name| ["pages.new/", "pages.old/", "snapshot"].contains(&name.as_str())),
                "only the pages: {after:?}"
            );

            let reopened = open(root.path()).await;
            let again = reopened.replica(shard).await.unwrap().unwrap();
            assert!(again.is_initialized(), "opened at the checkpoint");
            let checkpoint = again.read_local(|state| {
                let bytes = state.kv().checkpointed().unwrap();
                <SnapshotMeta as crate::codec::Meta>::read(&mut oleaph_codec::Reader::new(bytes))
                    .unwrap()
            });
            assert_eq!(checkpoint, meta, "the snapshot's checkpoint");
            assert_eq!(again.shard().span().start(), b"m");
            drop(again);
            reopened.shutdown().await.unwrap();
        });
    }

    async fn send(
        store: &Store<Test, Nowhere>,
        shard: ShardId,
        request: Request<Test>,
    ) -> Response<Test> {
        store.inbox().handle(Message::new(shard, request)).await
    }

    #[test]
    fn a_snapshot_sent_by_its_chunks_is_installed_once_whole() {
        SimRuntime::with_seed(3).block_on(async {
            let root = tempfile::tempdir().unwrap();
            let store = open(root.path()).await;
            let shard = ShardId::new(2);
            let bytes = seed();
            let (meta, _) = bytes.decode().unwrap();
            let snapshot = Snapshot {
                meta,
                snapshot: bytes.into(),
            };
            let outgoing = Outgoing::of(&snapshot).unwrap();
            let leader = Vote::new_committed(2, NodeId::new(2));
            let chunk = |index| Request::InstallSnapshot {
                vote: leader,
                chunk: outgoing.chunk(index).unwrap().unwrap(),
            };

            let stray = send(&store, shard, chunk(0)).await;
            assert!(
                matches!(stray, Response::Refused(Refusal::OutOfOrder)),
                "no manifest: {stray:?}"
            );
            let manifest = Request::Manifest {
                vote: leader,
                manifest: outgoing.manifest().clone(),
            };
            let Response::Lacks(lacks) = send(&store, shard, manifest).await else {
                panic!("a replica that holds nothing lacks chunks");
            };
            let (last, before) = lacks.split_last().unwrap();
            for &index in before {
                let kept = send(&store, shard, chunk(index)).await;
                assert!(matches!(kept, Response::Received), "{kept:?}");
            }
            let replica = store.replica(shard).await.unwrap().unwrap();
            assert!(!replica.is_initialized(), "not before the last chunk");
            let installed = send(&store, shard, chunk(*last)).await;
            assert!(
                matches!(&installed, Response::InstallSnapshot(answer) if answer.vote == leader),
                "{installed:?}"
            );
            assert!(replica.is_initialized(), "installed");
            assert_eq!(replica.shard().span().start(), b"m", "the seed's half");
            let kept = names(root.path());
            assert!(
                !kept.iter().any(|name| name.starts_with("pages")),
                "a replica in memory puts nothing in pages: {kept:?}"
            );

            let again = Request::Manifest {
                vote: leader,
                manifest: outgoing.manifest().clone(),
            };
            let held = send(&store, shard, again).await;
            assert!(
                matches!(&held, Response::InstallSnapshot(answer) if answer.vote == leader),
                "a replica that holds every chunk installs at the manifest: {held:?}"
            );
            let deposed = Vote::new_committed(1, NodeId::new(2));
            let refused = send(
                &store,
                shard,
                Request::Manifest {
                    vote: deposed,
                    manifest: outgoing.manifest().clone(),
                },
            )
            .await;
            assert!(
                matches!(&refused, Response::InstallSnapshot(answer) if answer.vote == leader),
                "a lower vote is answered with the held one: {refused:?}"
            );
            let stale = send(
                &store,
                shard,
                Request::InstallSnapshot {
                    vote: deposed,
                    chunk: outgoing.chunk(0).unwrap().unwrap(),
                },
            )
            .await;
            assert!(
                matches!(&stale, Response::InstallSnapshot(answer) if answer.vote == leader),
                "a chunk of a lower vote is answered with the held one: {stale:?}"
            );
            store.shutdown().await.unwrap();
        });
    }
}
