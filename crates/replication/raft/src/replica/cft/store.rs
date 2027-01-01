//! A node's replicas on `oleaph-cft`, one per shard, behind one transport.

use oleaph_release::Course;
use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::fmt;
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::{Arc, Weak};

use oleaph_cft::{Index, Left, Members};
use oleaph_crypto::VerifyingKey;
use oleaph_hands::{most, split};
use oleaph_metrics::Exposition;
use oleaph_shard::{Halves, Shard, ShardId, ShardState};
use oleaph_wal::disk;
use openraft_rt::{AsyncRuntime, Instant as _, Watch, WatchReceiver as _, WatchSender as _};
use parking_lot::Mutex;

use super::machine::{Ground, Held, Herald, Heralds, Nursery};
use super::post::Directory;
use super::ward::{Notice, Ward};
use super::{Loaded, Reach, Replica};
use crate::config::{Config, Drive, Settings};
use crate::error::{Error, Result};
use crate::keys::{empty, founded};
use crate::layout::{Layout, Origin, Planted, Seed, Sown};
use crate::network::Transport;
use crate::network::rpc::{Message, Refusal, Request, Response};
use crate::replica::{DOWN, Member, Stop};
use crate::types::{NodeId, Peer, Recall};

#[cfg(test)]
mod on_threads;
#[cfg(test)]
mod tests;

/// A moment of `C`'s runtime.
pub type Moment<C> = <<C as Config>::Runtime as AsyncRuntime>::Instant;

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
    /// Counts the replicas opened and the times seeds were planted, for whoever
    /// waits for either.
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
        let layout = Layout::open(root)?.of(settings.release());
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
            // opens once mail comes. One without the state its log starts
            // after opens once the split that made it applies again.
            let closed = |shard: &ShardId| {
                let home = store.shared.layout.home(*shard);
                home.is_cleared() || home.lacks_state()
            };
            let open = shards.into_iter().filter(|shard| !closed(shard));
            let failure = store.shared.open_all(open.collect());
            if let Some(error) = failure.filter(|_| store.shared.replicas.lock().is_empty()) {
                return Err(error);
            }
        }
        store.shared.plant()?;
        Ok(store)
    }

    /// Has a task on the runtime open the replicas of the shards that the
    /// store's splits make, and plant their seeds once they are in place:
    /// opening a replica starts tasks, which only the runtime can. Where the
    /// runtime drives the replicas, it writes the seeds too.
    fn plant_sown(&self) {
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
            let course = Course::first(self.shared.layout.release());
            for shard in [ShardId::META, ShardId::FIRST] {
                self.shared.sow_founding(&empty(shard), &voters, course)?;
            }
        }
        self.shared.plant()?;
        self.shared.stands(ShardId::META)?;
        self.shared.stands(ShardId::FIRST)
    }

    /// Starts `shard`, the first shard of a new space, holding no key
    /// yet, with `voters` as its first members, on `course`, the one the shards
    /// of the cluster are on. Call it on one of the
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
        course: Course,
    ) -> Result<()> {
        self.shared
            .found(shard, &voters.into_iter().collect(), course)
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
        self.start(shard, self.load(shard))
    }

    /// The replica of `shard` as its home has it, on any thread.
    fn load(&self, shard: ShardId) -> Result<Loaded> {
        let home = self.layout.home(shard);
        let ground = Ground::new(home, self.nursery.clone(), self.heralds.clone());
        Loaded::read::<C>(&self.member, shard, ground)
    }

    /// Opens the replicas of `shards`, some at once where there are cores: but
    /// one after another where the runtime drives them. The caller holds
    /// `opening`. Tells why the first that did not open failed.
    fn open_all(&self, shards: Vec<ShardId>) -> Option<Error> {
        let hands = match C::DRIVE {
            Drive::Threads => most(),
            Drive::Runtime => NonZeroUsize::MIN,
        };
        // Whether one a split just made is whole, the replica of the shard that
        // split tells: that starts first.
        let (sown, grown): (Vec<_>, Vec<_>) = shards
            .into_iter()
            .partition(|shard| self.layout.home(*shard).is_sown());
        let order = grown.into_iter().chain(sown).collect();
        let load = |shard| Ok::<_, Infallible>((shard, self.load(shard)));
        let Ok(loaded) = split(order, hands, load);
        // That starts tasks, which only a thread of the runtime can.
        loaded.into_iter().fold(None, |first, (shard, loaded)| {
            let failed = self.start(shard, loaded).err();
            first.or(failed)
        })
    }

    /// Starts the replica of `shard` that was `loaded` and adds it to the
    /// store, or notes that it failed. The caller holds `opening`, or noted
    /// that it opens it.
    fn start(&self, shard: ShardId, loaded: Result<Loaded>) -> Result<Arc<Replica<C>>> {
        let started = loaded.and_then(|loaded| self.run(loaded));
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

    fn run(&self, loaded: Loaded) -> Result<Arc<Replica<C>>> {
        let shard = loaded.shard();
        let replica = Arc::new(Replica::start(
            &self.member,
            (loaded, |parent, index| {
                if self.layout.has_run(shard) {
                    return false;
                }
                let parent = self.replicas.lock().get(&parent).cloned();
                parent.is_some_and(|parent| parent.first_applies(index))
            }),
            &self.settings,
            self.reach.clone(),
        )?);
        if replica.lost().is_none() {
            // It held all of its shard before it stopped.
            self.layout.home(shard).mended()?;
        }
        if replica.is_initialized() {
            self.layout.ran(shard)?;
        }
        drop(self.replicas.lock().insert(shard, Arc::clone(&replica)));
        self.tell();
        Ok(replica)
    }

    /// Has whoever waits in `opened` look again.
    fn tell(&self) {
        let _told = self.opened.lock().send_if_modified(|count| {
            *count = count.wrapping_add(1);
            true
        });
    }

    /// Opens the replica of `shard`, which a split that applied here makes, or
    /// waits until another task did: it cannot open before this node's disk
    /// holds the split or its seed is written, which may come after the
    /// split applied.
    ///
    /// # Errors
    ///
    /// When a seed cannot be planted, and [`Error::Down`] when the replica does
    /// not run.
    async fn grown(&self, shard: ShardId) -> Result<()> {
        let mut told = self.opened.lock().subscribe();
        self.plant()?;
        while self.awaits(shard) && told.changed().await.is_ok() {}
        self.stands(shard)
    }

    /// Whether the replica of `shard` is still to open on the state a split
    /// made.
    fn awaits(&self, shard: ShardId) -> bool {
        // Whoever opens it holds this until it is there.
        let _opening = self.opening.lock();
        self.stands(shard).is_ok() && self.nursery.awaits(shard)
    }

    /// Sows `state` as the first state of its shard, whose log starts
    /// with `voters` as its members, and which begins on `course`. The caller
    /// holds `opening`.
    fn sow_founding(
        &self,
        state: &ShardState,
        voters: &BTreeMap<NodeId, Peer>,
        course: Course,
    ) -> Result<()> {
        if voters.is_empty() {
            return Err(Error::NoVoters);
        }
        let members = Members::new(voters.keys().copied().collect(), BTreeSet::new());
        let held = Held::founding(course, Index::new(1), members, voters.clone());
        self.layout.sow_state(state.shard().id(), &held, state)
    }

    /// Starts `shard` with `voters`, as [`Store::found_shard`] says.
    fn found(&self, shard: Shard, voters: &BTreeMap<NodeId, Peer>, course: Course) -> Result<()> {
        let id = shard.id();
        {
            let _opening = self.opening.lock();
            self.stands(id)?;
            let held = self.replicas.lock().get(&id).cloned();
            if held.is_some_and(|replica| replica.is_initialized()) {
                return Err(Error::Initialized);
            }
            self.sow_founding(&founded(shard), voters, course)?;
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
        for (shard, origin) in self.nursery.unseeded() {
            self.attempt(shard, || self.open_unseeded(shard, origin));
        }
        for (shard, seed) in self.layout.seeds()? {
            self.attempt(shard, || self.plant_one(shard, seed));
        }
        self.tell();
        Ok(())
    }

    /// Has `plant` open the replica of `shard`, unless it failed just now, and
    /// notes if it fails.
    fn attempt(&self, shard: ShardId, plant: impl FnOnce() -> Result<()>) {
        let now = Moment::<C>::now();
        if !self.ward.lock().admits(shard, now) {
            return;
        }
        if let Err(error) = plant() {
            self.ward.lock().fails(shard, error.to_string(), now);
        }
    }

    /// Opens the replica of `shard`, which the split `origin` made, on the state it
    /// kept in the nursery, while its seed is being written: a new shard as
    /// large as may be answers at once. It waits for the seed where the
    /// replica is to keep its keys in pages, or has a state of its own. The
    /// caller holds `opening`.
    fn open_unseeded(&self, shard: ShardId, origin: Origin) -> Result<()> {
        let home = self.layout.home(shard);
        if !self.nursery.opens(shard, &home) || !self.vacate(shard)? {
            return Ok(());
        }
        home.unseeded(origin)?;
        let _replica: Arc<Replica<C>> = self.open(shard)?;
        Ok(())
    }

    /// Whether the replica of `shard` is to open on the first state a split
    /// made: unless it holds a state already, or was left out since. An empty
    /// replica that mail opened is stopped first. The caller holds `opening`.
    fn vacate(&self, shard: ShardId) -> Result<bool> {
        let open = self.replicas.lock().get(&shard).cloned();
        let Some(replica) = open else {
            return Ok(!self.layout.home(shard).is_cleared());
        };
        if replica.is_initialized() || replica.left() != Left::Never {
            return Ok(false);
        }
        drop(self.replicas.lock().remove(&shard));
        replica.shutdown(Stop::Cleanly)?;
        Ok(true)
    }

    /// Plants `seed` as the first state of `shard` and opens its replica,
    /// unless the replica already holds a state: one that opened on it
    /// before it was written keeps it as its own. It opens on the state the
    /// split kept in the nursery, if it kept one and the seed is the
    /// replica's snapshot. The caller holds `opening`.
    fn plant_one(&self, shard: ShardId, seed: Seed) -> Result<()> {
        if !self.vacate(shard)? {
            self.nursery.forget(shard);
            let open = self.replicas.lock().get(&shard).cloned();
            if let Some(replica) = open {
                replica.seed()?;
            }
            return self.layout.discard(shard);
        }
        match seed {
            Seed::Encoded => {
                if self.layout.plant_snapshot(shard)? == Planted::Held {
                    self.nursery.forget(shard);
                }
            }
            Seed::Paged => {
                if self.nursery.plant_pages(shard)? == Planted::Held {
                    self.nursery.forget(shard);
                    self.layout.plant_pages(shard, Sown::Seed, disk::rename)?;
                }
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
                continue;
            }
            if replica.astray() {
                self.layout.home(replica.shard_id()).stray()?;
            }
            self.bury(replica, None);
        }
        for replica in held.iter().filter(|replica| replica.runs()) {
            let home = self.layout.home(replica.shard_id());
            if replica.is_replaceable() && home.is_spoilt()? {
                self.bury(replica, Some(&Error::Spoilt));
            }
        }
        let down: Vec<_> = self.ward.lock().down().map(|(shard, _)| shard).collect();
        for shard in down {
            if self.layout.home(shard).lacks_state() {
                // It opens once the split that made it applies again.
                continue;
            }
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
        if self.layout.home(shard).lacks_state() {
            return Err(Error::NoReplica { shard });
        }
        self.open(shard)
    }
}

/// Opens the replicas of the shards that `shared`'s splits make, and plants
/// their seeds, each time `sown` says that one is to open or a seed is in
/// place, until the store closes. Should planting fail, the next call that
/// plants seeds tries again: a message to a shard the node does not hold yet,
/// or a split.
async fn plant_when_sown<C: Config, T: Transport>(
    weak: Weak<Shared<C, T>>,
    mut sown: <<C::Runtime as AsyncRuntime>::Watch as Watch>::Receiver<u64>,
) {
    while sown.changed().await.is_ok() {
        let Some(shared) = weak.upgrade() else {
            return;
        };
        let _planted = shared.plant();
        if C::DRIVE == Drive::Runtime {
            // The shards go on meanwhile, as they do beside a thread.
            let seeding = shared.settings.election().end;
            drop(shared);
            C::Runtime::sleep(seeding).await;
            if let Some(rested) = weak.upgrade() {
                rested.nursery.write_later();
            }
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
        course: Course,
    ) -> Result<()> {
        self.shared
            .found(shard, &voters.into_iter().collect(), course)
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
        self.shared.grown(right).await?;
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
