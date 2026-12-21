//! The client over the network: it learns where the shards are from any
//! node, and finds each shard's leader by following the leaders replicas
//! name. It reads a Byzantine fault tolerant shard from its committee, and
//! believes only what enough members answer alike.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

#[cfg(feature = "bft")]
use futures_util::FutureExt as _;
use futures_util::StreamExt as _;
use futures_util::stream::FuturesUnordered;
use oleaph_consensus::{FastId, GivenUp, NodeId, Peer};
use oleaph_meta::{
    Assurance, Durability, Gateway, JudgeNode, Mix, Namespace, NamespaceName, Registry,
};
use oleaph_shard::{NamespaceId, Shard, ShardId, ShardMap};
use oleaph_storage::{AppName, Deadline, Digest, Fuel, Searchable, TxnId};
use parking_lot::Mutex;

#[cfg(feature = "bft")]
use self::absent::Absent;
#[cfg(feature = "bft")]
use self::batch::{Batching, Joined, Turn, yielded};
#[cfg(feature = "bft")]
use self::budget::Budget;
#[cfg(feature = "bft")]
use self::carry::{Carries, Lands};
#[cfg(feature = "bft")]
use self::find::{Following, Global};
#[cfg(feature = "bft")]
use self::hand::{Hearing, Write};
use crate::across::Mixed;
use crate::agree::Tally;
#[cfg(feature = "bft")]
use crate::proved::{self, Provers};
use crate::remote::{Call, JUDGE_PATIENCE, Judging, Placed, Reach, Reply, Request};
use crate::shards::{Ended, Shards, Witnesses};
#[cfg(feature = "bft")]
use crate::signed::{STATUS_PAUSE, STATUS_POLLS, Signer, moment, watch};
#[cfg(feature = "bft")]
use crate::terms::claim;
#[cfg(feature = "bft")]
use oleaph_bft::{Listed, Succession};
#[cfg(feature = "bft")]
use oleaph_meta::global::{Finding, Found, Standing, Step};
#[cfg(feature = "bft")]
use oleaph_storage::Span;

#[cfg(feature = "bft")]
mod absent;
#[cfg(feature = "bft")]
mod batch;
#[cfg(feature = "bft")]
mod budget;
#[cfg(feature = "bft")]
mod carry;
#[cfg(feature = "bft")]
pub use self::carry::{Carriage, Carried, Uncarried};
#[cfg(feature = "bft")]
mod find;
#[cfg(feature = "bft")]
mod hand;

/// Every how many rounds of asking after a write that did not settle the
/// client hands it to one more member: some seconds apart, as each round
/// takes a pause at least.
#[cfg(feature = "bft")]
const HAND_AGAIN: u128 = 16;

/// How long a client waits for a call on a shard, retries included.
const CALL_TIMEOUT: Duration = Duration::from_secs(3);

/// How many nodes a client tries before it gives up on a call.
const ROUTE_TRIES: usize = 30;

/// How long a client waits before it tries a node no one named.
const ROUTE_BACKOFF: Duration = Duration::from_millis(50);

/// How long a client waits for one member of a committee before it asks
/// another in its place.
const ASK_TIMEOUT: Duration = Duration::from_secs(1);

/// A clock and a timer: the runtime a client runs on.
pub trait Time: Sync {
    /// Now, on the clock that coordinators share.
    fn now(&self) -> Deadline;

    /// Waits `length`.
    fn pause(&self, length: Duration) -> impl Future<Output = ()> + Send;

    /// Runs `future` for at most `limit`: its output, or `None` when it
    /// took longer.
    fn within<F>(
        &self,
        limit: Duration,
        future: F,
    ) -> impl Future<Output = Option<F::Output>> + Send
    where
        F: Future + Send,
        F::Output: Send;
}

/// A client of a cluster, reached through `R` on the runtime `T`.
#[derive(Debug)]
pub struct Client<R, T> {
    reach: R,
    time: T,
    known: Mutex<Known>,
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
    /// The global meta shard it finds namespaces in, if any.
    #[cfg(feature = "bft")]
    global: Mutex<Option<Global>>,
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
    /// Where the members of Byzantine fault tolerant shards found by
    /// name listen.
    members: BTreeMap<NodeId, Peer>,
    /// The node that last answered for each shard.
    leaders: BTreeMap<ShardId, NodeId>,
    /// The committee of each Byzantine fault tolerant shard.
    committees: BTreeMap<ShardId, BTreeSet<NodeId>>,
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
    /// Routes the Byzantine fault tolerant namespace `namespace`, named
    /// `name`, by `map`, whose shards stand as `standings` say.
    #[cfg(feature = "bft")]
    fn keep(
        &mut self,
        name: &NamespaceName,
        map: ShardMap,
        standings: &BTreeMap<ShardId, Standing>,
    ) {
        let namespace = Namespace::new(map.namespace(), Assurance::Bft);
        let _named = self.namespaces.insert(name.clone(), namespace);
        let _mapped = self.maps.insert(map.namespace(), map);
        for (shard, standing) in standings {
            let committee = standing.vouchers().committee().members().collect();
            let _seated = self.committees.insert(*shard, committee);
            self.members.extend(standing.peers().clone());
        }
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
                members: BTreeMap::new(),
                leaders: BTreeMap::new(),
                committees: BTreeMap::new(),
                fast: BTreeMap::new(),
                placed: BTreeMap::new(),
                gateways: Vec::new(),
                judges: Vec::new(),
                searchable: BTreeMap::new(),
            }),
            origin,
            txns: AtomicU64::new(0),
            fasts: AtomicU64::new(0),
            judged: AtomicU64::new(0),
            given_up: Mutex::new(BTreeSet::new()),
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
            global: Mutex::new(None),
        }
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
    /// shard, whose charter names `first`, its first committee and where
    /// they listen; see [`Client::find`].
    #[cfg(feature = "bft")]
    #[must_use]
    pub fn finding(self, shard: ShardId, first: &oleaph_bft::Change) -> Self {
        *self.global.lock() = Some(Global::chartered(shard, first));
        self
    }

    /// Where the namespace named `name` lives, as the global meta shard's
    /// committee proves, or as enough of its members say alike: `None`
    /// when the client finds in no global meta shard, or its members do
    /// not answer. The client follows the global meta shard's committee
    /// from its charter on, through each succession the committee before
    /// signed.
    #[cfg(feature = "bft")]
    pub async fn find(&self, name: &NamespaceName) -> Option<Found> {
        let global = self.follow().await?;
        let (shard, committee) = global.vouch(&mut self.provers.lock());
        let Reply::Begun { at, .. } = self.read(&committee, Call::Begin, shard).await? else {
            return None;
        };
        let mut finding = Finding::new(name.clone());
        loop {
            let call = Call::Get {
                at,
                key: finding.key(),
            };
            let Reply::Value(value) = self.read(&committee, call, shard).await? else {
                return None;
            };
            match finding.read(value.as_deref()).ok()? {
                Step::Read(next) => finding = next,
                Step::Found(found) => return Some(found),
                _ => return None,
            }
        }
    }

    /// Finds the namespace named `name` in the global meta shard, as
    /// [`Client::find`] does, and routes it from now on: to the shard and
    /// committee that keep a Byzantine fault tolerant namespace, or as the
    /// region meta of a crash fault tolerant namespace's operator maps it.
    /// Its id, or `None` when nothing found leads to it: no namespace goes
    /// by the name, its operator has not said where its region meta
    /// listens, or no node of it answers with the namespace.
    #[cfg(feature = "bft")]
    pub async fn learn_named(&self, name: &NamespaceName) -> Option<NamespaceId> {
        match self.find(name).await? {
            Found::Shards {
                namespace,
                map,
                standings,
            } => {
                let mut provers = self.provers.lock();
                for (shard, standing) in &standings {
                    provers.learn(*shard, standing.vouchers().clone());
                }
                drop(provers);
                self.known.lock().keep(name, map, &standings);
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

    /// The global meta shard this client finds in, followed on to the
    /// newest epoch its members tell of.
    #[cfg(feature = "bft")]
    async fn follow(&self) -> Option<Global> {
        let mut following = Following::from(self.global.lock().clone()?);
        while let Some((id, peer, request)) = following.next() {
            let reply = self.ask_member(id, peer, &request).await;
            following.take(id, reply);
        }
        let global = following.into_global();
        *self.global.lock() = Some(global.clone());
        Some(global)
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
            let Some(successions) = proved::successions(&bytes) else {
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

    /// The split of `shard`, which `standing` says where it stands, that a
    /// quorum of its committee there endorsed, with their signatures, as
    /// one of its members tells: it asks one member after another until
    /// one tells a split their signatures check for, and returns `None`
    /// when none does.
    #[cfg(feature = "bft")]
    pub async fn divided(
        &self,
        shard: ShardId,
        standing: &Standing,
    ) -> Option<(oleaph_bft::Division, oleaph_bft::Signatures)> {
        let request = Request::Shard(shard, Call::Divided);
        for (id, peer) in standing.peers() {
            let Some(Reply::Divided(bytes)) = self.ask_member(*id, peer.clone(), &request).await
            else {
                continue;
            };
            if let Some(divided) = proved::divided(&bytes, shard, standing.vouchers()) {
                return Some(divided);
            }
        }
        None
    }

    /// Routes each namespace by `registry` from now on, once it holds
    /// every key of the namespace, and reaches the nodes at `peers`.
    fn adopt(&self, registry: &Registry, peers: BTreeMap<NodeId, Peer>) {
        let mut known = self.known.lock();
        known.namespaces.extend(
            registry
                .namespaces()
                .map(|(name, namespace)| (name.clone(), *namespace)),
        );
        known.mixes = registry.mixed().copied().collect();
        known.gateways = registry.gateways().copied().collect();
        known.judges = registry.judges().map(JudgeNode::node).collect();
        known.searchable = registry
            .namespaces()
            .map(|(_, namespace)| (namespace.id(), registry.searchable(namespace.id())))
            .filter(|(_, searchable)| *searchable != Searchable::Not)
            .collect();
        known.committees.extend(replicas(registry, |namespace| {
            namespace.assurance() == Assurance::Bft
        }));
        known.placed = replicas(registry, |_| true);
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
        for (_, namespace) in registry.namespaces() {
            if let Some(map) = registry.map(namespace.id()) {
                drop(known.maps.insert(namespace.id(), map));
            }
        }
        if !peers.is_empty() {
            known.peers = peers;
        }
    }

    /// The `attempt`th node to try for `shard`: the one that answered
    /// for it last, then each node in turn.
    fn guess(&self, shard: ShardId, attempt: usize) -> Option<(NodeId, Peer)> {
        let known = self.known.lock();
        let last = known.leaders.get(&shard).filter(|_| attempt == 0);
        let (id, peer) = if let Some(id) = last {
            (id, known.peers.get(id)?)
        } else {
            let turn = attempt.checked_rem(known.peers.len())?;
            known.peers.iter().nth(turn)?
        };
        Some((*id, peer.clone()))
    }

    /// `id` and its peer, if this client knows it.
    fn reached(&self, id: NodeId) -> Option<(NodeId, Peer)> {
        {
            let known = self.known.lock();
            if let Some(peer) = known.peers.get(&id).or_else(|| known.members.get(&id)) {
                return Some((id, peer.clone()));
            }
        }
        #[cfg(feature = "bft")]
        if let Some(global) = self.global.lock().as_ref() {
            return Some((id, global.peer(id)?.clone()));
        }
        None
    }

    /// Makes `request` on `shard`'s leader, following the leaders that
    /// replicas name, and pausing before a node no one named. A leader
    /// named that this client cannot reach is passed over.
    async fn route(&self, shard: ShardId, request: &Request) -> Option<Reply> {
        let mut named = None;
        for attempt in 0..ROUTE_TRIES {
            let target = named
                .take()
                .and_then(|id| self.reached(id))
                .or_else(|| self.guess(shard, attempt));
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

    /// Makes `call` on the members of `committee`, a Byzantine fault
    /// tolerant shard's: the reply enough of them give alike, or `None`
    /// when they do not agree. It asks as many as must agree, and once
    /// they all answered without agreeing, one more at a time: in place of
    /// one that was silent, behind, or answered otherwise.
    async fn agree(
        &self,
        committee: &BTreeSet<NodeId>,
        call: Call,
        shard: ShardId,
    ) -> Option<Reply> {
        let mut tally = Tally::new(committee.len())?;
        let wanted = tally.wanted(&call);
        let request = Request::Shard(shard, call);
        let mut members = committee.iter().filter_map(|id| self.reached(*id));
        let asking = &request;
        let ask = |(id, peer): (NodeId, Peer)| async move {
            let answer = self.ask_once(id, peer.clone(), asking).await;
            (id, peer, answer)
        };
        let mut asked = FuturesUnordered::new();
        asked.extend(members.by_ref().take(wanted).map(ask));
        // A member whose answer was lost is asked once more, after the
        // rest: with as many members up as must agree, one lost message
        // would leave them short.
        let mut lost = Lost::default();
        while let Some((id, peer, answer)) = asked.next().await {
            let agreed = match answer {
                Ok(reply) => tally.add(reply),
                Err(Missed::Unanswered) => {
                    lost.lose(id, peer);
                    None
                }
                Err(Missed::Late) => None,
            };
            if agreed.is_some() {
                return agreed;
            }
            if asked.is_empty() {
                let next = members.next().or_else(|| lost.again());
                asked.extend(next.map(ask));
            }
        }
        None
    }

    /// Reads `call` from the members of `committee`, `shard`'s: the
    /// answer one member proves, or else the reply enough agree on.
    async fn read(
        &self,
        committee: &BTreeSet<NodeId>,
        call: Call,
        shard: ShardId,
    ) -> Option<Reply> {
        #[cfg(feature = "bft")]
        if let Some(proved) = self.prove(committee, &call, shard).await {
            return Some(proved);
        }
        self.agree(committee, call, shard).await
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
        let id = self.provers.lock().member(shard, committee)?;
        let (id, peer) = self.reached(id)?;
        let request = Request::Shard(shard, Call::Certified(Box::new(call.clone())));
        let reply = self.ask_member(id, peer, &request).await;
        let certified = match reply {
            Some(Reply::Certified(bytes)) => proved::decode(&bytes),
            _ => None,
        };
        let answer = match certified {
            Some(certified) => self.check(committee, shard, call, &certified).await,
            None => None,
        };
        if answer.is_none() {
            self.provers.lock().pass(shard, committee, id);
        }
        answer
    }

    /// The answer to `call` that `certified` proves, if its certificate is
    /// one that whoever vouches for `shard` signed.
    #[cfg(feature = "bft")]
    async fn check(
        &self,
        committee: &BTreeSet<NodeId>,
        shard: ShardId,
        call: &Call,
        certified: &oleaph_bft::Certified,
    ) -> Option<Reply> {
        let vouchers = self.vouchers(committee, shard).await?;
        let Ok(vouched) = certified.open(&vouchers) else {
            // Its committee may have changed since the client learned it.
            self.provers.lock().forget(shard);
            return None;
        };
        if let Call::Txn(id) = call {
            // The proof is the answer, for the shard that decides on it to
            // check again.
            let _standing = vouched.txn(*id).ok()?;
            let mut bytes = Vec::new();
            certified.encode(&mut bytes).ok()?;
            return Some(Reply::Certified(bytes));
        }
        let floor = self.provers.lock().floor(shard);
        proved::answer(call, &vouched, moment(self.time.now()), floor)
    }

    /// Who vouches for `shard`'s state, as the client learned it or as
    /// enough members of `committee` say alike.
    #[cfg(feature = "bft")]
    async fn vouchers(
        &self,
        committee: &BTreeSet<NodeId>,
        shard: ShardId,
    ) -> Option<oleaph_bft::Vouchers> {
        if let Some(known) = self.provers.lock().vouchers(shard) {
            return Some(known.clone());
        }
        let Reply::Vouchers(bytes) = self.agree(committee, Call::Vouchers, shard).await? else {
            return None;
        };
        let vouchers = proved::vouchers(&bytes)?;
        self.provers.lock().learn(shard, vouchers.clone());
        Some(vouchers)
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
                (*command, Some(oleaph_bft::Grounds::new(proofs?)?))
            }
            Call::Begin
            | Call::Get { .. }
            | Call::Latest(_)
            | Call::LatestRange(_)
            | Call::LatestRanking(_)
            | Call::LatestIndexing(_)
            | Call::LatestNeighbors(_)
            | Call::Search(_)
            | Call::Route(_)
            | Call::Procedures
            | Call::Hold(_)
            | Call::Chunk(_)
            | Call::Await { .. }
            | Call::Scan { .. }
            | Call::Submit(_)
            | Call::Status { .. }
            | Call::Watch { .. }
            | Call::Certified(_)
            | Call::Vouchers
            | Call::Txn(_)
            | Call::Listed(_)
            | Call::Successions(_)
            | Call::Divided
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
        let (mine, lead) = match self.batching.join(shard, command) {
            Joined::Lead(mine, lead) => (mine, lead),
            Joined::Wait(turn) => match turn.await.ok()? {
                Turn::Lead(mine, lead) => (mine, lead),
                Turn::Told(reply) => return reply,
            },
        };
        // The writes ready at the same moment join it first.
        yielded().await;
        let (flight, others) = self.batching.lead(&lead, oleaph_bft::SignedBatch::MAX - 1);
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
        // Landed: the writes that queued meanwhile go in the next batch.
        drop(flight);
        for (other, told) in others.into_iter().zip(replies) {
            other.tell(told);
        }
        reply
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
        // before the pause is over. Every so many rounds the write is handed
        // to one more member too, in case the one that took it did not pass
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
    /// first by `round`, watch for the ingresses in `unheard`; every
    /// [`HAND_AGAIN`] rounds, one more member is handed the write too.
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
            .filter_map(|id| self.reached(*id));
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
        // goes to one more member only every so many rounds, and only as
        // often as the client's writes settle.
        let handed =
            usize::try_from(round.checked_div(HAND_AGAIN).unwrap_or_default()).unwrap_or_default();
        let again = committee
            .iter()
            .cycle()
            .skip(write.first().saturating_add(handed))
            .take(committee.len())
            .filter(|_| round > 0 && round.checked_rem(HAND_AGAIN) == Some(0))
            .find(|id| present(id))
            .filter(|_| self.hands.spend())
            .and_then(|id| self.reached(*id));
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
            .filter_map(|id| self.reached(*id));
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
        match &answer {
            Ok(_) => self.absent.answered(id),
            Err(_) => self.absent.missed(id, self.time.now()),
        }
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
    /// the client knows it as one.
    fn committee(&self, shard: ShardId) -> Option<BTreeSet<NodeId>> {
        self.known.lock().committees.get(&shard).cloned()
    }

    /// The Byzantine fault tolerant shard `shard`, as the client knows it.
    #[cfg(feature = "bft")]
    fn target(&self, shard: ShardId) -> Option<Shard> {
        self.known
            .lock()
            .maps
            .values()
            .find_map(|map| map.iter().find(|known| known.id() == shard).cloned())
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
    /// or the leader it named instead, if any.
    async fn ask(
        &self,
        shard: ShardId,
        id: NodeId,
        peer: &Peer,
        request: &Request,
    ) -> Result<Reply, Option<NodeId>> {
        let reply = self
            .reach
            .reach(id, peer, request)
            .await
            .map_err(|_| None)?;
        if let Some(leader) = reply.redirect() {
            return Err(leader);
        }
        let _previous: Option<NodeId> = self.known.lock().leaders.insert(shard, id);
        Ok(reply)
    }
}

/// The members whose answers to a call were lost: each is asked again
/// once, after the rest.
#[derive(Debug, Default)]
struct Lost {
    /// Those to ask again, the last lost first.
    lost: Vec<(NodeId, Peer)>,
    /// Those asked again already.
    again: BTreeSet<NodeId>,
}

impl Lost {
    /// Notes that the answer of `id`, reached at `peer`, was lost.
    fn lose(&mut self, id: NodeId, peer: Peer) {
        if !self.again.contains(&id) {
            self.lost.push((id, peer));
        }
    }

    /// The member to ask again, if any is left.
    fn again(&mut self) -> Option<(NodeId, Peer)> {
        let (id, peer) = self.lost.pop()?;
        let _first = self.again.insert(id);
        Some((id, peer))
    }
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
    /// once it settled or expired.
    async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
        let committee = self.committee(shard);
        let reply = match committee {
            Some(committee) if !matches!(call, Call::Propose(_) | Call::Grounded(..)) => {
                self.time
                    .within(CALL_TIMEOUT, self.read(&committee, call, shard))
                    .await
            }
            // A write waits as long as its ingress may still apply.
            #[cfg(feature = "bft")]
            Some(committee) if self.signer.is_some() => {
                Some(self.write(&committee, shard, call).await)
            }
            Some(_) | None => {
                let request = Request::Shard(shard, call);
                self.time
                    .within(CALL_TIMEOUT, self.route(shard, &request))
                    .await
            }
        }
        .flatten()?;
        #[cfg(feature = "bft")]
        self.provers.lock().wrote(shard, &reply);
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

    fn now(&self) -> Deadline {
        self.time.now()
    }

    async fn pause(&self, length: Duration) {
        self.time.pause(length).await;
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
        let known = self.known.lock();
        let holders = known
            .committees
            .get(&shard)
            .or_else(|| known.placed.get(&shard))
            .cloned();
        drop(known);
        holders
    }

    async fn call_on(&self, shard: ShardId, node: NodeId, call: Call) -> Option<Reply> {
        let (id, peer) = self.reached(node)?;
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

#[cfg(feature = "bft")]
impl<R: Reach, T: Time> Lands for Client<R, T> {
    async fn settle(
        &self,
        committee: &BTreeSet<NodeId>,
        shard: ShardId,
        [submit, ask]: [Call; 2],
    ) -> Option<Reply> {
        self.settle_each(committee, shard, submit, vec![ask])
            .await
            .into_iter()
            .next()
            .flatten()
    }
}

#[cfg(feature = "bft")]
impl<R: Reach, T: Time> Carries for Client<R, T> {
    fn signer(&self) -> Option<&Signer> {
        self.signer.as_ref()
    }

    fn map(&self, namespace: NamespaceId) -> Option<ShardMap> {
        self.known.lock().maps.get(&namespace).cloned()
    }

    fn committee_of(&self, shard: ShardId) -> Option<BTreeSet<NodeId>> {
        self.committee(shard)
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
