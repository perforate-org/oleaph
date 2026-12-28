//! The client over the network: it learns where the shards are from any
//! node, and finds each shard's leader by following the leaders replicas
//! name. It reads a Byzantine fault tolerant shard from its committee, and
//! believes only what one member proves or enough members answer alike. It
//! takes the committee from the shard's charter on, never from the node
//! that tells where the shards are.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::ops::RangeInclusive;
use std::sync::Arc;
#[cfg(feature = "bft")]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use oleaph_consensus::{NodeId, Peer};
#[cfg(feature = "bft")]
use oleaph_crypto::Principal;
use oleaph_graph::Vgp;
use oleaph_meta::keepers::Layouts;
use oleaph_meta::{Assurance, Durability, Gateway, JudgeNode, Mix, Registry, Space, SpaceName};
use oleaph_shard::{Shard, ShardId, ShardMap, SpaceId};
#[cfg(feature = "bft")]
use oleaph_storage::Version;
use oleaph_storage::group::Slots;
use oleaph_storage::{Allowance, AppName, Deadline, Editions, Searchable, Span, TxnId};
use parking_lot::Mutex;

#[cfg(feature = "bft")]
use self::agree::Tally;
#[cfg(feature = "bft")]
use self::anchor::{Anchor, Checks, Following};
#[cfg(feature = "bft")]
use self::batch::{Batching, Joined, Taken, Turn, yielded};
use self::fast::Fasts;
#[cfg(feature = "bft")]
use self::hand::{Absent, Budget, Hearing, Keepers, Usual, Write, hand_on, settle};
#[cfg(feature = "bft")]
use self::signs::{Signs, proposed};
#[cfg(feature = "bft")]
use self::tenant::{Home, Homes, Lodging};
use crate::across::Mixed;
#[cfg(feature = "bft")]
use crate::proved::{self, Provers};
#[cfg(feature = "bft")]
use crate::remote::Progress;
use crate::remote::{Call, JUDGE_PATIENCE, Judging, Placed, Reply, Request, Takes};
use crate::shards::reach::{Reach, Unheard, mapped, mapped_patiently};
use crate::shards::time::Time;
use crate::shards::untold::Untold;
use crate::shards::{Ended, Shards, Witnesses};
#[cfg(feature = "bft")]
use crate::signed::{STATUS_PAUSE, Signer, moment};
#[cfg(feature = "bft")]
use crate::terms::claim;
#[cfg(feature = "bft")]
use oleaph_bft::{
    Addressee, Certified, Credits, Listed, Onward, Succession, Tenancy, Tenant, Vouched, Vouchers,
    dag::Weight,
};
#[cfg(feature = "bft")]
use oleaph_meta::global::{Finding, Found, Standing, Step};
#[cfg(feature = "bft")]
use oleaph_storage::{MessageId, Window};

#[cfg(feature = "bft")]
mod agree;
#[cfg(feature = "bft")]
mod anchor;
#[cfg(feature = "bft")]
mod batch;
#[cfg(feature = "bft")]
mod carry;
#[cfg(feature = "bft")]
pub use self::carry::{Carriage, Carried, Uncarried};
mod fast;
#[cfg(feature = "bft")]
mod hand;
#[cfg(feature = "bft")]
mod serving;
#[cfg(feature = "bft")]
mod signs;
#[cfg(feature = "bft")]
mod tenant;
#[cfg(feature = "bft")]
pub use self::tenant::{Unopened, Unresolved};

/// How long a client waits for a call on a shard, retries included.
const CALL_TIMEOUT: Duration = Duration::from_secs(3);

/// The same, for a call that takes long: twice what the most fuel a space
/// lets a read burn takes on a machine that runs it four at a time.
const RUN_TIMEOUT: Duration = Duration::from_secs(10);

/// How many nodes a client tries before it gives up on a call.
const ROUTE_TRIES: usize = 30;

/// How long a client waits before it tries a node no one named.
const ROUTE_BACKOFF: Duration = Duration::from_millis(50);

/// How long a client waits for one member of a committee before it asks
/// another in its place.
const ASK_TIMEOUT: Duration = Duration::from_secs(1);

/// How many times a client asks a committee whether it sits still before
/// it gives up on a call, [`STATUS_PAUSE`] apart.
#[cfg(feature = "bft")]
const CHECK_TRIES: usize = 10;

/// A client of a cluster, reached through `R` on the runtime `T`.
#[derive(Debug)]
pub struct Client<R, T> {
    reach: R,
    time: T,
    known: Mutex<Known>,
    /// The node this client runs in, if any: the one it asks first.
    beside: Option<NodeId>,
    /// The high half of every transaction id: no other client's.
    origin: u64,
    /// The low half of the last transaction id.
    txns: AtomicU64,
    /// Its writes on the fast path.
    fasts: Fasts,
    /// How many judged searches this client sent a judge.
    judged: AtomicU64,
    /// The shards it has yet to tell of transactions it committed.
    untold: Untold,
    /// Which writes to Byzantine fault tolerant shards this client signs,
    /// and as whom.
    #[cfg(feature = "bft")]
    signs: Signs,
    /// How many writes it handed to Byzantine fault tolerant committees:
    /// each goes to the members from the next one on, so that every
    /// member carries writes in its blocks, not the first ones alone.
    #[cfg(feature = "bft")]
    turns: AtomicUsize,
    /// How often it may still hand a write that did not settle to one
    /// more member.
    #[cfg(feature = "bft")]
    hands: Budget,
    /// How long its writes to each such shard take to settle.
    #[cfg(feature = "bft")]
    usual: Usual,
    /// The members it could not reach lately.
    #[cfg(feature = "bft")]
    absent: Absent,
    /// Its writes to each Byzantine fault tolerant shard that wait to be
    /// signed.
    #[cfg(feature = "bft")]
    batching: Batching,
    /// What this client keeps to believe one member's proofs.
    #[cfg(feature = "bft")]
    provers: Mutex<Provers>,
    /// Which call checks that a shard's committee sits still.
    #[cfg(feature = "bft")]
    checks: Checks,
    /// The global meta shard it finds spaces in, if any.
    #[cfg(feature = "bft")]
    global: Option<ShardId>,
    /// The directory of the spaces that share shards, if any.
    #[cfg(feature = "bft")]
    directory: Option<ShardId>,
}

/// What a client knows of the cluster.
#[derive(Debug)]
struct Known {
    /// Each space, by name.
    spaces: BTreeMap<SpaceName, Space>,
    /// The pairs of spaces given leave to mix.
    mixes: BTreeSet<Mix>,
    /// The map of each space whose shards this client knows.
    maps: BTreeMap<SpaceId, ShardMap>,
    /// The digest of the version of each app installed, and what a
    /// call may use, by space.
    apps: BTreeMap<SpaceId, (BTreeMap<AppName, Editions>, Allowance)>,
    peers: BTreeMap<NodeId, Peer>,
    /// The node that last answered for each shard.
    leaders: BTreeMap<ShardId, NodeId>,
    /// The shards of the Byzantine fault tolerant spaces a region meta
    /// told of: where their keys may be, and nothing of who keeps them.
    claimed: BTreeSet<ShardId>,
    /// Where each Byzantine fault tolerant shard stands that a charter, or
    /// the global meta shard's committee, vouches for.
    #[cfg(feature = "bft")]
    anchors: BTreeMap<ShardId, Anchor>,
    /// Where each space that shares a shard is, by the shard this client
    /// routes it by, which no one else knows.
    #[cfg(feature = "bft")]
    homes: Homes,
    /// The spaces of those shards: no region meta says what they are.
    vouched: BTreeSet<SpaceId>,
    /// The replicas of each shard whose space takes writes on the
    /// fast path.
    fast: BTreeMap<ShardId, BTreeSet<NodeId>>,
    /// The replicas of each shard the registry places.
    placed: BTreeMap<ShardId, BTreeSet<NodeId>>,
    /// Who keeps which piece of the chunks of crash fault tolerant
    /// spaces.
    layouts: Arc<Layouts>,
    /// The nodes that serve Redis clients, and where.
    gateways: Vec<Gateway>,
    /// The nodes that run a judge.
    judges: Vec<NodeId>,
    /// How each space declared searchable is.
    searchable: BTreeMap<SpaceId, Searchable>,
}

impl Known {
    /// Where each node listens that `shard` may be asked of: the members
    /// of its committee, when a charter or the global meta shard vouches
    /// for one, or else every node a region meta tells of. `None` for a
    /// Byzantine fault tolerant shard nothing but a region meta tells of:
    /// nobody the client believes keeps it. Nor does anyone keep one that
    /// only this client routes by.
    fn keepers(&self, shard: ShardId) -> Option<&BTreeMap<NodeId, Peer>> {
        #[cfg(feature = "bft")]
        if self.homes.of(shard).is_some() {
            return None;
        }
        #[cfg(feature = "bft")]
        if let Some(anchor) = self.anchors.get(&shard) {
            return Some(anchor.standing().peers());
        }
        (!self.claimed.contains(&shard)).then_some(&self.peers)
    }

    /// Whether a region meta's word on `space`, named `name`, counts:
    /// not when a charter or the global meta shard named either.
    fn hears(&self, name: &SpaceName, space: SpaceId) -> bool {
        let named = self.spaces.get(name).map(Space::id);
        !self.vouched.contains(&space) && named.is_none_or(|id| !self.vouched.contains(&id))
    }

    /// The `attempt`th node to try for `shard`: the one that answered for
    /// it last, or else `first`, if it may be asked, then each of its
    /// [keepers](Known::keepers) in turn.
    fn guess(
        &self,
        shard: ShardId,
        attempt: usize,
        first: Option<NodeId>,
    ) -> Option<(NodeId, Peer)> {
        let peers = self.keepers(shard)?;
        let last = self.leaders.get(&shard).copied();
        let last = last.or_else(|| first.filter(|id| peers.contains_key(id)));
        let (id, peer) = if let Some(id) = last.as_ref().filter(|_| attempt == 0) {
            (id, peers.get(id)?)
        } else {
            let turn = attempt.checked_rem(peers.len())?;
            peers.iter().nth(turn)?
        };
        Some((*id, peer.clone()))
    }

    /// Forgets that `id` answered for `shard` last, as it did not answer
    /// now: the next call on the shard would wait for it first.
    fn forget_leader(&mut self, shard: ShardId, id: NodeId) {
        if self.leaders.get(&shard) == Some(&id) {
            let _forgotten = self.leaders.remove(&shard);
        }
    }

    /// Where `id` listens, as a region meta tells, or as a member of a
    /// committee the client believes.
    fn peer(&self, id: NodeId) -> Option<&Peer> {
        let peer = self.peers.get(&id);
        #[cfg(feature = "bft")]
        let peer = peer.or_else(|| self.anchors.values().find_map(|anchor| anchor.peer(id)));
        peer
    }

    /// Every node [`Known::peer`] knows.
    fn everyone(&self) -> BTreeMap<NodeId, Peer> {
        #[cfg(feature = "bft")]
        let mut everyone: BTreeMap<_, _> = self
            .anchors
            .values()
            .flat_map(|anchor| anchor.standing().peers().clone())
            .collect();
        #[cfg(not(feature = "bft"))]
        let mut everyone = BTreeMap::new();
        everyone.extend(self.peers.clone());
        everyone
    }

    /// Routes the Byzantine fault tolerant space `map` maps, named
    /// `name`, by the map, whose shards stand as `standings` say.
    #[cfg(feature = "bft")]
    fn keep(&mut self, name: &SpaceName, map: ShardMap, standings: BTreeMap<ShardId, Standing>) {
        let space = Space::new(map.space(), Assurance::Bft);
        let _named = self.spaces.insert(name.clone(), space);
        self.hold(map, standings);
    }

    /// Routes a Byzantine fault tolerant space by `map`, whose shards
    /// stand as `standings` say.
    #[cfg(feature = "bft")]
    fn hold(&mut self, map: ShardMap, standings: BTreeMap<ShardId, Standing>) {
        let id = map.space();
        let _vouched = self.vouched.insert(id);
        let _mapped = self.maps.insert(id, map);
        for (shard, standing) in standings {
            self.believe(Anchor::new(shard, standing));
        }
    }

    /// Routes the space named `name`, which `home` holds, by a shard of
    /// its own that only this client knows: its id here, the same for as
    /// long as the name is that space's.
    #[cfg(feature = "bft")]
    fn house(&mut self, name: &SpaceName, home: Home) -> Option<SpaceId> {
        let known = self.spaces.get(name).map(Space::id);
        let map = self.homes.house(&self.maps, known, home)?;
        let id = map.space();
        self.keep(name, map, BTreeMap::new());
        Some(id)
    }

    /// The Byzantine fault tolerant shards mapped: the space of each,
    /// and its committee.
    #[cfg(feature = "bft")]
    fn committees(&self) -> BTreeMap<ShardId, (SpaceId, BTreeSet<NodeId>)> {
        let shards = self.maps.values().flat_map(ShardMap::iter);
        shards
            .filter_map(|shard| {
                let committee = self.anchors.get(&shard.id())?.committee();
                Some((shard.id(), (shard.space(), committee)))
            })
            .collect()
    }

    /// The names of the spaces a charter or the global meta shard
    /// vouches for.
    #[cfg(feature = "bft")]
    fn vouched_names(&self) -> Vec<SpaceName> {
        let named = self.spaces.iter();
        let vouched = named.filter(|(_, space)| self.vouched.contains(&space.id()));
        vouched.map(|(name, _)| name.clone()).collect()
    }

    /// Believes a shard stands where `anchor` says, unless the client
    /// followed it further already.
    #[cfg(feature = "bft")]
    fn believe(&mut self, anchor: Anchor) {
        let anchor = match self.anchors.get(&anchor.shard()) {
            Some(known) if known.past(&anchor) => return,
            Some(known) => anchor.knowing(known),
            None => anchor,
        };
        drop(self.anchors.insert(anchor.shard(), anchor));
    }
}

impl<R: Reach, T: Time> Client<R, T> {
    /// A client that first asks `entry` where the shards are; until it
    /// learns, it knows the default space as a new cluster holds it.
    /// `origin`
    /// is a number no other client of the cluster uses: it tells this
    /// client's transactions from theirs.
    #[must_use]
    pub fn new(reach: R, time: T, entry: BTreeMap<NodeId, Peer>, origin: u64) -> Self {
        Self {
            reach,
            time,
            known: Mutex::new(Known {
                spaces: BTreeMap::from([(SpaceName::default_name(), Space::founding())]),
                mixes: BTreeSet::new(),
                maps: BTreeMap::from([(SpaceId::DEFAULT, ShardMap::new())]),
                apps: BTreeMap::new(),
                peers: entry,
                leaders: BTreeMap::new(),
                claimed: BTreeSet::new(),
                #[cfg(feature = "bft")]
                anchors: BTreeMap::new(),
                #[cfg(feature = "bft")]
                homes: Homes::default(),
                vouched: BTreeSet::new(),
                fast: BTreeMap::new(),
                placed: BTreeMap::new(),
                layouts: Arc::default(),
                gateways: Vec::new(),
                judges: Vec::new(),
                searchable: BTreeMap::new(),
            }),
            beside: None,
            origin,
            txns: AtomicU64::new(0),
            fasts: Fasts::of(origin),
            judged: AtomicU64::new(0),
            untold: Untold::new(T::apart),
            #[cfg(feature = "bft")]
            signs: Signs::Nothing,
            #[cfg(feature = "bft")]
            turns: AtomicUsize::new(0),
            #[cfg(feature = "bft")]
            hands: Budget::default(),
            #[cfg(feature = "bft")]
            usual: Usual::default(),
            #[cfg(feature = "bft")]
            absent: Absent::default(),
            #[cfg(feature = "bft")]
            batching: Batching::default(),
            #[cfg(feature = "bft")]
            provers: Mutex::new(Provers::default()),
            #[cfg(feature = "bft")]
            checks: Checks::default(),
            #[cfg(feature = "bft")]
            global: None,
            #[cfg(feature = "bft")]
            directory: None,
        }
    }

    /// The client, running in node `me`, whose answers cost no round through
    /// the network: it asks that node before the others that keep a shard.
    #[must_use]
    pub const fn beside(mut self, me: NodeId) -> Self {
        self.beside = Some(me);
        self
    }

    /// The client, signing its writes to Byzantine fault tolerant shards
    /// as `signer`. Without one, a node writes for it, in the node's name.
    #[cfg(feature = "bft")]
    #[must_use]
    pub fn signing(mut self, signer: Signer) -> Self {
        self.signs = Signs::All(signer);
        self
    }

    /// The client, signing as `signer` its writes to the Byzantine fault
    /// tolerant shards that the node it runs in, which [`Client::beside`]
    /// names, does not keep. That node writes for it to those it keeps, in
    /// the node's name.
    #[cfg(feature = "bft")]
    #[must_use]
    pub fn signing_abroad(mut self, signer: Signer) -> Self {
        self.signs = Signs::Abroad(signer);
        self
    }

    /// Carries `carriage`, a span of a crash fault tolerant space's
    /// keys, into a Byzantine fault tolerant shard, signing each step of
    /// the import as this client's signer: the operator a feed of the
    /// shard's terms names. A span larger than one import holds, or than
    /// the carriage's pieces, is carried in pieces, one import each,
    /// asking the committee ahead of each to split the shard where the
    /// rest begins; what comes back is of the last piece.
    ///
    /// # Errors
    ///
    /// [`Uncarried`] when the shard imported into did not seal a piece:
    /// the pieces before it moved, and it and the rest stay.
    #[cfg(feature = "bft")]
    pub async fn carry(&self, carriage: &Carriage) -> Result<Carried, Uncarried> {
        carry::carry(self, carriage).await
    }

    /// Asks the committee of the Byzantine fault tolerant shard that
    /// holds `carriage`'s span to split it at `at`, a key of the span or
    /// its end, before the span is carried: so that a span too large for
    /// one import lands in several shards, one import each. The span must
    /// hold no key of the shard yet, and the signer must feed it. The
    /// members endorse the split as they next split the shard, and the
    /// registry their terms follow records it.
    ///
    /// # Errors
    ///
    /// [`Uncarried`] when the shard did not take the ask.
    #[cfg(feature = "bft")]
    pub async fn divide(&self, carriage: &Carriage, at: &[u8]) -> Result<(), Uncarried> {
        carry::divide(self, carriage, at).await
    }

    /// Has the Byzantine fault tolerant shard of `space` that holds
    /// `home` take the messages `messages` for it, which apps of another
    /// shard sent as `proof` shows: the proof of what they came to, for that
    /// shard to take, or `None` when they are to be brought again. It may
    /// show some of them alone: the others are to be brought again. The
    /// keys may have moved: when it does not come, the client finds the
    /// shards of `space` in the global meta shard again, and has the one
    /// that holds them now take it.
    #[cfg(feature = "bft")]
    pub async fn deliver(
        &self,
        (space, home): (SpaceId, &[u8]),
        messages: &BTreeSet<MessageId>,
        proof: Vec<u8>,
    ) -> Option<Certified> {
        let mut located = self.locate(space, home);
        loop {
            let came = match located {
                Some(shard) => {
                    let deliver = Call::Deliver(messages.clone(), proof.clone());
                    self.call(shard, deliver).await
                }
                None => None,
            };
            if let Some(Reply::Certified(bytes)) = came {
                return proved::decode(&bytes);
            }
            let found = self.trace(Finding::of(space)).await?;
            let Found::Shards { map, standings, .. } = found else {
                return None;
            };
            self.known.lock().hold(map, standings);
            let before = located;
            located = self.locate(space, home);
            if located == before {
                return None;
            }
        }
    }

    /// Every shard of every space as this client knows it, by
    /// space and then by key.
    #[must_use]
    pub fn shards(&self) -> Vec<Shard> {
        let known = self.known.lock();
        known
            .maps
            .values()
            .flat_map(ShardMap::iter)
            .cloned()
            .collect()
    }

    /// The space called `name`, as this client last learned the
    /// spaces; see [`Client::learn`].
    #[must_use]
    pub fn space(&self, name: &SpaceName) -> Option<SpaceId> {
        Some(self.known.lock().spaces.get(name)?.id())
    }

    /// The nodes that serve Redis clients, and where, as this client last
    /// learned them; see [`Client::learn`].
    #[must_use]
    pub fn gateways(&self) -> Vec<Gateway> {
        self.known.lock().gateways.clone()
    }

    /// Where node `node` listens, as this client last learned the nodes.
    #[must_use]
    pub fn peer(&self, node: NodeId) -> Option<Peer> {
        self.known.lock().peers.get(&node).cloned()
    }

    /// Leave for one transaction to span `one` and `other`, as this client
    /// last learned the leaves the registry gives; see
    /// [`Across::admit`](crate::Across::admit).
    #[must_use]
    pub fn mixed(&self, one: SpaceId, other: SpaceId) -> Option<Mixed> {
        let mix = Mix::new(one, other)?;
        self.known
            .lock()
            .mixes
            .contains(&mix)
            .then(|| Mixed::given(mix))
    }

    /// The nodes, and where each listens, as this client last learned
    /// them.
    #[must_use]
    pub fn peers(&self) -> BTreeMap<NodeId, Peer> {
        self.known.lock().peers.clone()
    }

    /// Asks one node after another where the shards are and which
    /// spaces there are, until one answers; whether one did.
    pub async fn learn(&self) -> bool {
        self.try_learn().await.is_ok()
    }

    /// As [`Client::learn`], and why no node answered.
    ///
    /// # Errors
    ///
    /// [`Unheard::Mismatched`] when a node is there and cannot talk to this
    /// client, of the first such; otherwise [`Unheard::Silent`].
    pub async fn try_learn(&self) -> Result<(), Unheard> {
        self.learn_from(self.peers()).await
    }

    /// As [`Client::try_learn`], asking the nodes again for some seconds
    /// while none answers, as those of a cluster that just started do not at
    /// once.
    ///
    /// # Errors
    ///
    /// As [`Client::try_learn`].
    pub async fn learn_patiently(&self) -> Result<(), Unheard> {
        let reached = (&self.reach, &self.time);
        let (registry, all) = mapped_patiently(reached, self.peers(), CALL_TIMEOUT).await?;
        self.adopt(registry, all);
        Ok(())
    }

    /// Asks one of `peers` after another where the shards are and which
    /// spaces there are, until one answers, or why none did.
    async fn learn_from(&self, peers: BTreeMap<NodeId, Peer>) -> Result<(), Unheard> {
        let asked = mapped((&self.reach, &self.time), peers, CALL_TIMEOUT);
        let (registry, all) = asked.await?;
        self.adopt(registry, all);
        Ok(())
    }

    /// The client, finding spaces by name in `shard`, the global meta
    /// shard, which stands as `standing` says: as its charter has it, or
    /// further on; see [`Client::find`].
    #[cfg(feature = "bft")]
    #[must_use]
    pub fn finding(mut self, shard: ShardId, standing: Standing) -> Self {
        self.global = Some(shard);
        self.known.lock().believe(Anchor::new(shard, standing));
        self
    }

    /// The client, finding by name the spaces that share shards in
    /// `directory`, which stands as `standing` says: as its charter has it,
    /// or further on. It reads and writes those on the shards it is told of
    /// by [`Client::sharing`].
    ///
    /// Anyone may open a space there under a name none goes by there. A
    /// name the client was given a charter of, or finds in the global meta
    /// shard, is what those say; the directory goes before a region meta.
    #[cfg(feature = "bft")]
    #[must_use]
    pub fn listing(mut self, directory: ShardId, standing: Standing) -> Self {
        self.directory = Some(directory);
        self.sharing(directory, standing)
    }

    /// The client, believing the committee of `shard`, which many spaces
    /// share, and which stands as `standing` says: as its charter has it, or
    /// further on.
    #[cfg(feature = "bft")]
    #[must_use]
    pub fn sharing(self, shard: ShardId, standing: Standing) -> Self {
        self.known.lock().believe(Anchor::new(shard, standing));
        self
    }

    /// Opens a space named `name` that shares a shard with others, as
    /// this client's signer's, and has its shard hold it: its id here, which
    /// may be read and written at once. One this signer opened before under
    /// the name is told as if it were new.
    ///
    /// # Errors
    ///
    /// [`Unopened`]; after [`Unopened::Pending`] or [`Unopened::Unanswered`]
    /// it may be open still, and asking again tells.
    #[cfg(feature = "bft")]
    pub async fn open(&self, name: &SpaceName) -> Result<SpaceId, Unopened> {
        Lodging::new(self).open(name).await
    }

    /// Opens a space named `name` that shares a shard with others for
    /// `owner`, whose it then is, and has its shard hold it. One that `owner`
    /// has under the name is told as if it were new.
    ///
    /// # Errors
    ///
    /// As [`open`](Client::open).
    #[cfg(feature = "bft")]
    pub async fn open_for(&self, name: &SpaceName, owner: Principal) -> Result<(), Unopened> {
        Lodging::new(self).open_for(name, owner).await
    }

    /// Erases the space named `name`, which this client's signer opened,
    /// and all it holds, for good. Its shard does so a little later, and the
    /// name is free again after.
    ///
    /// # Errors
    ///
    /// [`Unopened`].
    #[cfg(feature = "bft")]
    pub async fn erase(&self, name: &SpaceName) -> Result<(), Unopened> {
        Lodging::new(self).erase(name).await
    }

    /// Moves the space named `name` to the shard `to`, which others
    /// share, as this client's signer, a steward of the directory. It holds
    /// the space there once this returns.
    ///
    /// # Errors
    ///
    /// [`Unopened`]; asked again, it goes on where it stopped.
    #[cfg(feature = "bft")]
    pub async fn rehouse(&self, name: &SpaceName, to: ShardId) -> Result<(), Unopened> {
        Lodging::new(self).rehouse(name, to).await
    }

    /// Has the shard `to` hold the space named `name` alone from now on,
    /// as this client's signer, a steward of the directory: a shard that
    /// holds no other. It holds the space, with all it held elsewhere,
    /// once this returns.
    ///
    /// # Errors
    ///
    /// [`Unopened`]; asked again, it goes on where it stopped.
    #[cfg(feature = "bft")]
    pub async fn reserve(&self, name: &SpaceName, to: ShardId) -> Result<(), Unopened> {
        Lodging::new(self).reserve(name, to).await
    }

    /// Has the directory ask the committee of the shard `beside` to found the
    /// shard `new` on its nodes, for the space named `name` alone, as this
    /// client's signer, a steward of the directory. The space moves there
    /// once the nodes, whose operators have to let them, founded it, which this
    /// does not wait for.
    ///
    /// # Errors
    ///
    /// [`Unopened`].
    #[cfg(feature = "bft")]
    pub async fn found_for(
        &self,
        name: &SpaceName,
        (new, beside): (ShardId, ShardId),
    ) -> Result<(), Unopened> {
        Lodging::new(self).found_for(name, (new, beside)).await
    }

    /// Brings `tenant`, which `directory` is moving, to where it goes, with
    /// all it holds, whoever asked for the move. The shard there holds it once
    /// this returns; one that moves nowhere stays.
    ///
    /// # Errors
    ///
    /// [`Unopened`]; asked again, it goes on where it stopped.
    #[cfg(feature = "bft")]
    pub async fn convey(&self, directory: ShardId, tenant: Tenant) -> Result<(), Unopened> {
        let lodging = Lodging::new(self);
        lodging.convey(directory, tenant, None).await
    }

    /// Tells the shard of the space named `name`, whose spaces pay
    /// this client's signer, that `paid` was paid for it in all since it was
    /// opened. Telling it the same again changes nothing.
    ///
    /// # Errors
    ///
    /// [`Unopened`]; asked again, it goes on where it stopped.
    #[cfg(feature = "bft")]
    pub async fn pay(&self, name: &SpaceName, paid: Credits) -> Result<(), Unopened> {
        Lodging::new(self).pay(name, paid).await
    }

    /// What the shard of the space named `name`, which others share,
    /// keeps of it: what it used, what it holds and what was paid for it. And
    /// which shard that is.
    ///
    /// # Errors
    ///
    /// [`Unopened`].
    #[cfg(feature = "bft")]
    pub async fn tenancy(&self, name: &SpaceName) -> Result<(ShardId, Tenancy), Unopened> {
        Lodging::new(self).tenancy(name).await
    }

    /// The client, routing the Byzantine fault tolerant space
    /// `space`, named `name`, to `shard`, which holds every key of it
    /// and stands as `standing` says: as its charter has it, or further
    /// on. The client believes the committee there, and each that
    /// succeeds it, and no region meta, about the space.
    #[cfg(feature = "bft")]
    #[must_use]
    pub fn anchored(
        self,
        name: &SpaceName,
        (space, shard): (SpaceId, ShardId),
        standing: Standing,
    ) -> Self {
        // The meta shard's id alone makes no map: it holds no space.
        if let Some(map) = ShardMap::from_shards(space, [Shard::whole(space, shard)]) {
            let standings = BTreeMap::from([(shard, standing)]);
            self.known.lock().keep(name, map, standings);
        }
        self
    }

    /// Whether `name` is a Byzantine fault tolerant space this client
    /// only knows from a region meta, with no charter or global meta shard
    /// to vouch for its committee: it neither reads nor writes one.
    #[must_use]
    pub fn unanchored(&self, name: &SpaceName) -> bool {
        let known = self.known.lock();
        known.spaces.get(name).is_some_and(|space| {
            space.assurance() == Assurance::Bft && known.hears(name, space.id())
        })
    }

    /// The space called `name`, as [`Client::space`] has it, unless
    /// it is [unanchored](Client::unanchored): one this client may read and
    /// write by what it last learned.
    #[must_use]
    pub fn usable(&self, name: &SpaceName) -> Option<SpaceId> {
        self.space(name).filter(|_| !self.unanchored(name))
    }

    /// Where each Byzantine fault tolerant shard this client believes a
    /// committee of stands, as far as it followed it: what a later client
    /// may start from in the place of the shard's charter.
    #[cfg(feature = "bft")]
    #[must_use]
    pub fn standings(&self) -> BTreeMap<ShardId, Standing> {
        let known = self.known.lock();
        known
            .anchors
            .iter()
            .map(|(shard, anchor)| (*shard, anchor.standing().clone()))
            .collect()
    }

    /// Where the space named `name` lives, as the global meta shard's
    /// committee proves, or as enough of its members say alike: `None`
    /// when the client finds in no global meta shard, or its members do
    /// not answer. The client follows the global meta shard's committee
    /// from its charter on, through each succession the committee before
    /// signed.
    #[cfg(feature = "bft")]
    pub async fn find(&self, name: &SpaceName) -> Option<Found> {
        self.trace(Finding::new(name.clone())).await
    }

    /// Where `finding` leads in the global meta shard, as [`Client::find`].
    #[cfg(feature = "bft")]
    async fn trace(&self, mut finding: Finding) -> Option<Found> {
        let shard = self.global?;
        let committee = self.follow(shard).await?.committee();
        let at = self.version(shard, &committee).await?;
        loop {
            let value = self.held((shard, &committee), at, finding.key()).await?;
            match finding.read(value.as_deref()).ok()? {
                Step::Read(next) => finding = next,
                Step::Found(found) => return Some(found),
                _ => return None,
            }
        }
    }

    /// A version that `shard`, which `committee` keeps, reached.
    #[cfg(feature = "bft")]
    async fn version(&self, shard: ShardId, committee: &BTreeSet<NodeId>) -> Option<Version> {
        let Reply::Begun { at, .. } = self.read(committee, Call::Begin, shard).await? else {
            return None;
        };
        Some(at)
    }

    /// What `shard`, which `committee` keeps, held at version `at` under
    /// `key`, or `None` when its members do not answer.
    #[cfg(feature = "bft")]
    async fn held(
        &self,
        (shard, committee): (ShardId, &BTreeSet<NodeId>),
        at: Version,
        key: Vec<u8>,
    ) -> Option<Option<Vec<u8>>> {
        let Reply::Value(value) = self.read(committee, Call::Get { at, key }, shard).await? else {
            return None;
        };
        Some(value)
    }

    /// Finds the space named `name` in the global meta shard, as
    /// [`Client::find`] does, and routes it from now on: to the shard and
    /// committee that keep a Byzantine fault tolerant space, or as the
    /// region meta of a crash fault tolerant space's operator maps it.
    /// One the global meta shard does not name, or that this client finds
    /// in none, it looks for in the [directory](Client::listing) of those
    /// that share shards. Its id, or `None` when nothing found leads to it:
    /// no space goes by the name, its operator has not said where its
    /// region meta listens, or no node of it answers with the space.
    #[cfg(feature = "bft")]
    pub async fn learn_named(&self, name: &SpaceName) -> Option<SpaceId> {
        if self.global.is_some() {
            let found = self.find(name).await?;
            if found != Found::Unnamed {
                return self.take_up(name, found).await;
            }
        }
        Lodging::new(self).lodged(name).await.ok()?
    }

    /// The space named `name`, by what this client believes most: the
    /// charter it was given of it, or the global meta shard, if it finds in
    /// one, or the [directory](Client::listing) of the spaces that share
    /// shards, if it was given one, or, of a crash fault tolerant one neither names, the region
    /// meta it learned the shards from. That one it asks again about a
    /// name it does not know, as of a space made since.
    ///
    /// # Errors
    ///
    /// [`Unresolved`].
    #[cfg(feature = "bft")]
    pub async fn resolve(&self, name: &SpaceName) -> Result<SpaceId, Unresolved> {
        let mut known = self.known.lock().spaces.get(name).copied();
        if let Some(space) = known
            && self.known.lock().vouched.contains(&space.id())
        {
            return Ok(space.id());
        }
        if self.global.is_some() {
            // A registry that does not answer may name it otherwise than
            // the region meta does.
            let found = self.find(name).await.ok_or(Unresolved::Unanswered)?;
            if found != Found::Unnamed {
                let taken = self.take_up(name, found).await;
                return taken.ok_or(Unresolved::Unnamed);
            }
        }
        if let Some(id) = Lodging::new(self).lodged(name).await? {
            return Ok(id);
        }
        if known.is_none() {
            // The global registry, if there is one, answered that it does
            // not name it: a region meta that says nothing adds nothing.
            if !self.learn().await && self.global.is_none() {
                return Err(Unresolved::Unanswered);
            }
            known = self.known.lock().spaces.get(name).copied();
        }
        let space = known.ok_or(Unresolved::Unnamed)?;
        match space.assurance() {
            Assurance::Cft => Ok(space.id()),
            Assurance::Bft | _ => Err(Unresolved::Unanchored),
        }
    }

    /// Routes the space named `name` as `found` says; its id, or
    /// `None` when that leads nowhere.
    #[cfg(feature = "bft")]
    async fn take_up(&self, name: &SpaceName, found: Found) -> Option<SpaceId> {
        match found {
            Found::Shards {
                space,
                map,
                standings,
            } => {
                self.known.lock().keep(name, map, standings);
                Some(space)
            }
            Found::Region {
                space,
                region: Some(region),
                ..
            } => {
                if self.learn_from(region.entries().clone()).await.is_err() {
                    return None;
                }
                (self.space(name)? == space).then_some(space)
            }
            Found::Region { .. } | Found::Unnamed | _ => None,
        }
    }

    /// Finds the Byzantine fault tolerant space of `held`, a shard
    /// that no longer holds what this client asked of it, again by the
    /// name this client found it by, so that it routes by the shards that
    /// keep it now; whether it found it again.
    #[cfg(feature = "bft")]
    async fn found_again(&self, held: &Shard) -> bool {
        let name = self.name_of(held.space());
        match name {
            Some(name) => self.learn_named(&name).await.is_some(),
            None => false,
        }
    }

    /// The name this client found `space` by, if a committee keeps it.
    #[cfg(feature = "bft")]
    fn name_of(&self, space: SpaceId) -> Option<SpaceName> {
        let its = |held: &Space| held.id() == space && held.assurance() == Assurance::Bft;
        self.known
            .lock()
            .spaces
            .iter()
            .find_map(|(name, held)| its(held).then(|| name.clone()))
    }

    /// Where the Byzantine fault tolerant shard `shard` stands, followed on
    /// from where this client last knew it to the newest epoch its members
    /// tell of, each by the committee before it; or `None` when no charter
    /// or global meta shard vouches for the shard, or no quorum of the
    /// newest committee said that it sits in the epoch still.
    #[cfg(feature = "bft")]
    async fn follow(&self, shard: ShardId) -> Option<Anchor> {
        let now = moment(self.time.now());
        let ask =
            |(id, peer, request)| async move { (id, self.ask_member(id, peer, &request).await) };
        let following = Following::from(self.anchor(shard)?, now);
        let followed = following.through(&self.time, ask).await;
        self.known.lock().believe(followed);
        self.anchor(shard)?.checked(now)
    }

    /// Where the Byzantine fault tolerant shard `shard` stands, whose
    /// committee this client may take at the word of `f + 1`: as it last
    /// followed it, if a quorum of that committee said lately that it sits
    /// in its epoch, or else as it follows it on now. Between two epochs no
    /// quorum may say so for a moment, so it asks more than once.
    #[cfg(feature = "bft")]
    async fn sitting(&self, shard: ShardId) -> Option<Anchor> {
        let now = moment(self.time.now());
        let known = self.anchor(shard)?;
        if let Some(anchor) = known.checked(now) {
            return Some(anchor);
        }
        let turns = self.checks.of(shard);
        let _turn = turns.lock().await;
        // Another call may have asked meanwhile.
        if let Some(anchor) = self.anchor(shard)?.checked(moment(self.time.now())) {
            return Some(anchor);
        }
        for _ in 0..CHECK_TRIES {
            if let Some(anchor) = self.follow(shard).await {
                return Some(anchor);
            }
            self.time.pause(STATUS_PAUSE).await;
        }
        None
    }

    /// The Byzantine fault tolerant shards this client routes to: the
    /// space of each, and the committee it believes keeps it.
    #[cfg(feature = "bft")]
    #[must_use]
    pub fn committees(&self) -> BTreeMap<ShardId, (SpaceId, BTreeSet<NodeId>)> {
        self.known.lock().committees()
    }

    /// Finds the shards of each Byzantine fault tolerant space this
    /// client routes to again, as splits made more, and follows each on to
    /// the committee that keeps it now.
    #[cfg(feature = "bft")]
    pub async fn learn_committees(&self) {
        let names = self.known.lock().vouched_names();
        for name in names {
            // One that is not found is routed as before.
            let _found = self.learn_named(&name).await;
        }
        self.follow_on().await;
    }

    /// Follows every Byzantine fault tolerant shard this client believes a
    /// committee of on to the newest epoch its members tell of; see
    /// [`Client::standings`].
    #[cfg(feature = "bft")]
    pub async fn follow_on(&self) {
        let shards: Vec<_> = self.known.lock().anchors.keys().copied().collect();
        for shard in shards {
            let _followed = self.follow(shard).await;
        }
    }

    /// The committee of `shard`, if it is another than `committee` once
    /// this client followed the shard on.
    #[cfg(feature = "bft")]
    async fn succeeded(
        &self,
        shard: ShardId,
        committee: &BTreeSet<NodeId>,
    ) -> Option<BTreeSet<NodeId>> {
        let newer = self.follow(shard).await?.committee();
        (newer != *committee).then_some(newer)
    }

    /// Where the Byzantine fault tolerant shard `shard` stands, as this
    /// client last followed it.
    #[cfg(feature = "bft")]
    fn anchor(&self, shard: ShardId) -> Option<Anchor> {
        self.known.lock().anchors.get(&shard).cloned()
    }

    /// Proofs of the keys of `registry` that each of `windows` asks for, all
    /// of one state its committee vouched for at `since` or later, which a shard that acts on them, as one that follows a
    /// registry does, `takes`: from one member
    /// of `members` after another, until one gives such proofs. A member
    /// this client cannot reach, or whose proofs the shard would not
    /// take, is passed over.
    #[cfg(feature = "bft")]
    pub async fn listed(
        &self,
        registry: ShardId,
        members: impl IntoIterator<Item = NodeId>,
        (windows, since): (Vec<Window>, Deadline),
        takes: impl Fn(&Listed) -> bool,
    ) -> Option<Listed> {
        let request = Request::Shard(registry, Call::Listed(windows, since));
        for (id, peer) in members.into_iter().filter_map(|id| self.reached(id)) {
            let Some(Reply::Listed(bytes)) = self.ask_member(id, peer, &request).await else {
                continue;
            };
            if let Some(listed) = Listed::decode(&bytes).ok().filter(|listed| takes(listed)) {
                return Some(listed);
            }
        }
        None
    }

    /// Has `registry`, whose state `vouchers` vouch for, apply `command`, the bytes of
    /// a change of what it records, signed as [`Client::signing`] says:
    /// whether enough of them say it did.
    #[cfg(feature = "bft")]
    pub async fn enter(&self, registry: ShardId, vouchers: &Vouchers, command: Vec<u8>) -> bool {
        let Some(signer) = self.signs.all() else {
            return false;
        };
        // A registry never splits, and is no space's.
        let target = Shard::whole(SpaceId::DEFAULT, registry);
        let whom = Addressee::new(&target, vouchers);
        let members = vouchers.committee().members().collect();
        let told = self.batched((signer, &members), whom, command).await;
        matches!(
            told,
            Some(Reply::Applied(oleaph_storage::Outcome::Committed(_)))
        )
    }

    /// How `shard` went on past the epoch `vouchers` decide: the successions
    /// one of their members tells, each checked against the committee before
    /// it. It asks one member after another, where `peers` says it listens
    /// or else where this client knows it to, until one tells a chain that
    /// checks, and returns none when none does, or the shard went on no
    /// further.
    #[cfg(feature = "bft")]
    pub async fn successions(
        &self,
        shard: ShardId,
        vouchers: &Vouchers,
        peers: &BTreeMap<NodeId, Peer>,
    ) -> Vec<Succession> {
        let request = Request::Shard(shard, Call::Successions(vouchers.epoch().get()));
        for id in vouchers.committee().members() {
            let known = || self.reached(id).map(|(_, peer)| peer);
            let Some(peer) = peers.get(&id).cloned().or_else(known) else {
                continue;
            };
            let Some(Reply::Successions(bytes)) = self.ask_member(id, peer, &request).await else {
                continue;
            };
            let Ok(successions) = Onward::decode(&bytes).map(Onward::into_successions) else {
                continue;
            };
            let chained = Succession::chain(vouchers, &successions).is_ok();
            if chained && !successions.is_empty() {
                return successions;
            }
        }
        Vec::new()
    }

    /// The splits of `shard`, which `standing` says where it stands, the
    /// handovers of its keys and the shards to found beside it that quorums
    /// of its committee there endorsed, each with their signatures, as one
    /// of its members tells:
    /// it asks one member after another until one tells any whose
    /// signatures check, and returns none when none does.
    #[cfg(feature = "bft")]
    pub async fn reshaped(
        &self,
        shard: ShardId,
        standing: &Standing,
    ) -> Vec<(oleaph_bft::Reshaping, oleaph_bft::Signatures)> {
        let request = Request::Shard(shard, Call::Reshaped);
        for (id, peer) in standing.peers() {
            let Some(Reply::Reshaped(bytes)) = self.ask_member(*id, peer.clone(), &request).await
            else {
                continue;
            };
            let told = proved::reshaped(&bytes, shard, standing.vouchers());
            if let Some(reshaped) = told.filter(|reshaped| !reshaped.is_empty()) {
                return reshaped;
            }
        }
        Vec::new()
    }

    /// A proof of where `shard`, which `standing` says where it stands,
    /// is, and how far the transaction across shards `id` came there, if
    /// it began, that a quorum of its committee there vouches for: it asks
    /// one member after another until one tells such a proof.
    #[cfg(feature = "bft")]
    pub async fn stands(
        &self,
        shard: ShardId,
        standing: &Standing,
        id: TxnId,
    ) -> Option<Certified> {
        let request = Request::Shard(shard, Call::Txn(id, Progress::Any));
        for (member, peer) in standing.peers() {
            let told = self.ask_member(*member, peer.clone(), &request).await;
            let Some(Reply::Certified(bytes)) = told else {
                continue;
            };
            let proof = proved::decode(&bytes).filter(|proof| {
                proof.claimed() == shard && proof.open(standing.vouchers(), Weight::Quorum).is_ok()
            });
            if proof.is_some() {
                return proof;
            }
        }
        None
    }

    /// Routes each space by `registry` from now on, once it holds
    /// every key of the space, and reaches the nodes at `peers`.
    fn adopt(&self, registry: Registry, peers: BTreeMap<NodeId, Peer>) {
        let mut known = self.known.lock();
        let heard: Vec<(&SpaceName, &Space)> = registry
            .spaces()
            .filter(|(name, space)| known.hears(name, space.id()))
            .collect();
        known
            .spaces
            .extend(heard.iter().map(|(name, space)| ((*name).clone(), **space)));
        known.mixes = registry.mixed().copied().collect();
        known.gateways = registry.gateways().copied().collect();
        known.judges = registry.judges().map(JudgeNode::node).collect();
        known.searchable = registry
            .spaces()
            .map(|(_, space)| (space.id(), registry.searchable(space.id())))
            .filter(|(_, searchable)| *searchable != Searchable::Not)
            .collect();
        // Of a Byzantine fault tolerant shard, no committee signed what a
        // region meta says: only where its keys may be is taken from it.
        known.claimed = heard
            .iter()
            .filter(|(_, space)| space.assurance() == Assurance::Bft)
            .filter_map(|(_, space)| registry.map(space.id()))
            .flat_map(|map| map.iter().map(Shard::id).collect::<Vec<_>>())
            .collect();
        known.placed = replicas(&registry, |space| space.assurance() == Assurance::Cft);
        known.fast = replicas(&registry, |space| {
            space.assurance() == Assurance::Cft
                && registry.durability(space.id()) == Durability::Fast
        });
        known.apps = registry
            .spaces()
            .map(|(_, space)| {
                let id = space.id();
                let apps = registry
                    .apps(id)
                    .map(|(app, editions)| (app.clone(), editions.clone()))
                    .collect();
                (id, (apps, registry.allowance(id)))
            })
            .collect();
        for (_, space) in heard {
            if let Some(map) = registry.map(space.id()) {
                drop(known.maps.insert(space.id(), map));
            }
        }
        known.layouts = Arc::new(registry.into_layouts());
        if !peers.is_empty() {
            known.peers = peers;
        }
    }

    /// `id` and its peer, if this client knows it: as a region meta tells
    /// where its nodes listen, or as a member of a committee it believes.
    fn reached(&self, id: NodeId) -> Option<(NodeId, Peer)> {
        Some((id, self.known.lock().peer(id)?.clone()))
    }

    /// `id` and its peer, if this client knows it as one that keeps
    /// `shard`: a member of its committee, when it is Byzantine fault
    /// tolerant, or else any node.
    fn keeper(&self, shard: ShardId, id: NodeId) -> Option<(NodeId, Peer)> {
        Some((id, self.known.lock().keepers(shard)?.get(&id)?.clone()))
    }

    /// Makes `request` on `shard`'s leader, following the leaders that
    /// replicas name, and pausing before a node no one named. A leader
    /// named that this client cannot reach is passed over.
    async fn route(&self, shard: ShardId, request: &Request) -> Option<Reply> {
        let mut named = None;
        for attempt in 0..ROUTE_TRIES {
            let target = named
                .take()
                .and_then(|id| self.keeper(shard, id))
                .or_else(|| self.known.lock().guess(shard, attempt, self.beside));
            if let Some((id, peer)) = target {
                match self.ask(shard, id, &peer, request).await {
                    Ok(reply) => return Some(reply),
                    Err(leader) => named = leader,
                }
            }
            if named.is_none() {
                self.time.pause(ROUTE_BACKOFF).await;
            }
        }
        None
    }

    /// Notes whether `id` was there to give `answer`.
    #[cfg(feature = "bft")]
    fn note(&self, id: NodeId, answer: &Result<Reply, Missed>) {
        match answer {
            Ok(_) => self.absent.answered(id),
            Err(_) => self.absent.missed(id, self.time.now()),
        }
    }

    /// Reads `call` from the members of `committee`, `shard`'s: the
    /// answer one member proves, or else the reply enough agree on.
    #[cfg(feature = "bft")]
    async fn read(
        &self,
        committee: &BTreeSet<NodeId>,
        call: Call,
        shard: ShardId,
    ) -> Option<Reply> {
        if matches!(call, Call::Locked(_)) {
            return self.hint(committee, call, shard).await;
        }
        if let Some(proved) = self.prove(committee, &call, shard).await {
            return Some(proved);
        }
        let floor = self.provers.lock().floor(shard);
        agree::agree(self, &self.time, committee, call, (shard, floor)).await
    }

    /// What the member of `committee` this client asks for proofs answers to
    /// `call`, which nothing is to depend on. The member asked next is
    /// another when it does not, so that no call waits for it again.
    #[cfg(feature = "bft")]
    async fn hint(
        &self,
        committee: &BTreeSet<NodeId>,
        call: Call,
        shard: ShardId,
    ) -> Option<Reply> {
        let present = self.absent.present(committee, self.time.now());
        let id = self.provers.lock().member(shard, &present, self.beside)?;
        let (id, peer) = self.keeper(shard, id)?;
        let reply = self
            .ask_noting(id, peer, &Request::Shard(shard, call))
            .await;
        if reply.is_err() {
            self.provers.lock().pass(shard, &present, id);
        }
        reply.ok()
    }

    /// The answer to `call` that one member of `committee` proves, if
    /// the proof checks. The member asked next is another when it does
    /// not.
    #[cfg(feature = "bft")]
    async fn prove(
        &self,
        committee: &BTreeSet<NodeId>,
        call: &Call,
        shard: ShardId,
    ) -> Option<Reply> {
        let _provable = claim(call)?;
        let present = self.absent.present(committee, self.time.now());
        let id = self.provers.lock().member(shard, &present, self.beside)?;
        let (id, peer) = self.keeper(shard, id)?;
        let request = Request::Shard(shard, Call::Certified(Box::new(call.clone())));
        let reply = self.ask_noting(id, peer, &request).await.ok();
        let answer = match reply.and_then(proved::shown) {
            Some(certified) => self.check(shard, call, &certified).await,
            None => None,
        };
        // What the node beside this client does not prove yet cost nothing
        // to ask for: it is asked first again.
        if answer.is_none() && self.beside != Some(id) {
            self.provers.lock().pass(shard, &present, id);
        }
        answer
    }

    /// What `certified` shows, if its certificate is one of `weight` that
    /// whoever vouches for `shard` signed: the committee this client followed the shard to,
    /// if a quorum of it said lately that it sits still, or, when that one
    /// did not sign it, the one its members then lead on to.
    #[cfg(feature = "bft")]
    async fn vouched<'c>(
        &self,
        shard: ShardId,
        certified: &'c Certified,
        weight: Weight,
    ) -> Option<Vouched<'c>> {
        let known = self.anchor(shard)?.checked(moment(self.time.now()));
        let vouched = known.and_then(|anchor| certified.open(anchor.vouchers(), weight).ok());
        if vouched.is_some() {
            return vouched;
        }
        let newer = self.follow(shard).await?;
        certified.open(newer.vouchers(), weight).ok()
    }

    /// The answer to `call` that `certified` proves, if it is [vouched for](Client::vouched).
    #[cfg(feature = "bft")]
    async fn check(&self, shard: ShardId, call: &Call, certified: &Certified) -> Option<Reply> {
        let vouched = self.vouched(shard, certified, proved::weight(call)).await?;
        // The proof is the answer, for the shard that acts on it to check
        // again.
        let shows = if let Call::Txn(id, progress) = call {
            let standing = vouched.txn(*id).ok()?;
            let stage = standing.map(|standing| standing.stage());
            Some(progress.is_reached_at(stage))
        } else if let Call::Deliver(ids, _) = call {
            let came = |id: &MessageId| matches!(vouched.taken(*id), Ok(Some(_)));
            Some(ids.iter().any(came))
        } else {
            None
        };
        if let Some(shows) = shows {
            if !shows {
                return None;
            }
            let mut bytes = Vec::new();
            certified.encode(&mut bytes).ok()?;
            return Some(Reply::Certified(bytes));
        }
        let floor = self.provers.lock().floor(shard);
        proved::answer(call, &vouched, moment(self.time.now()), floor)
    }

    /// Writes `call`, a proposal, to the shard `shard` that `committee`
    /// keeps, as an ingress `signer` signs: hands it to as many
    /// members as must agree, then asks what became of it until one
    /// member proves, or enough agree, it settled.
    #[cfg(feature = "bft")]
    async fn write(
        &self,
        (signer, committee): (&Signer, &BTreeSet<NodeId>),
        shard: ShardId,
        call: Call,
    ) -> Option<Reply> {
        let (command, grounds) = proposed(call)?;
        let target = self.target(shard)?;
        if grounds.is_some() {
            let calls = signer.sign(&target, command, self.time.now(), grounds.as_ref())?;
            return self.settle_one(committee, shard, calls).await;
        }
        let bytes = command.encode().ok()?.payload().to_vec();
        self.batched((signer, committee), target, bytes).await
    }

    /// Writes `command`, the bytes of a command, to the shard of `whom`,
    /// which `committee` keeps, signed by `signer` with the writes to it
    /// that wait meanwhile, as the docs of [`batch`] tell.
    #[cfg(feature = "bft")]
    async fn batched(
        &self,
        (signer, committee): (&Signer, &BTreeSet<NodeId>),
        whom: Addressee,
        command: Vec<u8>,
    ) -> Option<Reply> {
        let shard = whom.shard();
        // From here on the signing, once this write's, goes on to the next
        // write however this one ends: `lead` gives it back when dropped.
        let (mine, lead) = match self.batching.join(shard, command, self.time.now()) {
            Joined::Lead(mine, lead) => (mine, lead),
            Joined::First(turn, taken) => match self.patient(shard, turn, taken).await? {
                Turn::Lead(mine, lead) => (mine, lead),
                Turn::Told(reply) => return reply,
            },
            Joined::Wait(turn) => match turn.await.ok()? {
                Turn::Lead(mine, lead) => (mine, lead),
                Turn::Told(reply) => return reply,
            },
        };
        // The writes ready at the same moment join it first.
        yielded().await;
        let bound = (committee, self.time.now());
        let (flight, others) = self.batching.lead(&lead, bound, |others| {
            let lengths = std::iter::once(mine.len()).chain(others);
            oleaph_bft::SignedBatch::share(lengths).saturating_sub(1)
        });
        let commands = std::iter::once(mine)
            .chain(others.iter().map(|other| other.command().to_vec()))
            .collect();
        let calls = signer.sign_batch(&whom, commands, self.time.now());
        // Signed: the writes that came meanwhile sign theirs.
        drop(lead);
        let Some((submit, asks)) = calls else {
            for other in others {
                other.tell(None);
            }
            return None;
        };
        let mut replies = self
            .settle_each(committee, shard, submit, asks)
            .await
            .into_iter();
        let reply = replies.next().flatten();
        // The writes that queued meanwhile go in the next batch.
        flight.land(self.time.now());
        for (other, told) in others.into_iter().zip(replies) {
            other.tell(told);
        }
        reply
    }

    /// Hands `submit`, a signed ingress, to the shard `shard` that
    /// `committee` keeps, then asks with `ask` what became of it until
    /// enough members agree it settled.
    #[cfg(feature = "bft")]
    async fn settle_one(
        &self,
        committee: &BTreeSet<NodeId>,
        shard: ShardId,
        [submit, ask]: [Call; 2],
    ) -> Option<Reply> {
        let settled = self.settle_each(committee, shard, submit, vec![ask]);
        settled.await.into_iter().next().flatten()
    }

    /// Hands `submit`, one or a batch of signed ingresses, to the shard
    /// `shard` that `committee` keeps, then asks with each of `asks` what
    /// became of its ingress until enough members agree it settled: the
    /// reply each stands for, in order, `None` where that is unknown.
    #[cfg(feature = "bft")]
    async fn settle_each(
        &self,
        committee: &BTreeSet<NodeId>,
        shard: ShardId,
        submit: Call,
        asks: Vec<Call>,
    ) -> Vec<Option<Reply>> {
        // One member takes the write into its blocks; as many others as
        // must agree with it watch for what became of it meanwhile. Each
        // write is handed to the next member in turn.
        let turn = self.turns.fetch_add(1, Ordering::Relaxed);
        let (Some(hearing), Some(tally)) = (
            Hearing::new(committee.len(), asks.len()),
            Tally::new(committee.len()),
        ) else {
            return vec![None; asks.len()];
        };
        let write = Write::new(shard, &submit, &asks, turn, tally.wanted(&submit));
        settle((self, &self.time), committee, write, hearing).await
    }

    /// Waits for the `turn` of the first write to wait for `shard` since
    /// `taken`, and has those waiting go with it once it waited for
    /// [`PATIENCE`](batch::PATIENCE).
    #[cfg(feature = "bft")]
    async fn patient(
        &self,
        shard: ShardId,
        turn: futures_channel::oneshot::Receiver<Turn>,
        taken: Taken,
    ) -> Option<Turn> {
        let paused = std::pin::pin!(self.time.pause(batch::PATIENCE));
        match futures_util::future::select(turn, paused).await {
            futures_util::future::Either::Left((turn, _paused)) => turn.ok(),
            futures_util::future::Either::Right(((), turn)) => {
                self.batching.waited(shard, taken);
                turn.await.ok()
            }
        }
    }

    /// The committee of the Byzantine fault tolerant shard `shard`, if
    /// a charter or the global meta shard vouches for one.
    #[cfg(feature = "bft")]
    fn committee(&self, shard: ShardId) -> Option<BTreeSet<NodeId>> {
        let known = self.known.lock();
        known.anchors.get(&shard).map(Anchor::committee)
    }

    /// Makes `call` on the Byzantine fault tolerant shard `shard`, which
    /// `committee` keeps: a read the committee proves or agrees on, or a
    /// write it settled. A write this client does not sign goes to a
    /// member, which writes for it. When the committee does not answer, the
    /// client follows the shard on; a read is made once more if another
    /// committee took over.
    #[cfg(feature = "bft")]
    async fn call_committee(
        &self,
        committee: BTreeSet<NodeId>,
        shard: ShardId,
        call: Call,
    ) -> Option<Reply> {
        if matches!(call, Call::Propose(_) | Call::Grounded(..)) {
            let limit = whole(&call);
            let reply = if let Some(signer) = self.signs.all() {
                // It waits as long as its ingress may still apply.
                self.write((signer, &committee), shard, call).await
            } else if let Some(signer) = self.signs.to(self.beside, &committee) {
                // Somebody waits at the node's door, and hears that what
                // became of the write is not known sooner than that.
                let written = self.write((signer, &committee), shard, call);
                self.time.within(limit, written).await.flatten()
            } else {
                let turn = self.turns.fetch_add(1, Ordering::Relaxed);
                let keepers = Keepers::new(shard, &committee, self.beside, turn);
                let handed = hand_on((self, &self.time), keepers, call);
                self.time.within(limit, handed).await.flatten()
            };
            if reply.is_none() {
                let _next = self.succeeded(shard, &committee).await;
            }
            return reply;
        }
        let mut members = committee;
        let mut chance = Chance::First;
        loop {
            let read = self.read(&members, call.clone(), shard);
            let reply = self.time.within(whole(&call), read).await.flatten();
            if reply.is_some() || chance == Chance::Last {
                return reply;
            }
            members = self.succeeded(shard, &members).await?;
            chance = Chance::Last;
        }
    }

    /// Makes `call` on `shard`, which others know too, and learns the shards
    /// afresh when it does not hold what the call touches.
    async fn call_held(&self, shard: ShardId, call: Call) -> Option<Reply> {
        let reply = self.call_keepers(shard, call).await?;
        #[cfg(feature = "bft")]
        self.provers.lock().saw(shard, &reply);
        #[cfg(feature = "bft")]
        if let Reply::Misrouted(held) = &reply
            && self.found_again(held).await
        {
            return Some(reply);
        }
        if matches!(reply, Reply::Misrouted(_)) {
            let _learned: bool = self.learn().await;
        }
        Some(reply)
    }

    /// Makes `call` on those who keep `shard`: the committee a charter or
    /// the global meta shard vouches for, or a crash fault tolerant
    /// shard's nodes. A Byzantine fault tolerant shard only a region meta
    /// tells of is not asked.
    async fn call_keepers(&self, shard: ShardId, call: Call) -> Option<Reply> {
        #[cfg(feature = "bft")]
        if self.committee(shard).is_some() {
            // Its state would weigh on every call, of any shard.
            return Box::pin(async move {
                let sitting = self.time.within(CALL_TIMEOUT, self.sitting(shard)).await;
                let committee = sitting.flatten()?.committee();
                self.call_committee(committee, shard, call).await
            })
            .await;
        }
        if self.known.lock().keepers(shard).is_none() {
            let refused = format!("no charter vouches for {shard}'s committee");
            return Some(Reply::Failed(refused));
        }
        self.call_nodes(shard, call).await
    }

    /// Makes `call` on the leader of `shard`, or on whichever node answers
    /// for it.
    async fn call_nodes(&self, shard: ShardId, call: Call) -> Option<Reply> {
        let limit = whole(&call);
        let request = Request::Shard(shard, call);
        self.time
            .within(limit, self.route(shard, &request))
            .await
            .flatten()
    }

    /// The Byzantine fault tolerant shard `shard`, as the client knows it, by
    /// the committee it believes there. One of no space's own, as a
    /// directory's, is founded as one of the default space.
    #[cfg(feature = "bft")]
    fn target(&self, shard: ShardId) -> Option<Addressee> {
        let anchor = self.anchor(shard)?;
        let whole = || Shard::whole(SpaceId::DEFAULT, shard);
        let kept = self.mapped(shard).unwrap_or_else(whole);
        Some(Addressee::new(&kept, anchor.vouchers()))
    }

    /// The shard `shard`, as a map of a space the client knows tells it.
    #[cfg(feature = "bft")]
    fn mapped(&self, shard: ShardId) -> Option<Shard> {
        let known = self.known.lock();
        let held = |map: &ShardMap| map.iter().find(|held| held.id() == shard).cloned();
        known.maps.values().find_map(held)
    }

    /// Makes `request` on the member `id`, reached at `peer`: its reply,
    /// or `None` when it did not answer in time.
    async fn ask_member(&self, id: NodeId, peer: Peer, request: &Request) -> Option<Reply> {
        self.ask_once(id, peer, request).await.ok()
    }

    /// As [`Client::ask_once`], and notes whether the member answered.
    #[cfg(feature = "bft")]
    async fn ask_noting(&self, id: NodeId, peer: Peer, request: &Request) -> Result<Reply, Missed> {
        let answer = self.ask_once(id, peer, request).await;
        self.note(id, &answer);
        answer
    }

    /// Makes `request` on the member `id`, reached at `peer`: its reply,
    /// or why there is none.
    async fn ask_once(&self, id: NodeId, peer: Peer, request: &Request) -> Result<Reply, Missed> {
        match self
            .time
            .within(once(request), self.reach.reach(id, &peer, request))
            .await
        {
            Some(Ok(reply)) => Ok(reply),
            Some(Err(_)) => Err(Missed::Unanswered),
            None => Err(Missed::Late),
        }
    }

    /// Makes `request` on `id`, reached at `peer`: its answer for `shard`,
    /// or the leader it named instead, if any. A request that may have
    /// been carried out is not made again unless that does no harm: its
    /// answer is then [`Reply::Discarded`].
    async fn ask(
        &self,
        shard: ShardId,
        id: NodeId,
        peer: &Peer,
        request: &Request,
    ) -> Result<Reply, Option<NodeId>> {
        let once = matches!(request, Request::Shard(_, call) if !call.is_repeatable());
        let reply = match self.reach.reach(id, peer, request).await {
            Ok(reply) => reply,
            Err(error) => {
                self.known.lock().forget_leader(shard, id);
                if once && error.kind() != io::ErrorKind::NotConnected {
                    return Ok(Reply::Discarded(None));
                }
                return Err(None);
            }
        };
        if once && matches!(reply, Reply::Discarded(_)) {
            return Ok(reply);
        }
        if let Some(leader) = reply.redirect() {
            return Err(leader);
        }
        let _previous: Option<NodeId> = self.known.lock().leaders.insert(shard, id);
        Ok(reply)
    }
}

/// Which chance a read of a committee has: the first, or, once another
/// committee took over, the last.
#[cfg(feature = "bft")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Chance {
    First,
    Last,
}

/// How long a client waits for `call`, retries included.
fn whole(call: &Call) -> Duration {
    waited(call, CALL_TIMEOUT)
}

/// How long a client waits for one member's reply to `request`.
fn once(request: &Request) -> Duration {
    match request {
        Request::Shard(_, call) => waited(call, ASK_TIMEOUT),
        Request::Map | Request::Judge(_) | Request::Share(..) => ASK_TIMEOUT,
    }
}

/// How long to wait for `call`, where one that takes moments is waited for
/// `moments`.
fn waited(call: &Call, moments: Duration) -> Duration {
    match call.takes() {
        Takes::Moments => moments,
        Takes::Long => RUN_TIMEOUT,
    }
}

/// The replicas of each shard of the spaces in `registry` that
/// `chosen` picks.
fn replicas(
    registry: &Registry,
    chosen: impl Fn(&Space) -> bool,
) -> BTreeMap<ShardId, BTreeSet<NodeId>> {
    registry
        .spaces()
        .filter(|(_, space)| chosen(space))
        .filter_map(|(_, space)| registry.map(space.id()))
        .flat_map(|map| map.iter().map(Shard::id).collect::<Vec<_>>())
        .filter_map(|shard| Some((shard, registry.placement(shard)?.replicas().clone())))
        .collect()
}

impl<R: Reach, T: Time> Shards for Client<R, T> {
    fn locate(&self, space: SpaceId, key: &[u8]) -> Option<ShardId> {
        let known = self.known.lock();
        Some(known.maps.get(&space)?.locate(key).id())
    }

    fn partitions(&self, space: SpaceId) -> Vec<(RangeInclusive<Vgp>, ShardId)> {
        let Some(map) = self.known.lock().maps.get(&space).cloned() else {
            return Vec::new();
        };
        let run = |(part, shard): (Span, &Shard)| {
            let slots = Slots::of(&part)?;
            let [first, last] = [slots.first(), slots.last()].map(|slot| Vgp::new(slot.get()));
            Some((first..=last, shard.id()))
        };
        map.parts(&Span::FULL).filter_map(run).collect()
    }

    fn located(&self, space: SpaceId, key: &[u8]) -> Option<Shard> {
        let known = self.known.lock();
        Some(known.maps.get(&space)?.locate(key).clone())
    }

    fn assurance(&self, space: SpaceId) -> Option<Assurance> {
        let known = self.known.lock();
        known
            .spaces
            .values()
            .find(|named| named.id() == space)
            .map(Space::assurance)
    }

    async fn refresh(&self) -> Vec<Shard> {
        let _learned: bool = self.learn().await;
        self.shards()
    }

    /// The nodes tell nothing of a Byzantine fault tolerant space that this
    /// client takes their word for: the global meta shard does, if it finds
    /// in one. Without that, it knows the shards of the space's charters.
    async fn spanning(&self, space: SpaceId) -> Option<Vec<Shard>> {
        #[cfg(feature = "bft")]
        if self.global.is_some()
            && let Some(name) = self.name_of(space)
        {
            let found = self.learn_named(&name).await;
            let _same = found.filter(|found| *found == space)?;
        } else {
            let _learned: bool = self.learn().await;
        }
        #[cfg(not(feature = "bft"))]
        let _learned: bool = self.learn().await;
        let map = self.known.lock().maps.get(&space).cloned();
        map.map(|map| map.iter().cloned().collect())
    }

    /// A reply that the shard does not hold the key makes the client
    /// learn the shards afresh. A read of a Byzantine fault tolerant shard
    /// is the reply its committee agrees on, and a write to one is told
    /// once it settled or expired. One whose committee nothing but a region
    /// meta tells of is not asked.
    ///
    /// One that reads or writes what a transaction of this client changed
    /// waits until the shard is told that it committed.
    async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
        self.untold
            .told(|on, changed| on == shard && changed.meets_any(&call))
            .await;
        #[cfg(feature = "bft")]
        let home = self.known.lock().homes.of(shard);
        #[cfg(feature = "bft")]
        if let Some(home) = home {
            // Its state would weigh on every call, of any shard.
            let ask = |asked| self.call_held(home.shard(), asked);
            let own = self.mapped(shard)?;
            return Box::pin(Lodging::new(self).call((own, home), call, ask)).await;
        }
        self.call_held(shard, call).await
    }

    fn now(&self) -> Deadline {
        self.time.now()
    }

    async fn pause(&self, length: Duration) {
        self.time.pause(length).await;
    }

    fn untold(&self) -> Option<&Untold> {
        Some(&self.untold)
    }

    fn next_txn(&self) -> TxnId {
        let low = self.txns.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        let high = u128::from(self.origin).checked_shl(u64::BITS).unwrap_or(0);
        // The low half of `high` is zero, so the sum is exact.
        TxnId::new(high.saturating_add(u128::from(low)))
    }

    /// The shard's replicas, as the registry the client learned last
    /// places them, when its space takes writes on the fast path.
    fn fast(&self, shard: ShardId) -> Option<Witnesses> {
        // A committee's shard takes no write on the fast path, whatever a
        // region meta says of it.
        #[cfg(feature = "bft")]
        if self.committee(shard).is_some() {
            return None;
        }
        let replicas = self.known.lock().fast.get(&shard)?.clone();
        Some(self.fasts.next(replicas))
    }

    /// Nothing, unless the replica shows that its committee attested its
    /// state lately: one cut off from the others would tell of an old state
    /// as the newest. Nor when this client saw a later version since.
    #[cfg(feature = "bft")]
    async fn applied(&self, shard: ShardId) -> Option<(Shard, Version)> {
        let (id, peer) = self.keeper(shard, self.beside?)?;
        let attested = Request::Shard(shard, Call::Certified(Box::new(Call::Begin)));
        let reply = self.ask_member(id, peer.clone(), &attested).await?;
        let certified = proved::shown(reply)?;
        let vouched = self.vouched(shard, &certified, Weight::OneHonest).await?;
        if !proved::is_fresh(&vouched, moment(self.time.now())) {
            return None;
        }
        let begin = Request::Shard(shard, Call::Begin);
        let newest = self.ask_member(id, peer, &begin).await?;
        let Reply::Begun { shard: held, at } = newest else {
            return None;
        };
        (at >= self.provers.lock().floor(shard)).then_some((held, at))
    }

    fn finished(&self, write: &Witnesses, end: Ended) {
        self.fasts.finished(write, end);
    }

    fn holders(&self, shard: ShardId) -> Option<BTreeSet<NodeId>> {
        #[cfg(feature = "bft")]
        if let Some(committee) = self.committee(shard) {
            return Some(committee);
        }
        self.known.lock().placed.get(&shard).cloned()
    }

    async fn ask_one(&self, node: NodeId, request: Request) -> Option<Reply> {
        let (id, peer) = match &request {
            Request::Shard(shard, _) => self.keeper(*shard, node)?,
            Request::Map | Request::Judge(_) | Request::Share(..) => self.reached(node)?,
        };
        self.ask_member(id, peer, &request).await
    }

    fn layouts(&self) -> Arc<Layouts> {
        Arc::clone(&self.known.lock().layouts)
    }

    fn nodes(&self) -> BTreeSet<NodeId> {
        self.known.lock().everyone().into_keys().collect()
    }

    fn installed(&self, space: SpaceId, app: &AppName) -> Option<(Editions, Allowance)> {
        let known = self.known.lock();
        let installed = known
            .apps
            .get(&space)
            .and_then(|(apps, allowance)| Some((apps.get(app)?.clone(), *allowance)));
        drop(known);
        installed
    }

    fn searchable(&self, space: SpaceId) -> Option<Searchable> {
        let known = self.known.lock();
        let declared = known.searchable.get(&space).copied();
        let mapped = known.maps.contains_key(&space);
        drop(known);
        // Every space this client knows is not searchable unless declared.
        declared.or_else(|| mapped.then_some(Searchable::Not))
    }

    /// Asks the judges in turn, from one after the last a search asked, so
    /// that searches share them out.
    async fn judge(&self, judging: &Judging) -> Option<Vec<Placed>> {
        let judges = self.known.lock().judges.clone();
        let turn = usize::try_from(self.judged.fetch_add(1, Ordering::Relaxed)).unwrap_or(0);
        let start = turn.checked_rem(judges.len()).unwrap_or(0);
        let request = Request::Judge(judging.clone());
        for id in judges.iter().cycle().skip(start).take(judges.len()) {
            let Some((id, peer)) = self.reached(*id) else {
                continue;
            };
            let answer = self
                .time
                .within(JUDGE_PATIENCE, self.reach.reach(id, &peer, &request))
                .await;
            if let Some(Ok(Reply::Judged(placed))) = answer {
                return Some(placed);
            }
        }
        None
    }
}

/// Why one member asked gave no reply.
#[derive(Debug, Clone, Copy)]
enum Missed {
    /// It could not be reached, or its connection broke.
    Unanswered,
    /// It did not answer in time.
    Late,
}

#[cfg(test)]
mod tests;
