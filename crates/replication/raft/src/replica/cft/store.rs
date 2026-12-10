//! A node's replicas on `oleaph-cft`, one per shard, behind one transport.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;
use std::sync::Arc;

use oleaph_cft::{Index, Members};
use oleaph_metrics::Exposition;
use oleaph_shard::{Halves, Shard, ShardId, ShardState};
use oleaph_storage::KvState;
use parking_lot::Mutex;

use super::machine::Held;
use super::post::Directory;
use super::{Reach, Replica};
use crate::backup::Backup;
use crate::config::Config;
use crate::error::{Error, Result};
use crate::layout::{Layout, Seed};
use crate::network::Transport;
use crate::network::rpc::{Message, Refusal, Request, Response};
use crate::replica::{Member, Stop};
use crate::snapshot::{SnapshotBytes, SnapshotDir};
use crate::state_machine::empty;
use crate::types::{NodeId, Peer};

#[cfg(test)]
mod tests;

/// The replicas a store holds, by shard.
type Replicas<C> = Mutex<BTreeMap<ShardId, Arc<Replica<C>>>>;

/// The replicas of one node, one per shard, in one directory.
///
/// Every replica sends through the same transport, and every message
/// that arrives names its shard, so one [`Inbox`] serves them all.
///
/// - **Seeds.** A shard starts from its first state, sown in the store's
///   layout: by [`Store::found`] and [`Store::found_shard`] on the node
///   that founds it, and by each replica of a shard that splits, for the
///   new shard. The state names the members and the base the new shard's
///   log starts after, so the replicas that hold it elect a leader among
///   themselves, and the others take the shard from it.
/// - **Shards it hears of.** Mail for a shard the node does not hold yet
///   opens an empty replica for it, which the leader then sends its
///   snapshot. If the node then applies a split that sows that shard
///   after all, its seed replaces the empty replica, unless the replica
///   holds a state already.
#[derive(Debug)]
pub struct Store<C: Config, T> {
    shared: Arc<Shared<C, T>>,
}

struct Shared<C: Config, T> {
    member: Member,
    layout: Layout,
    settings: Arc<openraft::Config>,
    reach: Reach<T>,
    replicas: Arc<Replicas<C>>,
    /// Held while a replica opens or a seed is planted, so that a shard
    /// opens once.
    opening: Mutex<()>,
}

impl<C: Config, T: Transport<C>> Store<C, T> {
    /// Opens the store of `member` in `root`: every replica it holds, and
    /// every seed a split left to plant. Replicas reach their peers through
    /// `transport`, and tell them that they are reached where `member`
    /// listens.
    ///
    /// # Errors
    ///
    /// [`Error::Unlocated`] when `member` names no address, and otherwise
    /// when a replica's journal or state is damaged.
    #[expect(
        clippy::unused_async,
        reason = "async as the store on openraft is, until it goes"
    )]
    pub async fn open(
        member: Member,
        root: &Path,
        settings: Arc<openraft::Config>,
        transport: T,
    ) -> Result<Self> {
        let me = member.reached().ok_or(Error::Unlocated)?;
        let directory = Directory::default();
        directory.learn(member.id(), &me);
        let layout = Layout::open(root)?;
        let shards = layout.shards()?;
        let store = Self {
            shared: Arc::new(Shared {
                member,
                layout,
                settings,
                reach: Reach::new(transport, directory, me),
                replicas: Arc::default(),
                opening: Mutex::new(()),
            }),
        };
        {
            let _opening = store.shared.opening.lock();
            for shard in shards {
                let _replica: Arc<Replica<C>> = store.shared.open(shard)?;
            }
        }
        store.shared.plant()?;
        Ok(store)
    }

    /// Starts a new cluster: sows and opens the replicas of
    /// [`ShardId::META`], which will hold the registry of every shard, and
    /// of [`ShardId::FIRST`], which holds every key, each with `voters` as
    /// its first members. Call it on one node, once.
    ///
    /// # Errors
    ///
    /// [`Error::Initialized`] when the node holds a shard already, and
    /// [`Error::NoVoters`] when `voters` is empty.
    #[expect(
        clippy::unused_async,
        reason = "async as the store on openraft is, until it goes"
    )]
    pub async fn found(&self, voters: impl IntoIterator<Item = (NodeId, Peer)>) -> Result<()> {
        let voters: BTreeMap<NodeId, Peer> = voters.into_iter().collect();
        {
            let _opening = self.shared.opening.lock();
            if !self.shared.replicas.lock().is_empty() {
                return Err(Error::Initialized);
            }
            for shard in [ShardId::META, ShardId::FIRST] {
                self.shared.sow_founding(&empty(shard), &voters)?;
            }
        }
        self.shared.plant()
    }

    /// Starts `shard`, the first shard of a new namespace, holding no key
    /// yet, with `voters` as its first members. Call it on one of the
    /// voters, once: its replica stands, and the other voters take the
    /// shard from it once it leads.
    ///
    /// # Errors
    ///
    /// [`Error::Initialized`] when the node holds `shard` already, and
    /// [`Error::NoVoters`] when `voters` is empty.
    #[expect(
        clippy::unused_async,
        reason = "async as the store on openraft is, until it goes"
    )]
    pub async fn found_shard(
        &self,
        shard: Shard,
        voters: impl IntoIterator<Item = (NodeId, Peer)>,
    ) -> Result<()> {
        let voters: BTreeMap<NodeId, Peer> = voters.into_iter().collect();
        {
            let _opening = self.shared.opening.lock();
            let held = self.shared.replicas.lock().get(&shard.id()).cloned();
            if held.is_some_and(|replica| replica.is_initialized()) {
                return Err(Error::Initialized);
            }
            self.shared
                .sow_founding(&ShardState::new(shard, KvState::default()), &voters)?;
        }
        self.shared.plant()
    }

    /// Has this node's replica of `shard` keep its keys in pages on disk
    /// from when it next opens, rather than in memory.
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
    #[expect(
        clippy::unused_async,
        reason = "async as the store on openraft is, until it goes"
    )]
    pub async fn replica(&self, shard: ShardId) -> Result<Option<Arc<Replica<C>>>> {
        self.shared.plant()?;
        Ok(self.shared.replicas.lock().get(&shard).cloned())
    }

    /// Plants every seed sown since, opening the replicas of the shards
    /// they start.
    ///
    /// # Errors
    ///
    /// When a seed cannot be planted.
    #[expect(
        clippy::unused_async,
        reason = "async as the store on openraft is, until it goes"
    )]
    pub async fn plant(&self) -> Result<()> {
        self.shared.plant()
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
    /// # Errors
    ///
    /// [`Error::NoReplica`] when the node holds no replica of `shard`,
    /// [`Error::Misrouted`] when the split does not apply to the shard as
    /// it is now, and otherwise as [`Replica::write`].
    pub async fn split(&self, shard: ShardId, at: &[u8], right: ShardId) -> Result<Halves> {
        let replica = self
            .replica(shard)
            .await?
            .ok_or(Error::NoReplica { shard })?;
        let halves = replica.split(at, right).await?;
        self.shared.plant()?;
        Ok(halves)
    }

    /// A backup of every shard the node holds a state of, each as its
    /// replica last applied it.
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
    /// the Prometheus text format.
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

    /// Stops every replica, syncing what each wrote.
    ///
    /// # Errors
    ///
    /// When a replica had failed.
    #[expect(
        clippy::unused_async,
        reason = "async as the store on openraft is, until it goes"
    )]
    pub async fn shutdown(self) -> Result<()> {
        self.stop(Stop::Cleanly)
    }

    /// Stops every replica as a crash would: what a replica did not sync
    /// is lost. For simulations.
    ///
    /// # Errors
    ///
    /// When a replica had failed.
    #[expect(
        clippy::unused_async,
        reason = "async as the store on openraft is, until it goes"
    )]
    pub async fn crash(self) -> Result<()> {
        self.stop(Stop::AsACrash)
    }

    fn stop(self, stop: Stop) -> Result<()> {
        let replicas: Vec<Arc<Replica<C>>> = {
            let _opening = self.shared.opening.lock();
            std::mem::take(&mut *self.shared.replicas.lock())
                .into_values()
                .collect()
        };
        replicas
            .iter()
            .try_for_each(|replica| replica.shutdown(stop))
    }
}

impl<C: Config, T: fmt::Debug> fmt::Debug for Shared<C, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Shared")
            .field("member", &self.member.id())
            .field("layout", &self.layout)
            .field("replicas", &self.replicas)
            .finish_non_exhaustive()
    }
}

impl<C: Config, T: Transport<C>> Shared<C, T> {
    /// Opens the replica of `shard` from its home, empty if it has none,
    /// and adds it to the store. The caller holds `opening`.
    fn open(&self, shard: ShardId) -> Result<Arc<Replica<C>>> {
        let home = self.layout.home(shard);
        let replica = Arc::new(Replica::open(
            &self.member,
            shard,
            &home,
            &self.settings,
            self.reach.clone(),
        )?);
        drop(self.replicas.lock().insert(shard, Arc::clone(&replica)));
        Ok(replica)
    }

    /// Sows `state` as the first state of its shard, whose log starts
    /// with `voters` as its members. The caller holds `opening`.
    fn sow_founding(&self, state: &ShardState, voters: &BTreeMap<NodeId, Peer>) -> Result<()> {
        if voters.is_empty() {
            return Err(Error::NoVoters);
        }
        let members = Members::new(voters.keys().copied().collect(), BTreeSet::new());
        let held = Held::founding(Index::new(1), members, voters.clone());
        self.layout
            .sow(state.shard().id(), &SnapshotBytes::encode(&held, state)?)
    }

    /// Plants every seed sown since the last call.
    fn plant(&self) -> Result<()> {
        let seeds = self.layout.seeds()?;
        if seeds.is_empty() {
            return Ok(());
        }
        let _opening = self.opening.lock();
        for (shard, seed) in seeds {
            self.plant_one(shard, &seed)?;
        }
        Ok(())
    }

    /// Plants `seed` as the first state of `shard` and opens its replica,
    /// unless the replica already holds a state. An empty replica that
    /// mail opened is stopped first, and opened again on the seed. The
    /// caller holds `opening`.
    fn plant_one(&self, shard: ShardId, seed: &Seed) -> Result<()> {
        let open = self.replicas.lock().get(&shard).cloned();
        if let Some(replica) = open {
            if replica.is_initialized() {
                return self.layout.discard(shard);
            }
            drop(self.replicas.lock().remove(&shard));
            replica.shutdown(Stop::Cleanly)?;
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
        let _replica: Arc<Replica<C>> = self.open(shard)?;
        Ok(())
    }

    /// The replica of `shard`, opened empty if the node does not hold it
    /// yet.
    fn recipient(&self, shard: ShardId) -> Result<Arc<Replica<C>>> {
        self.plant()?;
        let held = self.replicas.lock().get(&shard).cloned();
        if let Some(replica) = held {
            return Ok(replica);
        }
        let _opening = self.opening.lock();
        let open = self.replicas.lock().get(&shard).cloned();
        open.map_or_else(|| self.open(shard), Ok)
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
    #[expect(
        clippy::unused_async,
        reason = "async as the store on openraft is, until it goes"
    )]
    pub async fn handle(&self, message: Message<C>) -> Response<C> {
        let shard = message.shard();
        let Request::Mail { from, peer, mails } = message.into_request() else {
            return Response::Refused(Refusal::Malformed);
        };
        let Ok(replica) = self.shared.recipient(shard) else {
            return Response::Refused(Refusal::Stopped);
        };
        replica.deliver(from, &peer, mails);
        Response::Received
    }

    /// The store's replica of `shard`, if it holds one that holds a
    /// state: where a call from another node for that shard goes.
    #[must_use]
    pub fn replica(&self, shard: ShardId) -> Option<Arc<Replica<C>>> {
        let held = self.shared.replicas.lock().get(&shard).cloned();
        held.filter(|replica| replica.is_initialized())
    }

    /// The members of the store's replicas, as they change.
    #[must_use]
    pub fn memberships(&self) -> Memberships<C> {
        Memberships {
            replicas: Arc::clone(&self.shared.replicas),
        }
    }
}

/// The members of one store's replicas: who may send to the store. It
/// knows nothing of the transport, so the transport can consult it.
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
    /// Every node some replica's log names a member, committed or not,
    /// where its node knows how to reach it.
    #[must_use]
    pub fn nodes(&self) -> BTreeMap<NodeId, Peer> {
        let replicas: Vec<Arc<Replica<C>>> = self.replicas.lock().values().cloned().collect();
        replicas
            .iter()
            .flat_map(|replica| {
                replica
                    .everyone()
                    .into_iter()
                    .filter_map(|id| Some((id, replica.peer(id)?)))
            })
            .collect()
    }
}
