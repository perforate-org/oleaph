//! The client over the network: it learns where the shards are from any
//! node, and finds each shard's leader by following the leaders replicas
//! name. It reads a Byzantine fault tolerant shard from its committee, and
//! believes only what enough members answer alike.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures_util::StreamExt as _;
use futures_util::stream::FuturesUnordered;
use oleaph_consensus::{FastId, GivenUp, NodeId, Peer};
use oleaph_meta::{Assurance, Durability, Gateway, Mix, Namespace, NamespaceName, Registry};
use oleaph_shard::{NamespaceId, Shard, ShardId, ShardMap};
use oleaph_storage::{Deadline, TxnId};
use parking_lot::Mutex;

#[cfg(feature = "bft")]
use self::batch::{Batching, Joined, Turn};
#[cfg(feature = "bft")]
use self::find::{Following, Global};
use crate::across::Mixed;
use crate::agree::Tally;
#[cfg(feature = "bft")]
use crate::proved::{self, Provers};
use crate::remote::{Call, Reach, Reply, Request};
use crate::shards::{Ended, Shards, Witnesses};
#[cfg(feature = "bft")]
use crate::signed::{STATUS_PAUSE, STATUS_POLLS, Signer, moment, settled};
#[cfg(feature = "bft")]
use crate::terms::claim;
#[cfg(feature = "bft")]
use oleaph_bft::{Listed, SignedBatch, Succession};
#[cfg(feature = "bft")]
use oleaph_meta::global::{Finding, Found, Standing, Step};
#[cfg(feature = "bft")]
use oleaph_storage::Span;

#[cfg(feature = "bft")]
mod batch;
#[cfg(feature = "bft")]
mod carry;
#[cfg(feature = "bft")]
pub use self::carry::{Carriage, Carried, Uncarried};
#[cfg(feature = "bft")]
mod find;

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
    /// The writes on the fast path this client gave up on, by number, that
    /// no write of it that applied since named.
    given_up: Mutex<BTreeSet<u64>>,
    /// Who this client writes to Byzantine fault tolerant shards as, if
    /// it signs its writes.
    #[cfg(feature = "bft")]
    signer: Option<Signer>,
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
    /// The nodes that serve Redis clients, and where.
    gateways: Vec<Gateway>,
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
                peers: entry,
                members: BTreeMap::new(),
                leaders: BTreeMap::new(),
                committees: BTreeMap::new(),
                fast: BTreeMap::new(),
                gateways: Vec::new(),
            }),
            origin,
            txns: AtomicU64::new(0),
            fasts: AtomicU64::new(0),
            given_up: Mutex::new(BTreeSet::new()),
            #[cfg(feature = "bft")]
            signer: None,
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

    /// Asks one node after another where the shards are and which
    /// namespaces there are, until one answers; whether one did.
    pub async fn learn(&self) -> bool {
        let peers = self.known.lock().peers.clone();
        self.learn_from(peers).await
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
        known.committees.extend(replicas(registry, |namespace| {
            namespace.assurance() == Assurance::Bft
        }));
        known.fast = replicas(registry, |namespace| {
            namespace.assurance() == Assurance::Cft
                && registry.durability(namespace.id()) == Durability::Fast
        });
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
        let mut asked = FuturesUnordered::new();
        for (id, peer) in members.by_ref().take(wanted) {
            asked.push(self.ask_member(id, peer, &request));
        }
        while let Some(reply) = asked.next().await {
            if let Some(agreed) = reply.and_then(|reply| tally.add(reply)) {
                return Some(agreed);
            }
            let next = asked.is_empty().then(|| members.next()).flatten();
            if let Some((id, peer)) = next {
                asked.push(self.ask_member(id, peer, &request));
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
            | Call::Await { .. }
            | Call::Scan { .. }
            | Call::Submit(_)
            | Call::Status { .. }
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
        let mine = match self.batching.join(shard, bytes) {
            Joined::Lead(mine) => mine,
            Joined::Wait(turn) => match turn.await.ok()? {
                Turn::Lead(mine) => mine,
                Turn::Told(reply) => return reply,
            },
        };
        // The writes ready at the same moment join it first.
        batch::yielded().await;
        let (lead, others) = self.batching.lead(shard, SignedBatch::MAX - 1);
        let commands = std::iter::once(mine)
            .chain(others.iter().map(|other| other.command().to_vec()))
            .collect();
        let calls = signer.sign_batch(&target, commands, self.time.now());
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
        for (other, told) in others.into_iter().zip(replies) {
            other.tell(told);
        }
        reply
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

    /// Hands `submit`, a signed ingress, to the shard `shard` that
    /// `committee` keeps, then asks with `ask` what became of it until one
    /// member proves, or enough agree, it settled.
    #[cfg(feature = "bft")]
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

    /// Hands `submit`, one or a batch of signed ingresses, to the shard
    /// `shard` that `committee` keeps, then asks with each of `asks` what
    /// became of its ingress until one member proves, or enough agree, it
    /// settled: the reply each stands for, in order, `None` where that is
    /// unknown.
    #[cfg(feature = "bft")]
    async fn settle_each(
        &self,
        committee: &BTreeSet<NodeId>,
        shard: ShardId,
        submit: Call,
        asks: Vec<Call>,
    ) -> Vec<Option<Reply>> {
        // Members that take longer to settle an ingress than the client
        // waits still hand it on: the client asks what became of it, as
        // one member proves or enough agree, until it settled, or until
        // it expired on every member's clock.
        let mut told = match self.agree(committee, submit, shard).await {
            Some(Reply::Statuses(statuses)) if statuses.len() == asks.len() => {
                statuses.into_iter().map(settled).collect()
            }
            Some(Reply::Status(status)) => vec![settled(status); asks.len()],
            Some(Reply::Statuses(_)) | None => vec![None; asks.len()],
            Some(other) => vec![Some(other); asks.len()],
        };
        for _ in 0..STATUS_POLLS {
            if told.iter().all(Option::is_some) {
                break;
            }
            self.time.pause(STATUS_PAUSE).await;
            let unsettled = told
                .iter_mut()
                .zip(&asks)
                .filter(|(told, _)| told.is_none());
            let asked = unsettled.map(|(slot, ask)| async move {
                *slot = match self.read(committee, ask.clone(), shard).await {
                    Some(Reply::Status(status)) => settled(status),
                    other => other,
                };
            });
            let _all: Vec<()> = futures_util::future::join_all(asked).await;
        }
        told
    }

    /// Makes `request` on the member `id`, reached at `peer`: its reply,
    /// or `None` when it did not answer in time.
    async fn ask_member(&self, id: NodeId, peer: Peer, request: &Request) -> Option<Reply> {
        self.time
            .within(ASK_TIMEOUT, self.reach.reach(id, &peer, request))
            .await?
            .ok()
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
        let committee = self.known.lock().committees.get(&shard).cloned();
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

    async fn call_on(&self, shard: ShardId, node: NodeId, call: Call) -> Option<Reply> {
        let (id, peer) = self.reached(node)?;
        self.ask_member(id, peer, &Request::Shard(shard, call))
            .await
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::future::Future;
    use std::io;
    use std::net::{Ipv4Addr, SocketAddr};
    use std::time::Duration;

    use futures_util::FutureExt as _;
    use oleaph_codec::{Reader, put_addr, put_bytes};
    use oleaph_consensus::{FastId, NodeId, Peer};
    use oleaph_crypto::{Algorithm, SigningKey};
    use oleaph_meta::{Assurance, Gateway, Mix, Namespace, NamespaceName, Placement, Registry};
    use oleaph_shard::{Epoch, NamespaceId, Shard, ShardId};
    use oleaph_storage::{
        Abort, Command, Deadline, End, Outcome, Span, TxnId, Unreadable, Version, WriteBatch,
    };
    use parking_lot::Mutex;

    use super::{Client, ROUTE_TRIES, Time};
    use crate::remote::{Call, Reach, Reply, Request};
    use crate::shards::{Ended, Shards as _, Witnesses};

    fn peer(id: u8) -> Peer {
        let key = SigningKey::from_seed(Algorithm::Ed25519, [id; 32]).verifying_key();
        Peer::new(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 7000), key)
    }

    pub(super) fn node(id: u8) -> NodeId {
        NodeId::new(u64::from(id))
    }

    fn peers(ids: &[u8]) -> BTreeMap<NodeId, Peer> {
        ids.iter().map(|id| (node(*id), peer(*id))).collect()
    }

    /// Keys before `m`, and from `m` on.
    fn halves() -> [Shard; 2] {
        let left = Span::new("", End::Before(b"m".to_vec())).unwrap();
        let right = Span::new("m", End::Unbounded).unwrap();
        [
            Shard::new(NamespaceId::DEFAULT, ShardId::FIRST, left, Epoch::new(1)),
            Shard::new(NamespaceId::DEFAULT, ShardId::new(2), right, Epoch::new(1)),
        ]
    }

    /// A registry that places each of `shards` on nodes 1, 2 and 3.
    fn registry(shards: &[Shard]) -> Registry {
        named(shards, &[], &[])
    }

    /// A registry that places each of `shards` on nodes 1, 2 and 3, and
    /// records `namespaces` besides the default, and the leave `mixes`
    /// gives.
    fn named(
        shards: &[Shard],
        namespaces: &[(NamespaceName, Namespace)],
        mixes: &[Mix],
    ) -> Registry {
        placed(shards, &[1, 2, 3], namespaces, mixes)
    }

    /// The Byzantine fault tolerant namespace `ledger`, whose one shard
    /// [`ledger`] the committee of `members` keeps.
    fn chartered(members: &[u8]) -> Registry {
        let namespace = Namespace::new(ledger().namespace(), Assurance::Bft);
        placed(
            &[ledger()],
            members,
            &[("ledger".parse().unwrap(), namespace)],
            &[],
        )
    }

    fn ledger() -> Shard {
        Shard::whole(NamespaceId::new(2), ShardId::new(5))
    }

    /// A registry that places each of `shards` on `nodes`, as [`named`]
    /// does.
    pub(super) fn placed(
        shards: &[Shard],
        nodes: &[u8],
        namespaces: &[(NamespaceName, Namespace)],
        mixes: &[Mix],
    ) -> Registry {
        laid(shards, nodes, namespaces, mixes, &[])
    }

    /// A registry as [`placed`] gives, whose namespaces `fast` take
    /// writes on the fast path.
    /// Where node 1 serves Redis clients in a registry [`laid`] gives.
    const REDIS: ([u8; 4], u16) = ([127, 0, 0, 1], 6379);

    fn laid(
        shards: &[Shard],
        nodes: &[u8],
        namespaces: &[(NamespaceName, Namespace)],
        mixes: &[Mix],
        fast: &[NamespaceId],
    ) -> Registry {
        let mut out = 3_u64.to_le_bytes().to_vec();
        out.extend_from_slice(&u32::try_from(shards.len()).unwrap().to_le_bytes());
        for shard in shards {
            let replicas: BTreeSet<NodeId> = nodes.iter().copied().map(node).collect();
            let mut placement = Vec::new();
            Placement::new(shard.clone(), replicas, 1)
                .encode(&mut placement)
                .unwrap();
            put_bytes(&mut out, &placement).unwrap();
        }
        out.extend_from_slice(&u32::try_from(namespaces.len()).unwrap().to_le_bytes());
        for (name, namespace) in namespaces {
            put_bytes(&mut out, name.as_str().as_bytes()).unwrap();
            let mut encoded = Vec::new();
            namespace.encode(&mut encoded).unwrap();
            put_bytes(&mut out, &encoded).unwrap();
        }
        out.extend_from_slice(&u32::try_from(mixes.len()).unwrap().to_le_bytes());
        for mix in mixes {
            let (low, high) = mix.namespaces();
            out.extend_from_slice(&low.get().to_le_bytes());
            out.extend_from_slice(&high.get().to_le_bytes());
        }
        out.extend_from_slice(&u32::try_from(fast.len()).unwrap().to_le_bytes());
        for id in fast {
            out.extend_from_slice(&id.get().to_le_bytes());
            out.push(3);
        }
        // No namespace signs its logs.
        out.extend_from_slice(&0_u32.to_le_bytes());
        // Node 1 serves Redis clients.
        out.extend_from_slice(&1_u32.to_le_bytes());
        out.extend_from_slice(&1_u64.to_le_bytes());
        put_addr(&mut out, REDIS.into());
        Registry::decode(&mut Reader::new(&out)).unwrap()
    }

    /// What a node does with a request.
    #[derive(Debug, Clone)]
    enum Node {
        /// It cannot be reached.
        Down,
        /// It does not lead a shard, and names the leader it knows of. It
        /// does tell where the shards are.
        Follows(Option<NodeId>),
        /// It answers: the map, and a begin at version 4 on any shard.
        Leads,
        /// It answers that the shard does not hold the key.
        Moved,
        /// It answers every call on a shard with this.
        Says(Reply),
        /// It takes an ingress as pending, and tells it settled as this
        /// when asked after.
        #[cfg(feature = "bft")]
        Settles(Outcome),
        /// It does not answer an ingress handed in, and tells it settled
        /// as this when asked after.
        #[cfg(feature = "bft")]
        Mute(Outcome),
        /// It settles each ingress handed in at once, at version 10 and
        /// on, in order.
        #[cfg(feature = "bft")]
        Applies,
        /// It answers a call for a proof with these bytes, tells who
        /// vouches for the shard as the fixture's committee, and answers
        /// every other call with what the fixture's ledger holds at `a`.
        #[cfg(feature = "bft")]
        Proves(Vec<u8>),
    }

    /// Nodes that do as they are told, and remember who was asked what.
    #[derive(Debug)]
    struct Nodes {
        behaviour: Mutex<BTreeMap<NodeId, Node>>,
        /// The nodes a map names.
        named: Vec<u8>,
        registry: Registry,
        asked: Mutex<Vec<(NodeId, Request)>>,
    }

    impl Nodes {
        fn new(nodes: &[(u8, Node)], registry: Registry) -> Self {
            Self {
                behaviour: Mutex::new(
                    nodes
                        .iter()
                        .map(|(id, node)| (NodeId::new(u64::from(*id)), node.clone()))
                        .collect(),
                ),
                registry,
                named: vec![1, 2, 3],
                asked: Mutex::new(Vec::new()),
            }
        }

        /// Nodes whose maps name `named`.
        fn naming(mut self, named: &[u8]) -> Self {
            self.named = named.to_vec();
            self
        }

        /// The nodes asked, in order, that a request on a shard went to.
        fn calls(&self) -> Vec<u64> {
            self.asked
                .lock()
                .iter()
                .filter(|(_, request)| matches!(request, Request::Shard(..)))
                .map(|(id, _)| id.get())
                .collect()
        }

        /// How many maps were asked for.
        fn maps(&self) -> usize {
            self.asked
                .lock()
                .iter()
                .filter(|(_, request)| matches!(request, Request::Map))
                .count()
        }
    }

    impl Reach for Nodes {
        async fn reach(&self, node: NodeId, _peer: &Peer, request: &Request) -> io::Result<Reply> {
            self.asked.lock().push((node, request.clone()));
            let behaviour = self.behaviour.lock().get(&node).cloned();
            match (behaviour.unwrap_or(Node::Down), request) {
                (Node::Down, _) => Err(io::Error::other("down")),
                (_, Request::Map) => Ok(Reply::Map {
                    registry: self.registry.clone(),
                    peers: peers(&self.named),
                }),
                (Node::Follows(leader), _) => Ok(Reply::NotLeader(leader)),
                (Node::Leads, _) => Ok(Reply::Begun {
                    shard: Shard::first(),
                    at: Version::new(4),
                }),
                (Node::Moved, _) => Ok(Reply::Misrouted(Shard::first())),
                (Node::Says(reply), _) => Ok(reply),
                #[cfg(feature = "bft")]
                (Node::Settles(_), Request::Shard(_, Call::Submit(_))) => {
                    Ok(Reply::Status(crate::Status::Pending))
                }
                #[cfg(feature = "bft")]
                (Node::Applies, Request::Shard(_, Call::Submit(order))) => {
                    let applied = |at| crate::Status::Applied(Outcome::Committed(Version::new(at)));
                    match oleaph_bft::Order::decode(order) {
                        Ok(oleaph_bft::Order::Batch(batch)) => Ok(Reply::Statuses(
                            (10..).take(batch.ingresses().len()).map(applied).collect(),
                        )),
                        _ => Ok(Reply::Status(applied(10))),
                    }
                }
                #[cfg(feature = "bft")]
                (Node::Applies, _) => Ok(Reply::Status(crate::Status::Pending)),
                #[cfg(feature = "bft")]
                (Node::Mute(_), Request::Shard(_, Call::Submit(_))) => {
                    Err(io::Error::other("mute"))
                }
                #[cfg(feature = "bft")]
                (Node::Proves(proof), Request::Shard(_, Call::Certified(_))) => {
                    Ok(Reply::Certified(proof))
                }
                #[cfg(feature = "bft")]
                (Node::Proves(_), Request::Shard(_, Call::Vouchers)) => {
                    let mut bytes = Vec::new();
                    crate::proved::fixture::vouchers().encode(&mut bytes)?;
                    Ok(Reply::Vouchers(bytes))
                }
                #[cfg(feature = "bft")]
                (Node::Proves(_), _) => Ok(Reply::Value(Some(b"3".to_vec()))),
                #[cfg(feature = "bft")]
                (Node::Settles(outcome) | Node::Mute(outcome), _) => {
                    Ok(Reply::Status(crate::Status::Applied(outcome)))
                }
            }
        }
    }

    /// A clock stopped at 10 ms that counts its pauses.
    #[derive(Debug, Default)]
    struct Stopped {
        pauses: Mutex<u32>,
    }

    impl Time for Stopped {
        fn now(&self) -> Deadline {
            Deadline::new(10)
        }

        async fn pause(&self, _length: Duration) {
            let mut pauses = self.pauses.lock();
            *pauses = pauses.checked_add(1).unwrap();
        }

        async fn within<F>(&self, _limit: Duration, future: F) -> Option<F::Output>
        where
            F: Future + Send,
            F::Output: Send,
        {
            Some(future.await)
        }
    }

    fn client(nodes: Nodes, entry: &[u8]) -> Client<Nodes, Stopped> {
        Client::new(nodes, Stopped::default(), peers(entry), 7)
    }

    fn begin(client: &Client<Nodes, Stopped>, shard: ShardId) -> Option<Reply> {
        client.call(shard, Call::Begin).now_or_never().flatten()
    }

    #[test]
    fn a_client_routes_each_namespace_by_its_own_shards() {
        let payments: NamespaceName = "payments".parse().unwrap();
        let id = NamespaceId::new(1);
        let namespace = (payments.clone(), Namespace::new(id, Assurance::Cft));
        let own = Shard::whole(id, ShardId::new(3));
        let mut shards = halves().to_vec();
        shards.push(own.clone());
        let ledger = NamespaceId::new(2);
        let chartered = (
            "ledger".parse().unwrap(),
            Namespace::new(ledger, Assurance::Bft),
        );
        let mix = Mix::new(ledger, NamespaceId::DEFAULT).unwrap();
        let registry = named(&shards, &[chartered, namespace], &[mix]);
        let nodes = Nodes::new(&[(1, Node::Leads)], registry);
        let client = client(nodes, &[1]);
        assert_eq!(client.namespace(&payments), None, "not learned yet");
        assert_eq!(
            client.mixed(NamespaceId::DEFAULT, ledger),
            None,
            "no leave yet"
        );
        assert_eq!(client.locate(id, b"a"), None, "no shards known");
        assert!(client.gateways().is_empty(), "no gateways yet");
        assert!(client.learn().now_or_never().unwrap(), "learned");
        assert_eq!(
            client.gateways(),
            [Gateway::new(node(1), REDIS.into())],
            "where node 1 serves Redis clients"
        );
        assert_eq!(client.namespace(&payments), Some(id), "by name");
        let default = NamespaceName::default_name();
        assert_eq!(
            client.namespace(&default),
            Some(NamespaceId::DEFAULT),
            "default"
        );
        assert_eq!(client.locate(id, b"a"), Some(own.id()), "its own shard");
        assert_eq!(
            client.locate(NamespaceId::DEFAULT, b"a"),
            Some(ShardId::FIRST),
            "the same key elsewhere"
        );
        assert_eq!(client.shards(), shards, "every shard, by namespace");
        assert_eq!(client.assurance(id), Some(Assurance::Cft), "cft");
        assert_eq!(client.assurance(ledger), Some(Assurance::Bft), "bft");
        assert_eq!(client.assurance(NamespaceId::new(9)), None, "unknown");
        assert!(
            client.mixed(ledger, NamespaceId::DEFAULT).is_some(),
            "leave"
        );
        assert_eq!(client.mixed(ledger, id), None, "no leave");
        assert_eq!(client.mixed(ledger, ledger), None, "not with itself");
    }

    #[test]
    fn a_client_writes_on_the_fast_path_where_the_namespace_says_so() {
        let quick = NamespaceId::new(1);
        let slow = NamespaceId::new(2);
        let fast = Shard::whole(quick, ShardId::new(3));
        let plain = Shard::whole(slow, ShardId::new(4));
        let bft = Shard::whole(NamespaceId::new(4), ShardId::new(5));
        let namespaces = [
            (
                "quick".parse().unwrap(),
                Namespace::new(quick, Assurance::Cft),
            ),
            (
                "slow".parse().unwrap(),
                Namespace::new(slow, Assurance::Cft),
            ),
        ];
        let registry = laid(
            &[fast.clone(), plain.clone()],
            &[1, 2, 3],
            &namespaces,
            &[],
            &[quick],
        );
        let reply = Reply::Value(None);
        let nodes = Nodes::new(
            &[(1, Node::Leads), (2, Node::Says(reply.clone()))],
            registry,
        );
        let client = client(nodes, &[1]);
        assert!(client.fast(fast.id()).is_none(), "not learned yet");
        assert!(client.learn().now_or_never().unwrap(), "learned");
        let first = client.fast(fast.id()).unwrap();
        let second = client.fast(fast.id()).unwrap();
        let replicas = first.replicas().clone();
        assert_eq!(first.id(), FastId::new(7, 1), "this client's first");
        assert_eq!(second.id(), FastId::new(7, 2), "then the next");
        let all: BTreeSet<NodeId> = [1, 2, 3].map(node).into();
        assert_eq!(replicas, all, "every replica witnesses");
        assert!(client.fast(plain.id()).is_none(), "not asked for");
        assert!(client.fast(bft.id()).is_none(), "unknown");
        let asked = client.call_on(fast.id(), node(2), Call::Begin);
        assert_eq!(asked.now_or_never().flatten(), Some(reply), "that node");
        let down = client.call_on(fast.id(), node(3), Call::Begin);
        assert_eq!(down.now_or_never().flatten(), None, "down");
    }

    #[test]
    fn a_client_names_the_writes_it_gave_up_on_until_one_after_applied() {
        let quick = NamespaceId::new(1);
        let fast = Shard::whole(quick, ShardId::new(3));
        let namespace = (
            "quick".parse().unwrap(),
            Namespace::new(quick, Assurance::Cft),
        );
        let registry = laid(
            std::slice::from_ref(&fast),
            &[1, 2, 3],
            &[namespace],
            &[],
            &[quick],
        );
        let client = client(Nodes::new(&[(1, Node::Leads)], registry), &[1]);
        assert!(client.learn().now_or_never().unwrap(), "learned");
        let seqs = |write: &Witnesses| write.given_up().clone().into_iter().collect::<Vec<_>>();
        let first = client.fast(fast.id()).unwrap();
        let second = client.fast(fast.id()).unwrap();
        client.finished(&first, Ended::GaveUp);
        client.finished(&second, Ended::GaveUp);
        let third = client.fast(fast.id()).unwrap();
        assert_eq!(seqs(&third), [1, 2], "both given up on");
        client.finished(&third, Ended::GaveUp);
        let fourth = client.fast(fast.id()).unwrap();
        assert_eq!(seqs(&fourth), [1, 2, 3], "and the third");
        client.finished(&fourth, Ended::Applied);
        let fifth = client.fast(fast.id()).unwrap();
        assert!(seqs(&fifth).is_empty(), "a write that named them applied");
        client.finished(&fifth, Ended::GaveUp);
        // The fifth write was number 5: skip to the last write within its window.
        let _skipped = client
            .fasts
            .fetch_add(FastId::WINDOW - 2, std::sync::atomic::Ordering::Relaxed);
        let within = client.fast(fast.id()).unwrap();
        assert_eq!(within.id().seq(), FastId::WINDOW + 4);
        assert_eq!(seqs(&within), [5], "the window still holds it");
        let beyond = client.fast(fast.id()).unwrap();
        assert!(seqs(&beyond).is_empty(), "a shard holds it by the window");
    }

    #[test]
    fn a_client_learns_the_shards_from_any_node() {
        let nodes = Nodes::new(&[(1, Node::Down), (2, Node::Leads)], registry(&halves()));
        let client = client(nodes, &[1, 2]);
        assert_eq!(
            client.locate(NamespaceId::DEFAULT, b"z"),
            Some(ShardId::FIRST),
            "one shard at first"
        );
        assert_eq!(client.shards(), [Shard::first()], "the founding map");
        let shards = client.refresh().now_or_never().unwrap();
        assert_eq!(shards, halves(), "both halves");
        assert_eq!(
            client.locate(NamespaceId::DEFAULT, b"a"),
            Some(ShardId::FIRST),
            "left"
        );
        assert_eq!(
            client.locate(NamespaceId::DEFAULT, b"z"),
            Some(ShardId::new(2)),
            "right"
        );
        assert_eq!(
            client.reach.maps(),
            2,
            "asked the first node, then the next"
        );
    }

    #[test]
    fn a_client_keeps_its_map_when_no_node_answers() {
        let nodes = Nodes::new(&[(1, Node::Down)], registry(&halves()));
        let client = client(nodes, &[1]);
        assert!(!client.learn().now_or_never().unwrap(), "no map");
        assert_eq!(client.shards(), [Shard::first()], "the founding map");
    }

    #[test]
    fn a_registry_that_misses_keys_is_not_routed_by() {
        let [left, _] = halves();
        let nodes = Nodes::new(&[(1, Node::Leads)], registry(&[left]));
        let client = client(nodes, &[1]);
        assert!(client.learn().now_or_never().unwrap(), "a map");
        assert_eq!(client.shards(), [Shard::first()], "still the founding map");
    }

    #[test]
    fn a_call_follows_the_leader_named_and_goes_there_next() {
        let nodes = Nodes::new(
            &[
                (1, Node::Follows(Some(node(3)))),
                (2, Node::Follows(Some(node(3)))),
                (3, Node::Leads),
            ],
            registry(&[Shard::first()]),
        );
        let client = client(nodes, &[1]);
        assert!(client.learn().now_or_never().unwrap(), "learned");
        let begun = Reply::Begun {
            shard: Shard::first(),
            at: Version::new(4),
        };
        assert_eq!(begin(&client, ShardId::FIRST), Some(begun.clone()), "begun");
        assert_eq!(client.reach.calls(), [1, 3], "redirected once");
        assert_eq!(
            *client.time.pauses.lock(),
            0,
            "a named leader is asked at once"
        );
        assert_eq!(begin(&client, ShardId::FIRST), Some(begun), "again");
        assert_eq!(client.reach.calls(), [1, 3, 3], "straight to the leader");
    }

    #[test]
    fn a_call_tries_each_replica_and_pauses_before_unnamed_ones() {
        let nodes = Nodes::new(
            &[(1, Node::Down), (2, Node::Follows(None)), (3, Node::Leads)],
            registry(&[Shard::first()]),
        );
        let client = client(nodes, &[3]);
        assert!(client.learn().now_or_never().unwrap(), "learned");
        assert!(begin(&client, ShardId::FIRST).is_some(), "answered");
        assert_eq!(client.reach.calls(), [1, 2, 3], "every replica in turn");
        assert_eq!(*client.time.pauses.lock(), 2, "a pause after each miss");
    }

    #[test]
    fn a_coordinator_pauses_on_the_client_s_clock() {
        let nodes = Nodes::new(&[(1, Node::Leads)], registry(&[Shard::first()]));
        let client = client(nodes, &[1]);
        client.pause(Duration::from_secs(1)).now_or_never().unwrap();
        assert_eq!(*client.time.pauses.lock(), 1, "paused");
    }

    #[test]
    fn a_call_on_unknown_nodes_tries_every_peer() {
        let nodes = Nodes::new(
            &[(1, Node::Down), (2, Node::Leads)],
            registry(&[Shard::first()]),
        );
        let client = client(nodes, &[1, 2]);
        assert!(begin(&client, ShardId::new(9)).is_some(), "answered");
        assert_eq!(client.reach.calls(), [1, 2], "the entry nodes in turn");
    }

    #[test]
    fn a_call_no_leader_answers_gives_up() {
        let nodes = Nodes::new(&[(1, Node::Follows(None))], registry(&[Shard::first()]));
        let client = client(nodes, &[1]);
        assert_eq!(begin(&client, ShardId::FIRST), None, "no answer");
        let tries = u32::try_from(ROUTE_TRIES).unwrap();
        assert_eq!(*client.time.pauses.lock(), tries, "every try");
        assert_eq!(client.reach.calls().len(), ROUTE_TRIES, "every try asked");
    }

    #[test]
    fn a_leader_named_that_the_client_cannot_reach_is_skipped() {
        let nodes = Nodes::new(
            &[(1, Node::Follows(Some(node(8)))), (2, Node::Leads)],
            registry(&[Shard::first()]),
        );
        let client = client(nodes, &[1, 2]);
        assert!(begin(&client, ShardId::FIRST).is_some(), "answered");
        assert_eq!(client.reach.calls(), [1, 2], "node 8 has no peer");
    }

    #[test]
    fn a_misrouted_reply_makes_the_client_learn_the_shards() {
        let nodes = Nodes::new(&[(1, Node::Moved)], registry(&halves()));
        let client = client(nodes, &[1]);
        let reply = begin(&client, ShardId::FIRST);
        assert_eq!(reply, Some(Reply::Misrouted(Shard::first())), "misrouted");
        assert_eq!(client.reach.maps(), 1, "learned afresh");
        assert_eq!(
            client.locate(NamespaceId::DEFAULT, b"z"),
            Some(ShardId::new(2)),
            "the split"
        );
    }

    fn read() -> Call {
        Call::Get {
            at: Version::new(3),
            key: b"k".to_vec(),
        }
    }

    fn value(byte: u8) -> Reply {
        Reply::Value(Some(vec![byte]))
    }

    /// A client that learned the committee of nodes 1 to 4, which behave
    /// as `nodes` says.
    fn committee(nodes: &[(u8, Node)]) -> Client<Nodes, Stopped> {
        let mut all = vec![(5, Node::Leads)];
        all.extend_from_slice(nodes);
        let reach = Nodes::new(&all, chartered(&[1, 2, 3, 4])).naming(&[1, 2, 3, 4, 5]);
        let client = client(reach, &[5]);
        assert!(client.learn().now_or_never().unwrap(), "learned");
        client
    }

    /// The members a committee read asks when none proves its answer:
    /// with proofs, `first` for a proof, then those `agreed` asks.
    fn unproved(first: u64, agreed: &[u64]) -> Vec<u64> {
        let mut asked = Vec::new();
        if cfg!(feature = "bft") {
            asked.push(first);
        }
        asked.extend_from_slice(agreed);
        asked
    }

    fn agreed(client: &Client<Nodes, Stopped>, call: Call) -> Option<Reply> {
        ready(client.call(ledger().id(), call)).flatten()
    }

    /// What `future` comes to, polled until ready, if it is within a few
    /// polls: the nodes answer at once, and a write yields once.
    fn ready<F: Future>(future: F) -> Option<F::Output> {
        let mut future = std::pin::pin!(future);
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        (0..8).find_map(|_| match future.as_mut().poll(&mut context) {
            std::task::Poll::Ready(output) => Some(output),
            std::task::Poll::Pending => None,
        })
    }

    #[cfg(feature = "bft")]
    #[test]
    fn a_follower_takes_the_listing_of_the_first_member_that_gives_one_it_would_take() {
        let empty = oleaph_bft::Listed::new(Vec::new()).unwrap();
        let mut bytes = Vec::new();
        empty.encode(&mut bytes).unwrap();
        let client = committee(&[
            (1, Node::Down),
            (2, Node::Says(Reply::Uncertified)),
            (3, Node::Says(Reply::Listed(vec![9]))),
            (4, Node::Says(Reply::Listed(bytes))),
        ]);
        let members = || (1..=4).map(NodeId::new);
        let spans = vec![Span::FULL];
        let taken = client
            .listed(ledger().id(), members(), spans.clone(), |_| true)
            .now_or_never()
            .unwrap();
        assert_eq!(taken, Some(empty), "the last member's");
        assert_eq!(client.reach.calls(), [1, 2, 3, 4], "each in turn");
        let refused = client
            .listed(ledger().id(), members(), spans, |_| false)
            .now_or_never()
            .unwrap();
        assert_eq!(refused, None, "none the shard would take");
    }

    #[test]
    fn a_committee_s_read_holds_once_f_plus_one_agree() {
        let client = committee(&[
            (1, Node::Says(value(1))),
            (2, Node::Says(value(1))),
            (3, Node::Says(value(1))),
            (4, Node::Says(value(1))),
        ]);
        assert_eq!(agreed(&client, read()), Some(value(1)), "agreed");
        assert_eq!(client.reach.calls(), unproved(1, &[1, 2]), "f + 1 asked");
    }

    #[test]
    fn a_lying_member_is_outvoted() {
        let client = committee(&[
            (1, Node::Says(value(6))),
            (2, Node::Says(value(1))),
            (3, Node::Says(value(1))),
            (4, Node::Down),
        ]);
        assert_eq!(agreed(&client, read()), Some(value(1)), "the honest value");
        assert_eq!(
            client.reach.calls(),
            unproved(1, &[1, 2, 3]),
            "one more asked"
        );
    }

    #[test]
    fn a_member_behind_or_down_is_replaced() {
        let ahead = Reply::Refused(Abort::Unreadable(Unreadable::Ahead {
            at: Version::new(3),
            newest: Version::new(2),
        }));
        let client = committee(&[
            (1, Node::Down),
            (2, Node::Says(ahead)),
            (3, Node::Says(value(1))),
            (4, Node::Says(value(1))),
        ]);
        assert_eq!(agreed(&client, read()), Some(value(1)), "filled in");
        assert_eq!(
            client.reach.calls(),
            unproved(1, &[1, 2, 3, 4]),
            "every member"
        );
    }

    #[test]
    fn a_committee_that_does_not_agree_is_not_believed() {
        let client = committee(&[
            (1, Node::Says(value(1))),
            (2, Node::Says(value(2))),
            (3, Node::Says(value(3))),
            (4, Node::Down),
        ]);
        assert_eq!(agreed(&client, read()), None, "no two alike");
    }

    #[test]
    fn a_committee_s_begin_takes_a_version_an_honest_member_reached() {
        let begun = |at| {
            Node::Says(Reply::Begun {
                shard: ledger(),
                at: Version::new(at),
            })
        };
        let client = committee(&[(1, begun(100)), (2, begun(7)), (3, begun(9)), (4, begun(8))]);
        assert_eq!(
            agreed(&client, Call::Begin),
            Some(Reply::Begun {
                shard: ledger(),
                at: Version::new(9),
            }),
            "the second highest"
        );
        assert_eq!(
            client.reach.calls(),
            unproved(1, &[1, 2, 3]),
            "2f + 1 asked"
        );
    }

    #[test]
    fn a_proposal_goes_to_one_replica_of_a_committee() {
        let applied = Reply::Applied(Outcome::Committed(Version::new(4)));
        let client = committee(&[
            (1, Node::Says(applied.clone())),
            (2, Node::Says(value(1))),
            (3, Node::Says(value(1))),
            (4, Node::Says(value(1))),
        ]);
        let command = Command::Kv(WriteBatch::new());
        assert_eq!(
            agreed(&client, Call::Propose(command)),
            Some(applied),
            "routed"
        );
        assert_eq!(client.reach.calls(), [1], "one replica");
    }

    #[cfg(feature = "bft")]
    fn signing(nodes: &[(u8, Node)]) -> Client<Nodes, Stopped> {
        let key = SigningKey::from_seed(Algorithm::Ed25519, [9; 32]);
        committee(nodes).signing(crate::Signer::key(key))
    }

    #[cfg(feature = "bft")]
    fn write() -> Call {
        Call::Propose(Command::Kv(WriteBatch::new().put("k", "v")))
    }

    #[cfg(feature = "bft")]
    #[test]
    fn a_signed_write_settles_once_f_plus_one_agree() {
        let committed = Outcome::Committed(Version::new(5));
        let client = signing(&[
            (1, Node::Settles(committed.clone())),
            (2, Node::Settles(committed.clone())),
            (3, Node::Settles(committed.clone())),
            (4, Node::Settles(committed.clone())),
        ]);
        assert_eq!(
            agreed(&client, write()),
            Some(Reply::Applied(committed)),
            "applied"
        );
        assert_eq!(
            client.reach.calls(),
            [1, 2, 1, 1, 2],
            "handed to f + 1, then asked for a proof, then f + 1"
        );
        let asked = client.reach.asked.lock().clone();
        let submits: Vec<&Vec<u8>> = asked
            .iter()
            .filter_map(|(_, request)| {
                if let Request::Shard(_, Call::Submit(order)) = request {
                    Some(order)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(submits.len(), 2, "two hand it in");
        let Ok(oleaph_bft::Order::Command(signed)) = oleaph_bft::Order::decode(submits[0]) else {
            panic!("not a signed ingress");
        };
        let keys = oleaph_crypto::Trust::keys_only();
        assert!(
            signed
                .verify(&ledger(), oleaph_bft::Time::new(0), &keys)
                .is_ok(),
            "signed for the shard written"
        );
    }

    #[cfg(feature = "bft")]
    #[test]
    fn writes_that_come_together_are_signed_together() {
        let client = signing(&[
            (1, Node::Applies),
            (2, Node::Applies),
            (3, Node::Applies),
            (4, Node::Applies),
        ]);
        let writes = (0..3).map(|_| client.call(ledger().id(), write()));
        let told = ready(futures_util::future::join_all(writes)).unwrap();
        let applied = |at| Some(Reply::Applied(Outcome::Committed(Version::new(at))));
        assert_eq!(
            told,
            [applied(10), applied(11), applied(12)],
            "each its own"
        );
        let asked = client.reach.asked.lock().clone();
        let orders: Vec<oleaph_bft::Order> = asked
            .iter()
            .filter_map(|(_, request)| match request {
                Request::Shard(_, Call::Submit(order)) => oleaph_bft::Order::decode(order).ok(),
                Request::Map | Request::Shard(..) => None,
            })
            .collect();
        assert_eq!(orders.len(), 2, "f + 1 hand in one batch");
        let oleaph_bft::Order::Batch(batch) = &orders[0] else {
            panic!("a batch: {orders:?}");
        };
        let keys = oleaph_crypto::Trust::keys_only();
        assert_eq!(
            batch
                .verify(&ledger(), oleaph_bft::Time::new(0), &keys)
                .map(<[_]>::len),
            Ok(3),
            "signed together for the shard"
        );
        // One alone goes as a command.
        let alone = ready(client.call(ledger().id(), write())).flatten();
        assert_eq!(alone, applied(10), "applied");
    }

    #[cfg(feature = "bft")]
    #[test]
    fn a_member_cannot_lie_about_a_write() {
        let committed = Outcome::Committed(Version::new(5));
        let forged = Reply::Status(crate::Status::Applied(Outcome::Committed(Version::new(9))));
        let client = signing(&[
            (1, Node::Says(forged)),
            (2, Node::Settles(committed.clone())),
            (3, Node::Settles(committed.clone())),
            (4, Node::Down),
        ]);
        assert_eq!(
            agreed(&client, write()),
            Some(Reply::Applied(committed)),
            "outvoted"
        );
    }

    #[cfg(feature = "bft")]
    #[test]
    fn a_write_the_committee_refuses_is_told_as_it_is() {
        let failed = Reply::Failed("no".to_owned());
        let client = signing(&[
            (1, Node::Says(failed.clone())),
            (2, Node::Says(failed.clone())),
            (3, Node::Down),
            (4, Node::Down),
        ]);
        assert_eq!(agreed(&client, write()), Some(failed), "failed");
    }

    #[cfg(feature = "bft")]
    #[test]
    fn a_write_that_stays_pending_gives_up() {
        let pending = Node::Says(Reply::Status(crate::Status::Pending));
        let client = signing(&[
            (1, pending.clone()),
            (2, pending.clone()),
            (3, pending.clone()),
            (4, pending),
        ]);
        assert_eq!(agreed(&client, write()), None, "never settled");
        assert_eq!(
            u128::from(*client.time.pauses.lock()),
            crate::signed::STATUS_POLLS,
            "a pause before each ask"
        );
    }

    #[cfg(feature = "bft")]
    #[test]
    fn a_write_handed_in_unanswered_is_asked_after() {
        let committed = Outcome::Committed(Version::new(5));
        let client = signing(&[
            (1, Node::Mute(committed.clone())),
            (2, Node::Mute(committed.clone())),
            (3, Node::Mute(committed.clone())),
            (4, Node::Mute(committed.clone())),
        ]);
        assert_eq!(
            agreed(&client, write()),
            Some(Reply::Applied(committed)),
            "applied"
        );
        assert_eq!(*client.time.pauses.lock(), 1, "asked after once");
    }

    /// A proof of what the fixture's ledger of [`ledger`] holds at `a`.
    #[cfg(feature = "bft")]
    fn proof() -> Vec<u8> {
        use crate::proved::fixture::{ATTESTED, certified, encoded};
        let key = Span::new("a", End::Before(b"a\0".to_vec())).unwrap();
        let kept = crate::proved::fixture::ledger(ledger());
        encoded(&certified(&kept, &oleaph_bft::Claim::Keys(key), ATTESTED))
    }

    #[cfg(feature = "bft")]
    fn get_a() -> Call {
        Call::Get {
            at: Version::new(3),
            key: b"a".to_vec(),
        }
    }

    #[cfg(feature = "bft")]
    #[test]
    fn one_member_s_proof_answers_a_read() {
        let proves = Node::Proves(proof());
        let client = committee(&[
            (1, proves.clone()),
            (2, proves.clone()),
            (3, proves.clone()),
            (4, proves),
        ]);
        let three = Some(Reply::Value(Some(b"3".to_vec())));
        assert_eq!(agreed(&client, get_a()), three, "proved");
        assert_eq!(client.reach.calls(), [1, 1, 2], "a proof, then f + 1 vouch");
        assert_eq!(agreed(&client, get_a()), three, "again");
        assert_eq!(
            client.reach.calls(),
            [1, 1, 2, 1],
            "the same member, vouched for already"
        );
    }

    #[cfg(feature = "bft")]
    #[test]
    fn a_forged_proof_is_not_believed_and_its_member_not_asked_next() {
        let mut forged = proof();
        let last = forged.last_mut().unwrap();
        *last ^= 1;
        let honest = Node::Proves(proof());
        let client = committee(&[
            (1, Node::Proves(forged)),
            (2, honest.clone()),
            (3, honest.clone()),
            (4, honest),
        ]);
        let three = Some(Reply::Value(Some(b"3".to_vec())));
        assert_eq!(agreed(&client, get_a()), three, "f + 1 alike");
        assert_eq!(
            client.reach.calls(),
            [1, 1, 2, 1, 2],
            "a proof, f + 1 to vouch, then f + 1 to agree"
        );
        assert_eq!(agreed(&client, get_a()), three, "proved");
        assert_eq!(
            client.reach.calls().get(5..),
            Some([2, 1, 2].as_slice()),
            "the next member, and who vouches asked again"
        );
    }

    #[cfg(feature = "bft")]
    #[test]
    fn a_proof_of_another_committee_makes_the_client_ask_who_vouches_again() {
        use crate::proved::fixture::{ATTESTED, ledger as fixture};
        let other = oleaph_bft::Domain::new([9; 32]);
        let kept = fixture(ledger());
        let state = (kept.height(), kept.attested());
        let key = SigningKey::from_seed(Algorithm::Ed25519, [1; 32]);
        let attested = oleaph_bft::Attestation::sign(&key, other, NodeId::new(1), state, ATTESTED);
        let certificate = oleaph_bft::StateCertificate::of([attested]).unwrap();
        let claim = oleaph_bft::Claim::Keys(Span::new("a", End::Before(b"a\0".to_vec())).unwrap());
        let certified = oleaph_bft::Certified::new(kept.prove(&claim), certificate);
        let proves = Node::Proves(crate::proved::fixture::encoded(&certified));
        let client = committee(&[
            (1, proves.clone()),
            (2, proves.clone()),
            (3, proves.clone()),
            (4, proves),
        ]);
        let three = Some(Reply::Value(Some(b"3".to_vec())));
        assert_eq!(agreed(&client, get_a()), three, "f + 1 alike");
        assert_eq!(
            client.provers.lock().vouchers(ledger().id()),
            None,
            "forgotten"
        );
    }

    #[test]
    fn a_crash_fault_tolerant_shard_is_read_from_its_leader() {
        let nodes = Nodes::new(&[(1, Node::Leads), (2, Node::Leads)], registry(&halves()));
        let client = client(nodes, &[1, 2]);
        assert!(client.learn().now_or_never().unwrap(), "learned");
        assert!(
            client
                .call(ShardId::FIRST, read())
                .now_or_never()
                .flatten()
                .is_some(),
            "read"
        );
        assert_eq!(client.reach.calls(), [1], "the leader alone");
    }

    #[test]
    fn transaction_ids_carry_the_origin() {
        let client = client(Nodes::new(&[], registry(&[])), &[]);
        let origin = 7_u128 << 64;
        assert_eq!(client.next_txn(), TxnId::new(origin | 1), "first");
        assert_eq!(client.next_txn(), TxnId::new(origin | 2), "second");
        assert_eq!(client.now(), Deadline::new(10), "the runtime's clock");
    }
}
