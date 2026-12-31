//! A node's replicas on `oleaph-cft`, one per shard, behind one transport.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;
use std::sync::{Arc, Weak};

use oleaph_cft::{Index, Left, Members};
use oleaph_crypto::VerifyingKey;
use oleaph_metrics::Exposition;
use oleaph_shard::{Halves, Shard, ShardId, ShardState};
use openraft_rt::{AsyncRuntime, Instant as _, Watch, WatchReceiver as _, WatchSender as _};
use parking_lot::Mutex;

use self::ward::Ward;
use super::machine::{Ground, Held, Herald, Heralds, Nursery};
use super::post::Directory;
use super::{Reach, Replica};
use crate::config::{Config, Drive, Settings};
use crate::error::{Error, Result};
use crate::keys::{empty, founded};
use crate::layout::{Layout, Planted, Seed};
use crate::network::Transport;
use crate::network::rpc::{Message, Refusal, Request, Response};
use crate::replica::{DOWN, Member, Stop};
use crate::types::{NodeId, Peer, Recall};

#[cfg(test)]
mod on_threads;
#[cfg(test)]
mod tests;
mod ward;

pub use self::ward::Notice;

/// A moment of `C`'s runtime.
type Moment<C> = <<C as Config>::Runtime as AsyncRuntime>::Instant;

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
/// - **Shards it leaves.** Once a replica learned that the members left it
///   out ([`Replica::inquire`]), the store closes it and removes its
///   state, and keeps what it must not forget. A seed of the shard plants
///   nothing from then on: only the leader can bring it back.
/// - **Shards that fail.** A replica that does not open, or stops because
///   its disk failed, keeps none of the others from running. The store opens
///   it again in a while ([`Inbox::mend`]).
#[derive(Debug)]
pub struct Store<C: Config, T> {
    shared: Arc<Shared<C, T>>,
}

struct Shared<C: Config, T> {
    member: Member,
    layout: Layout,
    settings: Settings,
    reach: Reach<T>,
    replicas: Arc<Replicas<C>>,
    /// The replicas that do not run as they should.
    ward: Mutex<Ward<Moment<C>>>,
    /// The first states of the shards this node's splits made, until
    /// their replicas open.
    nursery: Nursery,
    /// Who passes on what the apps of its shards publish.
    heralds: Heralds,
    /// Held while a replica opens or a seed is planted, so that a shard
    /// opens once.
    opening: Mutex<()>,
    /// Counts the replicas opened, for whoever waits for one.
    opened: Mutex<<<C::Runtime as AsyncRuntime>::Watch as Watch>::Sender<u64>>,
}

impl<C: Config, T: Transport> Store<C, T> {
    /// Opens the store of `member` in `root`: every replica it holds, and
    /// every seed a split left to plant. One that does not open is tried
    /// again later ([`Inbox::mend`]). Replicas reach their peers through
    /// `transport`, and tell them that they are reached where `member`
    /// listens.
    ///
    /// # Errors
    ///
    /// [`Error::Unlocated`] when `member` names no address, and otherwise
    /// when `root` cannot be read, or no replica that it holds opens.
    pub fn open(member: Member, root: &Path, settings: Settings, transport: T) -> Result<Self> {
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
                ward: Mutex::default(),
                nursery: Nursery::driven(C::DRIVE),
                heralds: Heralds::default(),
                opening: Mutex::new(()),
                opened: Mutex::new(
                    <<C::Runtime as AsyncRuntime>::Watch as Watch>::channel(0_u64).0,
                ),
            }),
        };
        store.plant_sown();
        {
            let _opening = store.shared.opening.lock();
            // One whose replica was left out holds nothing to serve: it
            // opens once mail comes.
            let left = |shard: &ShardId| store.shared.layout.home(*shard).is_cleared();
            let kept = shards.into_iter().filter(|shard| !left(shard));
            // Whether one a split just made is whole, the replica of the
            // shard that split tells.
            let (sown, grown): (Vec<_>, Vec<_>) =
                kept.partition(|shard| store.shared.layout.home(*shard).is_sown());
            let failure = grown.into_iter().chain(sown).fold(None, |first, shard| {
                let failed = store.shared.open(shard).err();
                first.or(failed)
            });
            if let Some(error) = failure.filter(|_| store.shared.replicas.lock().is_empty()) {
                return Err(error);
            }
        }
        store.shared.plant()?;
        Ok(store)
    }

    /// Has a task on the runtime plant the seeds the store's splits write
    /// on threads of their own once they are in place: opening a replica
    /// starts tasks, which only the runtime can. Replicas driven by the
    /// runtime write their seeds before the split applies.
    fn plant_sown(&self) {
        if C::DRIVE != Drive::Threads {
            return;
        }
        let (tell, sown) = <<C::Runtime as AsyncRuntime>::Watch as Watch>::channel(0_u64);
        let tell = Mutex::new(tell);
        self.shared.nursery.planting(move || {
            let _changed = tell.lock().send_if_modified(|count| {
                *count = count.wrapping_add(1);
                true
            });
        });
        let planting = plant_when_sown::<C, T>(Arc::downgrade(&self.shared), sown);
        drop(C::Runtime::spawn(planting));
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
    pub fn found(&self, voters: impl IntoIterator<Item = (NodeId, Peer)>) -> Result<()> {
        let voters: BTreeMap<NodeId, Peer> = voters.into_iter().collect();
        {
            let _opening = self.shared.opening.lock();
            let down = self.shared.ward.lock().down().count();
            if down > 0 || !self.shared.replicas.lock().is_empty() {
                return Err(Error::Initialized);
            }
            for shard in [ShardId::META, ShardId::FIRST] {
                self.shared.sow_founding(&empty(shard), &voters)?;
            }
        }
        self.shared.plant()?;
        self.shared.stands(ShardId::META)?;
        self.shared.stands(ShardId::FIRST)
    }

    /// Starts `shard`, the first shard of a new space, holding no key
    /// yet, with `voters` as its first members. Call it on one of the
    /// voters, once: its replica stands, and the other voters take the
    /// shard from it once it leads.
    ///
    /// # Errors
    ///
    /// [`Error::Initialized`] when the node holds `shard` already, and
    /// [`Error::NoVoters`] when `voters` is empty.
    pub fn found_shard(
        &self,
        shard: Shard,
        voters: impl IntoIterator<Item = (NodeId, Peer)>,
    ) -> Result<()> {
        self.shared.found(shard, &voters.into_iter().collect())
    }

    /// Has `herald` pass on what the apps of the store's shards publish
    /// from now on, unless one does already: what the calls this node's
    /// replicas propose publish, in the order they apply on each shard.
    pub fn herald_with(&self, herald: Arc<dyn Herald>) {
        self.shared.heralds.appoint(herald);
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

    /// Has this node's replica of `shard` go on without what its disk lost,
    /// as [`Inbox::mend`] opens it again: it votes and counts again with what
    /// it has left. For when so many disks were lost at once that the shard
    /// has no leader, and no disk will come back. What only the lost disks
    /// held is then gone.
    ///
    /// # Errors
    ///
    /// [`Error::NoReplica`], [`Error::Unlost`] or [`Error::Mending`] when
    /// there is nothing to give up, or when it cannot be noted on the disk.
    pub fn forfeit(&self, shard: ShardId) -> Result<()> {
        self.shared.forfeit(shard)
    }

    /// The node's replica of `shard`, if it holds one.
    ///
    /// # Errors
    ///
    /// When a seed cannot be planted.
    pub fn replica(&self, shard: ShardId) -> Result<Option<Arc<Replica<C>>>> {
        self.shared.plant()?;
        Ok(self.shared.replicas.lock().get(&shard).cloned())
    }

    /// Plants every seed sown since, opening the replicas of the shards
    /// they start.
    ///
    /// # Errors
    ///
    /// When a seed cannot be planted.
    pub fn plant(&self) -> Result<()> {
        self.shared.plant()
    }

    /// Every replica the node holds now, by shard.
    #[must_use]
    pub fn replicas(&self) -> Vec<Arc<Replica<C>>> {
        self.shared.replicas.lock().values().cloned().collect()
    }

    /// The replica of `shard`, once the store opens one: at once if it
    /// holds one now, else once a split here or a seed planted opens it.
    pub async fn opened(&self, shard: ShardId) -> Arc<Replica<C>> {
        let mut opened = self.shared.opened.lock().subscribe();
        loop {
            let held = self.shared.replicas.lock().get(&shard).cloned();
            if let Some(replica) = held {
                return replica;
            }
            // The store holds the sender, so it never goes before `self`.
            let _changed = opened.changed().await;
        }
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
        self.inbox().split(shard, at, right).await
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
        let down = self.shared.ward.lock().down().count();
        out.value(&DOWN, &[], u64::try_from(down).unwrap_or(u64::MAX));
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
    pub fn shutdown(self) -> Result<()> {
        self.stop(Stop::Cleanly)
    }

    /// Stops every replica as a crash would: what a replica did not sync
    /// is lost. For simulations.
    ///
    /// # Errors
    ///
    /// When a replica had failed.
    pub fn crash(self) -> Result<()> {
        self.stop(Stop::AsACrash)
    }

    fn stop(self, stop: Stop) -> Result<()> {
        let replicas: Vec<Arc<Replica<C>>> = {
            let _opening = self.shared.opening.lock();
            self.shared.ward.lock().close();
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

impl<C: Config, T: Transport> Shared<C, T> {
    /// Opens the replica of `shard` from its home, empty if it has none,
    /// and adds it to the store, or notes that it failed. The caller holds
    /// `opening`, or noted that it opens it.
    fn open(&self, shard: ShardId) -> Result<Arc<Replica<C>>> {
        let started = self.start(shard);
        let now = Moment::<C>::now();
        match started {
            Ok(replica) => {
                self.ward.lock().runs(shard, replica.lost(), now);
                Ok(replica)
            }
            Err(error) => {
                self.ward.lock().fails(shard, error.to_string(), now);
                Err(error)
            }
        }
    }

    fn start(&self, shard: ShardId) -> Result<Arc<Replica<C>>> {
        let home = self.layout.home(shard);
        let replica = Arc::new(Replica::open(
            &self.member,
            shard,
            (
                &Ground::new(home, self.nursery.clone(), self.heralds.clone()),
                |parent, index| {
                    let parent = self.replicas.lock().get(&parent).cloned();
                    parent.is_some_and(|parent| parent.first_applies(index))
                },
            ),
            &self.settings,
            self.reach.clone(),
        )?);
        if replica.lost().is_none() {
            // It held all of its shard before it stopped.
            self.layout.home(shard).mended()?;
        }
        drop(self.replicas.lock().insert(shard, Arc::clone(&replica)));
        let _told = self.opened.lock().send_if_modified(|count| {
            *count = count.wrapping_add(1);
            true
        });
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
        self.layout.sow_state(state.shard().id(), &held, state)
    }

    /// Starts `shard` with `voters`, as [`Store::found_shard`] says.
    fn found(&self, shard: Shard, voters: &BTreeMap<NodeId, Peer>) -> Result<()> {
        let id = shard.id();
        {
            let _opening = self.opening.lock();
            self.stands(id)?;
            let held = self.replicas.lock().get(&id).cloned();
            if held.is_some_and(|replica| replica.is_initialized()) {
                return Err(Error::Initialized);
            }
            self.sow_founding(&founded(shard), voters)?;
        }
        self.plant()?;
        self.stands(id)
    }

    /// Whether the replica of `shard`, just planted, runs.
    ///
    /// # Errors
    ///
    /// [`Error::Down`] when it does not.
    fn stands(&self, shard: ShardId) -> Result<()> {
        let refused = self.ward.lock().refuses(shard);
        refused.map_or(Ok(()), |why| Err(Error::Down { shard, why }))
    }

    /// Plants every seed sown since the last call. It takes them while it
    /// holds `opening`, so a call that finds none returns once the seeds
    /// another took are planted: its replicas are open then. One that cannot
    /// be planted keeps none of the others from it, and is tried again later.
    fn plant(&self) -> Result<()> {
        let _opening = self.opening.lock();
        for (shard, seed) in self.layout.seeds()? {
            let now = Moment::<C>::now();
            if !self.ward.lock().admits(shard, now) {
                continue;
            }
            if let Err(error) = self.plant_one(shard, seed) {
                self.ward.lock().fails(shard, error.to_string(), now);
            }
        }
        Ok(())
    }

    /// Plants `seed` as the first state of `shard` and opens its replica,
    /// unless the replica already holds a state. An empty replica that
    /// mail opened is stopped first, and opened again on the seed. It
    /// opens on the state the split kept in the nursery, if it kept one
    /// and the seed is the replica's snapshot. The caller holds `opening`.
    fn plant_one(&self, shard: ShardId, seed: Seed) -> Result<()> {
        let open = self.replicas.lock().get(&shard).cloned();
        if let Some(replica) = open {
            if replica.is_initialized() || replica.left() != Left::Never {
                self.nursery.forget(shard);
                return self.layout.discard(shard);
            }
            drop(self.replicas.lock().remove(&shard));
            replica.shutdown(Stop::Cleanly)?;
        } else if self.layout.home(shard).is_cleared() {
            self.nursery.forget(shard);
            return self.layout.discard(shard);
        }
        match seed {
            Seed::Encoded => {
                if self.layout.plant_snapshot(shard)? == Planted::Held {
                    self.nursery.forget(shard);
                }
            }
            Seed::Paged => {
                self.nursery.forget(shard);
                self.layout.plant_pages(shard)?;
            }
        }
        self.layout.discard(shard)?;
        self.open(shard).map(drop)
    }

    /// Closes `replica`, which dropped its log, and removes its state.
    fn clear(&self, replica: &Arc<Replica<C>>) -> Result<()> {
        let _opening = self.opening.lock();
        let shard = replica.shard_id();
        {
            let mut replicas = self.replicas.lock();
            if !replicas
                .get(&shard)
                .is_some_and(|held| Arc::ptr_eq(held, replica))
            {
                return Ok(());
            }
            drop(replicas.remove(&shard));
        }
        self.ward.lock().forget(shard);
        replica.shutdown(Stop::Cleanly)?;
        self.layout.home(shard).clear()
    }

    /// Opens again what failed long enough ago, as [`Inbox::mend`] says.
    fn mend(&self) -> Result<Vec<Notice>> {
        self.plant()?;
        let held: Vec<_> = self.replicas.lock().values().cloned().collect();
        for replica in held.iter().filter(|replica| !replica.runs()) {
            if replica.dropped() {
                self.clear(replica)?;
            } else {
                self.bury(replica, None);
            }
        }
        for replica in held.iter().filter(|replica| replica.runs()) {
            let home = self.layout.home(replica.shard_id());
            if replica.is_replaceable() && home.is_spoilt()? {
                self.bury(replica, Some(&Error::Spoilt));
            }
        }
        let down: Vec<_> = self.ward.lock().down().map(|(shard, _)| shard).collect();
        for shard in down {
            let due = {
                let _opening = self.opening.lock();
                self.ward.lock().opens(shard, Moment::<C>::now())
            };
            // Apart from the others, whose mail does not wait for it.
            if let Some(Ok(replica)) = due.then(|| self.open(shard)) {
                self.keep_or_stop(&replica)?;
            }
        }
        let recovering = self.ward.lock().recovering(Moment::<C>::now());
        for shard in recovering {
            let mending = self.replicas.lock().get(&shard).cloned();
            match mending {
                Some(replica) if replica.is_whole() => {
                    self.layout.home(shard).mended()?;
                    self.ward.lock().mended(shard);
                }
                Some(_) => {}
                None => self.ward.lock().forget(shard),
            }
        }
        Ok(std::iter::from_fn(|| self.ward.lock().tell()).collect())
    }

    /// As [`Store::forfeit`].
    fn forfeit(&self, shard: ShardId) -> Result<()> {
        let held = self.replicas.lock().get(&shard).cloned();
        let replica = held.ok_or(Error::NoReplica { shard })?;
        if replica.recall() != Recall::Lost {
            return Err(Error::Unlost { shard });
        }
        if let Some(leader) = replica.leader() {
            return Err(Error::Mending { shard, leader });
        }
        self.layout.home(shard).forfeit()?;
        self.bury(&replica, Some(&Error::Forfeited));
        Ok(())
    }

    /// Takes `replica`, which stopped, or is to for `reason`, out of the
    /// store, and notes why.
    fn bury(&self, replica: &Arc<Replica<C>>, reason: Option<&Error>) {
        let _opening = self.opening.lock();
        let shard = replica.shard_id();
        {
            let mut replicas = self.replicas.lock();
            let held = replicas.get(&shard);
            if !held.is_some_and(|held| Arc::ptr_eq(held, replica)) {
                return;
            }
            let why = reason.map(ToString::to_string).or_else(|| replica.broke());
            let why = why.unwrap_or_else(|| "it stopped".to_owned());
            // Before it is out of the store: it is seen in either.
            self.ward.lock().fails(shard, why, Moment::<C>::now());
            drop(replicas.remove(&shard));
        }
        // Its journal is free again only now. What broke it is told.
        let _stopped = replica.shutdown(Stop::Cleanly);
    }

    /// Stops `replica`, opened just now, if the store closed meanwhile.
    fn keep_or_stop(&self, replica: &Arc<Replica<C>>) -> Result<()> {
        let _opening = self.opening.lock();
        if self.stands(replica.shard_id()).is_ok() {
            return Ok(());
        }
        drop(self.replicas.lock().remove(&replica.shard_id()));
        replica.shutdown(Stop::Cleanly)
    }

    /// The replica of `shard`, opened empty if the node does not hold it
    /// yet.
    fn recipient(&self, shard: ShardId) -> Result<Arc<Replica<C>>> {
        let held = self.replicas.lock().get(&shard).cloned();
        // On threads, a task plants what the splits sowed: no mail has to
        // wait until another shard is planted.
        let planted = C::DRIVE == Drive::Threads;
        if let Some(replica) = held.filter(|replica| planted && replica.is_initialized()) {
            return Ok(replica);
        }
        self.plant()?;
        let _opening = self.opening.lock();
        let open = self.replicas.lock().get(&shard).cloned();
        if let Some(replica) = open {
            return Ok(replica);
        }
        self.stands(shard)?;
        self.open(shard)
    }
}

/// Plants the seeds of `shared`'s splits each time `sown` says that seeds
/// written on threads of their own are in place, until the store closes.
/// Should planting fail, the next call that plants seeds tries again: a
/// message to a shard the node does not hold yet, or a split.
async fn plant_when_sown<C: Config, T: Transport>(
    shared: Weak<Shared<C, T>>,
    mut sown: <<C::Runtime as AsyncRuntime>::Watch as Watch>::Receiver<u64>,
) {
    while sown.changed().await.is_ok() {
        let Some(shared) = shared.upgrade() else {
            return;
        };
        let _planted = shared.plant();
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

impl<C: Config, T: Transport> Inbox<C, T> {
    /// Handles `message` from another node.
    #[must_use]
    pub fn handle(&self, message: Message) -> Response {
        let shard = message.shard();
        let Request::Mail { from, peer, mails } = message.into_request();
        let Ok(replica) = self.shared.recipient(shard) else {
            return Response::Refused(Refusal::Stopped);
        };
        replica.deliver(from, &peer, mails);
        if replica.dropped() {
            // Should it fail, the replica clears its state as it next
            // opens.
            let _cleared = self.shared.clear(&replica);
        }
        Response::Received
    }

    /// Opens the replicas again that failed: those that did not open, and
    /// those that stopped because their disk failed. One that fails again and
    /// again is opened less and less often. Tells what became of them since
    /// the last call. Call it every second or so, where it may wait for the
    /// disk.
    ///
    /// # Errors
    ///
    /// When the store's directory cannot be read or changed.
    pub fn mend(&self) -> Result<Vec<Notice>> {
        self.shared.mend()
    }

    /// The replicas that failed and do not run now, and why: what became of
    /// them [`Inbox::mend`] sees to.
    #[must_use]
    pub fn down(&self) -> BTreeMap<ShardId, String> {
        let ward = self.shared.ward.lock();
        let down = ward.down().map(|(shard, why)| (shard, why.to_owned()));
        let down = down.collect();
        drop(ward);
        down
    }

    /// The store's replica of `shard`, if it holds one that holds a
    /// state: where a call from another node for that shard goes.
    #[must_use]
    pub fn replica(&self, shard: ShardId) -> Option<Arc<Replica<C>>> {
        let held = self.shared.replicas.lock().get(&shard).cloned();
        held.filter(|replica| replica.is_initialized())
    }

    /// Every replica the store holds.
    #[must_use]
    pub fn replicas(&self) -> Vec<Arc<Replica<C>>> {
        self.shared.replicas.lock().values().cloned().collect()
    }

    /// The node whose store it is.
    #[must_use]
    pub fn id(&self) -> NodeId {
        self.shared.member.id()
    }

    /// [`Store::found_shard`], for what holds no store.
    ///
    /// # Errors
    ///
    /// As [`Store::found_shard`].
    pub fn found_shard(
        &self,
        shard: Shard,
        voters: impl IntoIterator<Item = (NodeId, Peer)>,
    ) -> Result<()> {
        self.shared.found(shard, &voters.into_iter().collect())
    }

    /// [`Store::split`], asked by another node.
    ///
    /// # Errors
    ///
    /// As [`Store::split`].
    pub async fn split(&self, shard: ShardId, at: &[u8], right: ShardId) -> Result<Halves> {
        self.shared.plant()?;
        let held = self.shared.replicas.lock().get(&shard).cloned();
        let replica = held.ok_or(Error::NoReplica { shard })?;
        let halves = replica.split(at, right).await?;
        // Its seed may still be written on a thread of its own.
        if self.shared.nursery.sowing(right) {
            let nursery = self.shared.nursery.clone();
            C::Runtime::spawn_blocking(move || nursery.sown(right))
                .await
                .and_then(|sown| sown)
                .map_err(Error::from)?;
        }
        self.shared.plant()?;
        self.shared.stands(right)?;
        Ok(halves)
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
    /// Whether some replica's log names `id` a member, committed or not,
    /// and its node reaches it by `key`.
    #[must_use]
    pub fn lists(&self, id: NodeId, key: &VerifyingKey) -> bool {
        let replicas = self.replicas.lock();
        replicas.values().any(|replica| replica.lists(id, key))
    }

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
