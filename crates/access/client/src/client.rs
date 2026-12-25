//! The client over the network: it learns where the shards are from any
//! node, and finds each shard's leader by following the leaders replicas
//! name. It reads a Byzantine fault tolerant shard from its committee, and
//! believes only what one member proves or enough members answer alike. It
//! takes the committee from the shard's charter on, never from the node
//! that tells where the shards are.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::ops::RangeInclusive;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

#[cfg(feature = "bft")]
use futures_util::FutureExt as _;
#[cfg(feature = "bft")]
use futures_util::StreamExt as _;
#[cfg(feature = "bft")]
use futures_util::stream::FuturesUnordered;
use oleaph_consensus::{FastId, GivenUp, NodeId, Peer};
use oleaph_graph::Vgp;
use oleaph_meta::{
    Assurance, Durability, Gateway, JudgeNode, Mix, Namespace, NamespaceName, Registry,
};
use oleaph_shard::{NamespaceId, Shard, ShardId, ShardMap};
#[cfg(feature = "bft")]
use oleaph_storage::Version;
use oleaph_storage::group::Slots;
use oleaph_storage::{AppName, Deadline, Digest, Fuel, Searchable, Span, TxnId};
use parking_lot::Mutex;

#[cfg(feature = "bft")]
use self::absent::Absent;
#[cfg(feature = "bft")]
use self::agree::Tally;
#[cfg(feature = "bft")]
use self::anchor::{Anchor, Checks, Following};
#[cfg(feature = "bft")]
use self::batch::{Batching, Joined, Taken, Turn, yielded};
#[cfg(feature = "bft")]
use self::budget::Budget;
#[cfg(feature = "bft")]
use self::carry::Lands as _;
#[cfg(feature = "bft")]
use self::hand::{Hearing, Write, handed_on};
#[cfg(feature = "bft")]
use self::tenant::{Home, Lodging};
use crate::across::Mixed;
#[cfg(feature = "bft")]
use crate::proved::{self, Provers};
#[cfg(feature = "bft")]
use crate::remote::Progress;
use crate::remote::{Call, JUDGE_PATIENCE, Judging, Placed, Reach, Reply, Request};
use crate::shards::untold::Untold;
use crate::shards::{Ended, Shards, Witnesses};
#[cfg(feature = "bft")]
use crate::signed::{STATUS_PAUSE, STATUS_POLLS, Signer, moment, watch};
#[cfg(feature = "bft")]
use crate::terms::claim;
#[cfg(feature = "bft")]
use oleaph_bft::{Certified, Grounds, Listed, Onward, Succession, Vouched};
#[cfg(feature = "bft")]
use oleaph_meta::global::{Finding, Found, Standing, Step};
#[cfg(feature = "bft")]
use oleaph_storage::MessageId;

#[cfg(feature = "bft")]
mod absent;
#[cfg(feature = "bft")]
mod agree;
#[cfg(feature = "bft")]
mod anchor;
#[cfg(feature = "bft")]
mod batch;
#[cfg(feature = "bft")]
mod budget;
#[cfg(feature = "bft")]
mod carry;
#[cfg(feature = "bft")]
pub use self::carry::{Carriage, Carried, Uncarried};
#[cfg(feature = "bft")]
mod hand;
#[cfg(feature = "bft")]
mod serving;
#[cfg(feature = "bft")]
mod tenant;
#[cfg(feature = "bft")]
pub use self::tenant::{Unopened, Unresolved};
mod time;
pub use self::time::Time;

/// How long a client waits for a call on a shard, retries included.
const CALL_TIMEOUT: Duration = Duration::from_secs(3);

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
    /// The number of the last write on the fast path: the gateway each
    /// goes from is `origin`.
    fasts: AtomicU64,
    /// How many judged searches this client sent a judge.
    judged: AtomicU64,
    /// The writes on the fast path this client gave up on, by number, that
    /// no write of it that applied since named.
    given_up: Mutex<BTreeSet<u64>>,
    /// The shards it has yet to tell of transactions it committed.
    untold: Untold,
    /// Who this client writes to Byzantine fault tolerant shards as, if
    /// it signs its writes.
    #[cfg(feature = "bft")]
    signer: Option<Signer>,
    /// How many writes it handed to Byzantine fault tolerant committees:
    /// each goes to the members from the next one on, so that every
    /// member carries writes in its blocks, not the first ones alone.
    #[cfg(feature = "bft")]
    turns: AtomicU64,
    /// How often it may still hand a write that did not settle to one
    /// more member.
    #[cfg(feature = "bft")]
    hands: Budget,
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
    /// The global meta shard it finds namespaces in, if any.
    #[cfg(feature = "bft")]
    global: Option<ShardId>,
    /// The directory of the namespaces that share shards, if any.
    #[cfg(feature = "bft")]
    directory: Option<ShardId>,
}

/// What a client knows of the cluster.
#[derive(Debug)]
struct Known {
    /// Each namespace, by name.
    namespaces: BTreeMap<NamespaceName, Namespace>,
    /// The pairs of namespaces given leave to mix.
    mixes: BTreeSet<Mix>,
    /// The map of each namespace whose shards this client knows.
    maps: BTreeMap<NamespaceId, ShardMap>,
    /// The digest of the version of each app installed, and the fuel a
    /// call may burn, by namespace.
    apps: BTreeMap<NamespaceId, (BTreeMap<AppName, Digest>, Fuel)>,
    peers: BTreeMap<NodeId, Peer>,
    /// The node that last answered for each shard.
    leaders: BTreeMap<ShardId, NodeId>,
    /// The shards of the Byzantine fault tolerant namespaces a region meta
    /// told of: where their keys may be, and nothing of who keeps them.
    claimed: BTreeSet<ShardId>,
    /// Where each Byzantine fault tolerant shard stands that a charter, or
    /// the global meta shard's committee, vouches for.
    #[cfg(feature = "bft")]
    anchors: BTreeMap<ShardId, Anchor>,
    /// Where each namespace that shares a shard is, by the shard this client
    /// routes it by, which no one else knows.
    #[cfg(feature = "bft")]
    homes: BTreeMap<ShardId, Home>,
    /// The namespaces of those shards: no region meta says what they are.
    vouched: BTreeSet<NamespaceId>,
    /// The replicas of each shard whose namespace takes writes on the
    /// fast path.
    fast: BTreeMap<ShardId, BTreeSet<NodeId>>,
    /// The replicas of each shard the registry places.
    placed: BTreeMap<ShardId, BTreeSet<NodeId>>,
    /// The nodes that serve Redis clients, and where.
    gateways: Vec<Gateway>,
    /// The nodes that run a judge.
    judges: Vec<NodeId>,
    /// How each namespace declared searchable is.
    searchable: BTreeMap<NamespaceId, Searchable>,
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
        if self.homes.contains_key(&shard) {
            return None;
        }
        #[cfg(feature = "bft")]
        if let Some(anchor) = self.anchors.get(&shard) {
            return Some(anchor.standing().peers());
        }
        (!self.claimed.contains(&shard)).then_some(&self.peers)
    }

    /// Whether a region meta's word on `namespace`, named `name`, counts:
    /// not when a charter or the global meta shard named either.
    fn hears(&self, name: &NamespaceName, namespace: NamespaceId) -> bool {
        let named = self.namespaces.get(name).map(Namespace::id);
        !self.vouched.contains(&namespace) && named.is_none_or(|id| !self.vouched.contains(&id))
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

    /// Routes the Byzantine fault tolerant namespace `map` maps, named
    /// `name`, by the map, whose shards stand as `standings` say.
    #[cfg(feature = "bft")]
    fn keep(
        &mut self,
        name: &NamespaceName,
        map: ShardMap,
        standings: BTreeMap<ShardId, Standing>,
    ) {
        let namespace = Namespace::new(map.namespace(), Assurance::Bft);
        let _named = self.namespaces.insert(name.clone(), namespace);
        self.hold(map, standings);
    }

    /// Routes a Byzantine fault tolerant namespace by `map`, whose shards
    /// stand as `standings` say.
    #[cfg(feature = "bft")]
    fn hold(&mut self, map: ShardMap, standings: BTreeMap<ShardId, Standing>) {
        let id = map.namespace();
        let _vouched = self.vouched.insert(id);
        let _mapped = self.maps.insert(id, map);
        for (shard, standing) in standings {
            self.believe(Anchor::new(shard, standing));
        }
    }

    /// Routes the namespace named `name`, which `home` holds, by a shard of
    /// its own that only this client knows: its id here, the same for as
    /// long as the name is that namespace's.
    #[cfg(feature = "bft")]
    fn house(&mut self, name: &NamespaceName, home: Home) -> Option<NamespaceId> {
        if let Some(id) = self.namespaces.get(name).map(Namespace::id)
            && let Some(own) = self.maps.get(&id).and_then(|map| map.iter().next())
            && let Some(held) = self.homes.get_mut(&own.id())
            && held.holds_the_same_as(home)
        {
            *held = home;
            return Some(id);
        }
        // The registries count up from zero, so the ids they give are far
        // from these.
        let housed = self.homes.len();
        let id = NamespaceId::new(u32::MAX.checked_sub(u32::try_from(housed).ok()?)?);
        let shard = ShardId::new(u64::MAX.checked_sub(u64::try_from(housed).ok()?)?);
        if self.maps.contains_key(&id) {
            return None;
        }
        let map = ShardMap::from_shards(id, [Shard::whole(id, shard)])?;
        let _new = self.homes.insert(shard, home);
        self.keep(name, map, BTreeMap::new());
        Some(id)
    }

    /// The Byzantine fault tolerant shards mapped: the namespace of each,
    /// and its committee.
    #[cfg(feature = "bft")]
    fn committees(&self) -> BTreeMap<ShardId, (NamespaceId, BTreeSet<NodeId>)> {
        let shards = self.maps.values().flat_map(ShardMap::iter);
        shards
            .filter_map(|shard| {
                let committee = self.anchors.get(&shard.id())?.committee();
                Some((shard.id(), (shard.namespace(), committee)))
            })
            .collect()
    }

    /// The names of the namespaces a charter or the global meta shard
    /// vouches for.
    #[cfg(feature = "bft")]
    fn vouched_names(&self) -> Vec<NamespaceName> {
        let named = self.namespaces.iter();
        let vouched = named.filter(|(_, namespace)| self.vouched.contains(&namespace.id()));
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
    /// learns, it knows the default namespace as a new cluster holds it.
    /// `origin`
    /// is a number no other client of the cluster uses: it tells this
    /// client's transactions from theirs.
    #[must_use]
    pub fn new(reach: R, time: T, entry: BTreeMap<NodeId, Peer>, origin: u64) -> Self {
        Self {
            reach,
            time,
            known: Mutex::new(Known {
                namespaces: BTreeMap::from([(
                    NamespaceName::default_name(),
                    Namespace::founding(),
                )]),
                mixes: BTreeSet::new(),
                maps: BTreeMap::from([(NamespaceId::DEFAULT, ShardMap::new())]),
                apps: BTreeMap::new(),
                peers: entry,
                leaders: BTreeMap::new(),
                claimed: BTreeSet::new(),
                #[cfg(feature = "bft")]
                anchors: BTreeMap::new(),
                #[cfg(feature = "bft")]
                homes: BTreeMap::new(),
                vouched: BTreeSet::new(),
                fast: BTreeMap::new(),
                placed: BTreeMap::new(),
                gateways: Vec::new(),
                judges: Vec::new(),
                searchable: BTreeMap::new(),
            }),
            beside: None,
            origin,
            txns: AtomicU64::new(0),
            fasts: AtomicU64::new(0),
            judged: AtomicU64::new(0),
            given_up: Mutex::new(BTreeSet::new()),
            untold: Untold::new(T::apart),
            #[cfg(feature = "bft")]
            signer: None,
            #[cfg(feature = "bft")]
            turns: AtomicU64::new(0),
            #[cfg(feature = "bft")]
            hands: Budget::default(),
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
        self.signer = Some(signer);
        self
    }

    /// Carries `carriage`, a span of a crash fault tolerant namespace's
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

    /// Has the Byzantine fault tolerant shard of `namespace` that holds
    /// `home` take the messages `messages` for it, which apps of another
    /// shard sent as `proof` shows: the proof of what they came to, for that
    /// shard to take, or `None` when they are to be brought again. It may
    /// show some of them alone: the others are to be brought again. The
    /// keys may have moved: when it does not come, the client finds the
    /// shards of `namespace` in the global meta shard again, and has the one
    /// that holds them now take it.
    #[cfg(feature = "bft")]
    pub async fn deliver(
        &self,
        (namespace, home): (NamespaceId, &[u8]),
        messages: &BTreeSet<MessageId>,
        proof: Vec<u8>,
    ) -> Option<Certified> {
        let mut located = self.locate(namespace, home);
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
            let found = self.trace(Finding::of(namespace)).await?;
            let Found::Shards { map, standings, .. } = found else {
                return None;
            };
            self.known.lock().hold(map, standings);
            let before = located;
            located = self.locate(namespace, home);
            if located == before {
                return None;
            }
        }
    }

    /// Every shard of every namespace as this client knows it, by
    /// namespace and then by key.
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

    /// The namespace called `name`, as this client last learned the
    /// namespaces; see [`Client::learn`].
    #[must_use]
    pub fn namespace(&self, name: &NamespaceName) -> Option<NamespaceId> {
        Some(self.known.lock().namespaces.get(name)?.id())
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
    pub fn mixed(&self, one: NamespaceId, other: NamespaceId) -> Option<Mixed> {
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
    /// namespaces there are, until one answers; whether one did.
    pub async fn learn(&self) -> bool {
        self.learn_from(self.peers()).await
    }

    /// Asks one of `peers` after another where the shards are and which
    /// namespaces there are, until one answers; whether one did.
    async fn learn_from(&self, peers: BTreeMap<NodeId, Peer>) -> bool {
        for (id, peer) in peers {
            let answer = self
                .time
                .within(CALL_TIMEOUT, self.reach.reach(id, &peer, &Request::Map))
                .await;
            if let Some(Ok(Reply::Map {
                registry,
                peers: all,
            })) = answer
            {
                self.adopt(&registry, all);
                return true;
            }
        }
        false
    }

    /// The client, finding namespaces by name in `shard`, the global meta
    /// shard, which stands as `standing` says: as its charter has it, or
    /// further on; see [`Client::find`].
    #[cfg(feature = "bft")]
    #[must_use]
    pub fn finding(mut self, shard: ShardId, standing: Standing) -> Self {
        self.global = Some(shard);
        self.known.lock().believe(Anchor::new(shard, standing));
        self
    }

    /// The client, finding by name the namespaces that share shards in
    /// `directory`, which stands as `standing` says: as its charter has it,
    /// or further on. It reads and writes those on the shards it is told of
    /// by [`Client::sharing`].
    ///
    /// Anyone may open a namespace there under a name none goes by there. A
    /// name the client was given a charter of, or finds in the global meta
    /// shard, is what those say; the directory goes before a region meta.
    #[cfg(feature = "bft")]
    #[must_use]
    pub fn listing(mut self, directory: ShardId, standing: Standing) -> Self {
        self.directory = Some(directory);
        self.sharing(directory, standing)
    }

    /// The client, believing the committee of `shard`, which many namespaces
    /// share, and which stands as `standing` says: as its charter has it, or
    /// further on.
    #[cfg(feature = "bft")]
    #[must_use]
    pub fn sharing(self, shard: ShardId, standing: Standing) -> Self {
        self.known.lock().believe(Anchor::new(shard, standing));
        self
    }

    /// Opens a namespace named `name` that shares a shard with others, as
    /// this client's signer's, and has its shard hold it: its id here, which
    /// may be read and written at once. One this signer opened before under
    /// the name is told as if it were new.
    ///
    /// # Errors
    ///
    /// [`Unopened`]; after [`Unopened::Pending`] or [`Unopened::Unanswered`]
    /// it may be open still, and asking again tells.
    #[cfg(feature = "bft")]
    pub async fn open(&self, name: &NamespaceName) -> Result<NamespaceId, Unopened> {
        Lodging::new(self).open(name).await
    }

    /// Erases the namespace named `name`, which this client's signer opened,
    /// and all it holds, for good. Its shard does so a little later, and the
    /// name is free again after.
    ///
    /// # Errors
    ///
    /// [`Unopened`].
    #[cfg(feature = "bft")]
    pub async fn erase(&self, name: &NamespaceName) -> Result<(), Unopened> {
        Lodging::new(self).erase(name).await
    }

    /// The client, routing the Byzantine fault tolerant namespace
    /// `namespace`, named `name`, to `shard`, which holds every key of it
    /// and stands as `standing` says: as its charter has it, or further
    /// on. The client believes the committee there, and each that
    /// succeeds it, and no region meta, about the namespace.
    #[cfg(feature = "bft")]
    #[must_use]
    pub fn anchored(
        self,
        name: &NamespaceName,
        (namespace, shard): (NamespaceId, ShardId),
        standing: Standing,
    ) -> Self {
        // The meta shard's id alone makes no map: it holds no namespace.
        if let Some(map) = ShardMap::from_shards(namespace, [Shard::whole(namespace, shard)]) {
            let standings = BTreeMap::from([(shard, standing)]);
            self.known.lock().keep(name, map, standings);
        }
        self
    }

    /// Whether `name` is a Byzantine fault tolerant namespace this client
    /// only knows from a region meta, with no charter or global meta shard
    /// to vouch for its committee: it neither reads nor writes one.
    #[must_use]
    pub fn unanchored(&self, name: &NamespaceName) -> bool {
        let known = self.known.lock();
        known.namespaces.get(name).is_some_and(|namespace| {
            namespace.assurance() == Assurance::Bft && known.hears(name, namespace.id())
        })
    }

    /// The namespace called `name`, as [`Client::namespace`] has it, unless
    /// it is [unanchored](Client::unanchored): one this client may read and
    /// write by what it last learned.
    #[must_use]
    pub fn usable(&self, name: &NamespaceName) -> Option<NamespaceId> {
        self.namespace(name).filter(|_| !self.unanchored(name))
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

    /// Where the namespace named `name` lives, as the global meta shard's
    /// committee proves, or as enough of its members say alike: `None`
    /// when the client finds in no global meta shard, or its members do
    /// not answer. The client follows the global meta shard's committee
    /// from its charter on, through each succession the committee before
    /// signed.
    #[cfg(feature = "bft")]
    pub async fn find(&self, name: &NamespaceName) -> Option<Found> {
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

    /// Finds the namespace named `name` in the global meta shard, as
    /// [`Client::find`] does, and routes it from now on: to the shard and
    /// committee that keep a Byzantine fault tolerant namespace, or as the
    /// region meta of a crash fault tolerant namespace's operator maps it.
    /// One the global meta shard does not name, or that this client finds
    /// in none, it looks for in the [directory](Client::listing) of those
    /// that share shards. Its id, or `None` when nothing found leads to it:
    /// no namespace goes by the name, its operator has not said where its
    /// region meta listens, or no node of it answers with the namespace.
    #[cfg(feature = "bft")]
    pub async fn learn_named(&self, name: &NamespaceName) -> Option<NamespaceId> {
        if self.global.is_some() {
            let found = self.find(name).await?;
            if found != Found::Unnamed {
                return self.take_up(name, found).await;
            }
        }
        Lodging::new(self).lodged(name).await.ok()?
    }

    /// The namespace named `name`, by what this client believes most: the
    /// charter it was given of it, or the global meta shard, if it finds in
    /// one, or the [directory](Client::listing) of the namespaces that share
    /// shards, if it was given one, or, of a crash fault tolerant one neither names, the region
    /// meta it learned the shards from. That one it asks again about a
    /// name it does not know, as of a namespace made since.
    ///
    /// # Errors
    ///
    /// [`Unresolved`].
    #[cfg(feature = "bft")]
    pub async fn resolve(&self, name: &NamespaceName) -> Result<NamespaceId, Unresolved> {
        let mut known = self.known.lock().namespaces.get(name).copied();
        if let Some(namespace) = known
            && self.known.lock().vouched.contains(&namespace.id())
        {
            return Ok(namespace.id());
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
            known = self.known.lock().namespaces.get(name).copied();
        }
        let namespace = known.ok_or(Unresolved::Unnamed)?;
        match namespace.assurance() {
            Assurance::Cft => Ok(namespace.id()),
            Assurance::Bft | _ => Err(Unresolved::Unanchored),
        }
    }

    /// Routes the namespace named `name` as `found` says; its id, or
    /// `None` when that leads nowhere.
    #[cfg(feature = "bft")]
    async fn take_up(&self, name: &NamespaceName, found: Found) -> Option<NamespaceId> {
        match found {
            Found::Shards {
                namespace,
                map,
                standings,
            } => {
                self.known.lock().keep(name, map, standings);
                Some(namespace)
            }
            Found::Region {
                namespace,
                region: Some(region),
                ..
            } => {
                if !self.learn_from(region.entries().clone()).await {
                    return None;
                }
                (self.namespace(name)? == namespace).then_some(namespace)
            }
            Found::Region { .. } | Found::Unnamed | _ => None,
        }
    }

    /// Finds the Byzantine fault tolerant namespace of `held`, a shard
    /// that no longer holds what this client asked of it, again by the
    /// name this client found it by, so that it routes by the shards that
    /// keep it now; whether it found it again.
    #[cfg(feature = "bft")]
    async fn found_again(&self, held: &Shard) -> bool {
        let name = self
            .known
            .lock()
            .namespaces
            .iter()
            .find(|(_, known)| {
                known.id() == held.namespace() && known.assurance() == Assurance::Bft
            })
            .map(|(name, _)| name.clone());
        match name {
            Some(name) => self.learn_named(&name).await.is_some(),
            None => false,
        }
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
    /// namespace of each, and the committee it believes keeps it.
    #[cfg(feature = "bft")]
    #[must_use]
    pub fn committees(&self) -> BTreeMap<ShardId, (NamespaceId, BTreeSet<NodeId>)> {
        self.known.lock().committees()
    }

    /// Finds the shards of each Byzantine fault tolerant namespace this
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

    /// Proofs of `registry`'s keys in each of `spans`, all of one state,
    /// which a shard that follows the registry `takes`: from one member
    /// of `members` after another, until one gives such proofs. A member
    /// this client cannot reach, or whose proofs the shard would not
    /// take, is passed over.
    #[cfg(feature = "bft")]
    pub async fn listed(
        &self,
        registry: ShardId,
        members: impl IntoIterator<Item = NodeId>,
        spans: Vec<Span>,
        takes: impl Fn(&Listed) -> bool,
    ) -> Option<Listed> {
        let request = Request::Shard(registry, Call::Listed(spans));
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

    /// How `shard`, which `standing` says where it stands, went on past
    /// that epoch: the successions one of its members there tells, each
    /// checked against the committee before it. It asks one member after
    /// another until one tells a chain that checks, and returns none when
    /// none does, or the shard went on no further.
    #[cfg(feature = "bft")]
    pub async fn successions(&self, shard: ShardId, standing: &Standing) -> Vec<Succession> {
        let request = Request::Shard(shard, Call::Successions(standing.epoch().get()));
        for (id, peer) in standing.peers() {
            let Some(Reply::Successions(bytes)) =
                self.ask_member(*id, peer.clone(), &request).await
            else {
                continue;
            };
            let Ok(successions) = Onward::decode(&bytes).map(Onward::into_successions) else {
                continue;
            };
            let chained =
                Succession::chain(standing.vouchers(), standing.epoch(), &successions).is_ok();
            if chained && !successions.is_empty() {
                return successions;
            }
        }
        Vec::new()
    }

    /// The split of `shard`, which `standing` says where it stands, and
    /// the handover of its keys that a quorum of its committee there
    /// endorsed, each with their signatures, as one of its members tells:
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
                proof.claimed() == shard && proof.open(standing.vouchers()).is_ok()
            });
            if proof.is_some() {
                return proof;
            }
        }
        None
    }

    /// Routes each namespace by `registry` from now on, once it holds
    /// every key of the namespace, and reaches the nodes at `peers`.
    fn adopt(&self, registry: &Registry, peers: BTreeMap<NodeId, Peer>) {
        let mut known = self.known.lock();
        let heard: Vec<(&NamespaceName, &Namespace)> = registry
            .namespaces()
            .filter(|(name, namespace)| known.hears(name, namespace.id()))
            .collect();
        known.namespaces.extend(
            heard
                .iter()
                .map(|(name, namespace)| ((*name).clone(), **namespace)),
        );
        known.mixes = registry.mixed().copied().collect();
        known.gateways = registry.gateways().copied().collect();
        known.judges = registry.judges().map(JudgeNode::node).collect();
        known.searchable = registry
            .namespaces()
            .map(|(_, namespace)| (namespace.id(), registry.searchable(namespace.id())))
            .filter(|(_, searchable)| *searchable != Searchable::Not)
            .collect();
        // Of a Byzantine fault tolerant shard, no committee signed what a
        // region meta says: only where its keys may be is taken from it.
        known.claimed = heard
            .iter()
            .filter(|(_, namespace)| namespace.assurance() == Assurance::Bft)
            .filter_map(|(_, namespace)| registry.map(namespace.id()))
            .flat_map(|map| map.iter().map(Shard::id).collect::<Vec<_>>())
            .collect();
        known.placed = replicas(registry, |namespace| {
            namespace.assurance() == Assurance::Cft
        });
        known.fast = replicas(registry, |namespace| {
            namespace.assurance() == Assurance::Cft
                && registry.durability(namespace.id()) == Durability::Fast
        });
        known.apps = registry
            .namespaces()
            .map(|(_, namespace)| {
                let id = namespace.id();
                let apps = registry
                    .apps(id)
                    .map(|(app, digest)| (app.clone(), digest))
                    .collect();
                (id, (apps, registry.fuel(id)))
            })
            .collect();
        for (_, namespace) in heard {
            if let Some(map) = registry.map(namespace.id()) {
                drop(known.maps.insert(namespace.id(), map));
            }
        }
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
        let id = self.provers.lock().member(shard, committee, self.beside)?;
        let (id, peer) = self.keeper(shard, id)?;
        let reply = self
            .ask_member(id, peer, &Request::Shard(shard, call))
            .await;
        if reply.is_none() {
            self.provers.lock().pass(shard, committee, id);
        }
        reply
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
        let id = self.provers.lock().member(shard, committee, self.beside)?;
        let (id, peer) = self.keeper(shard, id)?;
        let request = Request::Shard(shard, Call::Certified(Box::new(call.clone())));
        let reply = self.ask_member(id, peer, &request).await;
        let answer = match reply.and_then(proved::shown) {
            Some(certified) => self.check(shard, call, &certified).await,
            None => None,
        };
        // What the node beside this client does not prove yet cost nothing
        // to ask for: it is asked first again.
        if answer.is_none() && self.beside != Some(id) {
            self.provers.lock().pass(shard, committee, id);
        }
        answer
    }

    /// What `certified` shows, if its certificate is one that whoever vouches
    /// for `shard` signed: the committee this client followed the shard to,
    /// if a quorum of it said lately that it sits still, or, when that one
    /// did not sign it, the one its members then lead on to.
    #[cfg(feature = "bft")]
    async fn vouched<'c>(&self, shard: ShardId, certified: &'c Certified) -> Option<Vouched<'c>> {
        let known = self.anchor(shard)?.checked(moment(self.time.now()));
        let vouched = known.and_then(|anchor| certified.open(anchor.vouchers()).ok());
        if vouched.is_some() {
            return vouched;
        }
        let newer = self.follow(shard).await?;
        certified.open(newer.vouchers()).ok()
    }

    /// The answer to `call` that `certified` proves, if it is [vouched for](Client::vouched).
    #[cfg(feature = "bft")]
    async fn check(&self, shard: ShardId, call: &Call, certified: &Certified) -> Option<Reply> {
        let vouched = self.vouched(shard, certified).await?;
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
    /// keeps, as an ingress this client signs: hands it to as many
    /// members as must agree, then asks what became of it until one
    /// member proves, or enough agree, it settled.
    #[cfg(feature = "bft")]
    async fn write(
        &self,
        committee: &BTreeSet<NodeId>,
        shard: ShardId,
        call: Call,
    ) -> Option<Reply> {
        let (command, grounds) = match call {
            Call::Propose(command) => (command, None),
            Call::Grounded(command, proofs) => {
                let proofs: Option<Vec<_>> =
                    proofs.iter().map(|bytes| proved::decode(bytes)).collect();
                (*command, Some(Grounds::new(proofs?)?))
            }
            Call::Begin
            | Call::Get { .. }
            | Call::Latest(_)
            | Call::LatestRange(_)
            | Call::LatestRanking(_)
            | Call::LatestIndexing(_)
            | Call::LatestSlice(..)
            | Call::LatestGraph(_)
            | Call::AsOf(_)
            | Call::Moving(_)
            | Call::Fate(_)
            | Call::Locked(_)
            | Call::Search(_)
            | Call::Route(_)
            | Call::Procedures
            | Call::Query(_)
            | Call::Face(_)
            | Call::Readiness(_)
            | Call::Run(_)
            | Call::Rehearse(_)
            | Call::Hold(_)
            | Call::Chunk(_)
            | Call::Await { .. }
            | Call::Scan { .. }
            | Call::Submit(_)
            | Call::Status { .. }
            | Call::Watch { .. }
            | Call::Certified(_)
            | Call::Txn(..)
            | Call::Deliver(..)
            | Call::Listed(_)
            | Call::Successions(_)
            | Call::Reshaped
            | Call::Parcel { .. }
            | Call::Digests(_)
            | Call::Accept { .. }
            | Call::Witness { .. } => return None,
        };
        let target = self.target(shard)?;
        let signer = self.signer.as_ref()?;
        if grounds.is_some() {
            let calls = signer.sign(&target, command, self.time.now(), grounds.as_ref())?;
            return self.settle(committee, shard, calls).await;
        }
        let bytes = command.encode().ok()?.payload().to_vec();
        self.batched(committee, &target, signer, bytes).await
    }

    /// Writes `command`, the bytes of a command, to the shard `target`
    /// that `committee` keeps, signed by `signer` with the writes to it
    /// that wait meanwhile, as the docs of [`batch`] tell.
    #[cfg(feature = "bft")]
    async fn batched(
        &self,
        committee: &BTreeSet<NodeId>,
        target: &Shard,
        signer: &Signer,
        command: Vec<u8>,
    ) -> Option<Reply> {
        let shard = target.id();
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
        let calls = signer.sign_batch(target, commands, self.time.now());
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
        let first = usize::try_from(turn)
            .unwrap_or_default()
            .checked_rem(committee.len())
            .unwrap_or_default();
        let (Some(mut hearing), Some(tally)) = (
            Hearing::new(committee.len(), asks.len()),
            Tally::new(committee.len()),
        ) else {
            return vec![None; asks.len()];
        };
        let write = Write::new(shard, &submit, &asks, first, tally.wanted(&submit));
        self.hand_in(committee, write, &mut hearing).await;
        // Members that take longer to settle an ingress than the client
        // waits still hand it on: the client watches for what became of
        // it, as enough members agree once a height they apply settles it,
        // until it settled, or until it expired on every member's clock. A
        // watch that ends unsettled sooner than a pause is not asked again
        // before the pause is over. In some rounds the write is handed to
        // one more member too, in case the one that took it did not pass
        // it on.
        for round in 0..STATUS_POLLS {
            if hearing.heard() {
                break;
            }
            let asked = self.ask_round(committee, write, hearing.unheard(), round);
            let asked = std::pin::pin!(asked);
            let paused = std::pin::pin!(self.time.pause(STATUS_PAUSE));
            let (heard, rest) = match futures_util::future::select(asked, paused).await {
                futures_util::future::Either::Left((heard, rest)) => (heard, Some(rest)),
                futures_util::future::Either::Right(((), asked)) => (asked.await, None),
            };
            let answered = heard.into_iter();
            for (id, slots, reply) in
                answered.filter_map(|(id, slots, a)| Some((id, slots, a.ok()?)))
            {
                hearing.hear(id, &slots, reply);
            }
            if let Some(rest) = rest.filter(|_| !hearing.heard()) {
                rest.await;
            }
        }
        if hearing.heard() {
            self.hands.earn();
        }
        hearing.told()
    }

    /// One round, the `round`-th, of asking after `write` once it was
    /// handed in: as many members as must agree, from the one after the
    /// first by `round`, watch for the ingresses in `unheard`; in some
    /// rounds ([`handed_on`]) one more member is handed the write too.
    #[cfg(feature = "bft")]
    async fn ask_round(
        &self,
        committee: &BTreeSet<NodeId>,
        write: Write<'_>,
        unheard: Vec<usize>,
        round: u128,
    ) -> Vec<(NodeId, Vec<usize>, Result<Reply, Missed>)> {
        let watching = watch(unheard.iter().filter_map(|slot| write.asks().get(*slot)));
        let steps = usize::try_from(round).unwrap_or_default();
        let present = self.present(committee);
        let watchers = committee
            .iter()
            .cycle()
            .skip(write.first().saturating_add(steps))
            .take(committee.len())
            .filter(|id| present(id))
            .take(write.wanted())
            .filter_map(|id| self.keeper(write.shard(), *id));
        let mut asked: Vec<_> = watching
            .map(|watching| {
                watchers
                    .map(|(id, peer)| {
                        let request = Request::Shard(write.shard(), watching.clone());
                        self.heard(id, peer, request, unheard.clone()).boxed()
                    })
                    .collect()
            })
            .unwrap_or_default();
        // A member busy with many writes takes long to settle each, and
        // handing them to more members only adds to its load: the write
        // goes to more members ever more seldom, and only as often as the
        // client's writes settle.
        let again = handed_on(round)
            .and_then(|more| {
                let others = committee.iter().cycle();
                let others = others.skip(write.first().saturating_add(more));
                others.take(committee.len()).find(|id| present(id))
            })
            .filter(|_| self.hands.spend())
            .and_then(|id| self.keeper(write.shard(), *id));
        if let Some((id, peer)) = again {
            let request = Request::Shard(write.shard(), write.submit().clone());
            asked.push(self.heard(id, peer, request, write.slots()).boxed());
        }
        futures_util::future::join_all(asked).await
    }

    /// Hands `write` to one member of `committee`, the first of its
    /// turn, and meanwhile has as many members after it as must agree with
    /// it watch for its ingresses, until they do: what they tell goes to
    /// `hearing`. A member that cannot be reached is replaced by the next;
    /// one that is slow is not.
    #[cfg(feature = "bft")]
    async fn hand_in(&self, committee: &BTreeSet<NodeId>, write: Write<'_>, hearing: &mut Hearing) {
        let present = self.present(committee);
        let mut members = committee
            .iter()
            .cycle()
            .skip(write.first())
            .take(committee.len())
            .filter(|id| present(id))
            .filter_map(|id| self.keeper(write.shard(), *id));
        let handing = Request::Shard(write.shard(), write.submit().clone());
        let mut heard = FuturesUnordered::new();
        let hand = |(id, peer)| self.heard(id, peer, handing.clone(), write.slots()).boxed();
        let mut handed = members.next();
        heard.extend(handed.clone().map(hand));
        let watching = watch(write.asks()).map(|watching| Request::Shard(write.shard(), watching));
        for (id, peer) in members.by_ref().take(write.wanted().saturating_sub(1)) {
            if let Some(request) = &watching {
                heard.push(self.heard(id, peer, request.clone(), write.slots()).boxed());
            }
        }
        while let Some((id, slots, answer)) = heard.next().await {
            match answer {
                Ok(reply) => hearing.hear(id, &slots, reply),
                // Only the member handed the write is replaced: a watcher
                // that cannot be reached leaves the rest to the rounds
                // after.
                Err(Missed::Unanswered) if handed.as_ref().is_some_and(|(to, _)| *to == id) => {
                    handed = members.next();
                    heard.extend(handed.clone().map(hand));
                }
                Err(Missed::Unanswered | Missed::Late) => {}
            }
            if hearing.heard() {
                break;
            }
        }
    }

    /// Makes `request` on the member `id`, reached at `peer`, about the
    /// ingresses in `slots`: the member and the slots, with the reply.
    #[cfg(feature = "bft")]
    async fn heard(
        &self,
        id: NodeId,
        peer: Peer,
        request: Request,
        slots: Vec<usize>,
    ) -> (NodeId, Vec<usize>, Result<Reply, Missed>) {
        // A member that holds no replica of the shard, or is behind and
        // answers as one, is asked again no sooner than one that did not
        // answer: the write goes to another meanwhile.
        let answer = match self.ask_once(id, peer, &request).await {
            Ok(Reply::NoReplica) => Err(Missed::Unanswered),
            answer => answer,
        };
        self.note(id, &answer);
        (id, slots, answer)
    }

    /// Whether to hand a write to, or ask after one, each member of
    /// `committee` now: all but those the client counts away, unless it
    /// counts them all away, when it asks each as before.
    #[cfg(feature = "bft")]
    fn present(&self, committee: &BTreeSet<NodeId>) -> impl Fn(&NodeId) -> bool + use<'_, R, T> {
        let now = self.time.now();
        let everyone = self.absent.all_away(committee, now);
        move |id| everyone || self.absent.asks(*id, now)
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
            // A write waits as long as its ingress may still apply.
            let reply = if self.signer.is_some() {
                self.write(&committee, shard, call).await
            } else {
                self.call_nodes(shard, call).await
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
            let reply = self.time.within(CALL_TIMEOUT, read).await.flatten();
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
        let request = Request::Shard(shard, call);
        self.time
            .within(CALL_TIMEOUT, self.route(shard, &request))
            .await
            .flatten()
    }

    /// The Byzantine fault tolerant shard `shard`, as the client knows it.
    /// One of no namespace's own, as a directory's, is founded as one of the
    /// default namespace.
    #[cfg(feature = "bft")]
    fn target(&self, shard: ShardId) -> Option<Shard> {
        let known = self.known.lock();
        let mapped = known
            .maps
            .values()
            .find_map(|map| map.iter().find(|held| held.id() == shard).cloned());
        let anchored = known.anchors.contains_key(&shard);
        drop(known);
        mapped.or_else(|| anchored.then(|| Shard::whole(NamespaceId::DEFAULT, shard)))
    }

    /// Makes `request` on the member `id`, reached at `peer`: its reply,
    /// or `None` when it did not answer in time.
    async fn ask_member(&self, id: NodeId, peer: Peer, request: &Request) -> Option<Reply> {
        self.ask_once(id, peer, request).await.ok()
    }

    /// Makes `request` on the member `id`, reached at `peer`: its reply,
    /// or why there is none.
    async fn ask_once(&self, id: NodeId, peer: Peer, request: &Request) -> Result<Reply, Missed> {
        match self
            .time
            .within(ASK_TIMEOUT, self.reach.reach(id, &peer, request))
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

/// The replicas of each shard of the namespaces in `registry` that
/// `chosen` picks.
fn replicas(
    registry: &Registry,
    chosen: impl Fn(&Namespace) -> bool,
) -> BTreeMap<ShardId, BTreeSet<NodeId>> {
    registry
        .namespaces()
        .filter(|(_, namespace)| chosen(namespace))
        .filter_map(|(_, namespace)| registry.map(namespace.id()))
        .flat_map(|map| map.iter().map(Shard::id).collect::<Vec<_>>())
        .filter_map(|shard| Some((shard, registry.placement(shard)?.replicas().clone())))
        .collect()
}

impl<R: Reach, T: Time> Shards for Client<R, T> {
    fn locate(&self, namespace: NamespaceId, key: &[u8]) -> Option<ShardId> {
        let known = self.known.lock();
        Some(known.maps.get(&namespace)?.locate(key).id())
    }

    fn partitions(&self, namespace: NamespaceId) -> Vec<(RangeInclusive<Vgp>, ShardId)> {
        let Some(map) = self.known.lock().maps.get(&namespace).cloned() else {
            return Vec::new();
        };
        let run = |(part, shard): (Span, &Shard)| {
            let slots = Slots::of(&part)?;
            let [first, last] = [slots.first(), slots.last()].map(|slot| Vgp::new(slot.get()));
            Some((first..=last, shard.id()))
        };
        map.parts(&Span::FULL).filter_map(run).collect()
    }

    fn located(&self, namespace: NamespaceId, key: &[u8]) -> Option<Shard> {
        let known = self.known.lock();
        Some(known.maps.get(&namespace)?.locate(key).clone())
    }

    fn assurance(&self, namespace: NamespaceId) -> Option<Assurance> {
        let known = self.known.lock();
        known
            .namespaces
            .values()
            .find(|named| named.id() == namespace)
            .map(Namespace::assurance)
    }

    async fn refresh(&self) -> Vec<Shard> {
        let _learned: bool = self.learn().await;
        self.shards()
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
        let home = self.known.lock().homes.get(&shard).copied();
        #[cfg(feature = "bft")]
        if let Some(home) = home {
            // Its state would weigh on every call, of any shard.
            let ask = |asked| self.call_held(home.shard(), asked);
            return Box::pin(home.call(self.target(shard)?, call, ask)).await;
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
    /// places them, when its namespace takes writes on the fast path.
    fn fast(&self, shard: ShardId) -> Option<Witnesses> {
        // A committee's shard takes no write on the fast path, whatever a
        // region meta says of it.
        #[cfg(feature = "bft")]
        if self.committee(shard).is_some() {
            return None;
        }
        let replicas = self.known.lock().fast.get(&shard)?.clone();
        let seq = self.fasts.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        let given_up = {
            let mut given_up = self.given_up.lock();
            // A shard holds what lies a window below this write once it applied.
            given_up.retain(|&gave_up| gave_up.saturating_add(FastId::WINDOW) > seq);
            given_up.iter().copied().collect::<GivenUp>()
        };
        Some(Witnesses::new(FastId::new(self.origin, seq), replicas).giving_up(given_up))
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
        let vouched = self.vouched(shard, &certified).await?;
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

    /// Names a write given up on in every write after, until one of them
    /// applied.
    fn finished(&self, write: &Witnesses, end: Ended) {
        let mut given_up = self.given_up.lock();
        match end {
            Ended::GaveUp => drop(given_up.insert(write.id().seq())),
            Ended::Applied => {
                for seq in write.given_up().clone() {
                    let _named = given_up.remove(&seq);
                }
            }
        }
    }

    fn holders(&self, shard: ShardId) -> Option<BTreeSet<NodeId>> {
        #[cfg(feature = "bft")]
        if let Some(committee) = self.committee(shard) {
            return Some(committee);
        }
        self.known.lock().placed.get(&shard).cloned()
    }

    async fn call_on(&self, shard: ShardId, node: NodeId, call: Call) -> Option<Reply> {
        let (id, peer) = self.keeper(shard, node)?;
        self.ask_member(id, peer, &Request::Shard(shard, call))
            .await
    }

    fn installed(&self, namespace: NamespaceId, app: &AppName) -> Option<(Digest, Fuel)> {
        let known = self.known.lock();
        let installed = known
            .apps
            .get(&namespace)
            .and_then(|(apps, fuel)| Some((*apps.get(app)?, *fuel)));
        drop(known);
        installed
    }

    fn searchable(&self, namespace: NamespaceId) -> Option<Searchable> {
        let known = self.known.lock();
        let declared = known.searchable.get(&namespace).copied();
        let mapped = known.maps.contains_key(&namespace);
        drop(known);
        // Every namespace this client knows is not searchable unless declared.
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
