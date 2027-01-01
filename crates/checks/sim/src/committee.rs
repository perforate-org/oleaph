//! A Byzantine fault tolerant shard on the simulator: the replicas of its
//! committee, one of which may lie, and how a client reaches them.
//!
//! The committee keeps the one shard of a space that a cluster's meta
//! shard charters, on the meta shard's voters. Its members are real
//! [`oleaph_bft::dag::Replica`]s that journal to a temporary directory, and
//! their messages cross a [`Network`] of their own, with its losses,
//! delays and cuts. A client reaches them as a [`Reach`]: the registry
//! the meta shard held when the committee started, and each member's
//! answers, which a liar changes as its [`Lie`] says.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use oleaph_allowance::Allowance;
use oleaph_bft::dag::{Applying, Config, Host, Keyring, Message, Parting, Restart, Round, Voter};
use oleaph_bft::{
    Amendment, AmendmentCertificate, Division, Domain, Epoch, Fate, Feed, Ingress, KeysIn,
    LIFETIME, Ledger, Nonce, Pace, Setting, Settled, SignedIngress, Slack, Tenure, Time, Vouchers,
};
use oleaph_client::{
    Call, Changes, Client, Findings, Kept, Reach, Reply, Request, Shards as _, Sight, Signer,
    Status, Told, What, answer_bft,
};
use oleaph_consensus::{NodeId, Peer, Replicated as _};
use oleaph_crypto::{Chain, KeyPurpose, NodeSecret, Principal, SigningKey};
use oleaph_feed::{Act, Changes as Recorded, Entry, History};
use oleaph_meta::global::Standing;
use oleaph_meta::{Created, Registry, SpaceName};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_shard::{Ceiling, Shard, ShardId, ShardState, SpaceId};
use oleaph_storage::{Command, KvState, Outcome, Span, Version, WriteBatch};
use oleaph_watches::{Placed, Reign};
use openraft_rt_sim::SimRuntime;
use parking_lot::Mutex;

use crate::clock::{SimClock, elapsed};
use crate::cluster::{drawn, member, peer, signing_key};
use crate::network::{Faults, Network, Passage};
use crate::{Cluster, Rng, SimError};

/// The name of the space the committee keeps.
const NAME: &str = "ledger";

/// The id the charter gives the space.
const SPACE: SpaceId = SpaceId::new(7);

/// The id the charter gives the space's one shard.
const SHARD: ShardId = ShardId::new(40);

/// The key of the write a liar forges in the client's name.
const FORGED: &[u8] = b"forged";

/// How long a silent member keeps a client waiting before the link
/// fails: longer than a client waits for one member.
const SILENCE: Duration = Duration::from_secs(10);

/// The seed a client's key is derived from: no member's.
const WRITER: u8 = 200;

/// A BFT replica on the simulator.
type SimReplica = oleaph_bft::dag::Replica<Wire>;

/// How long a member waits for what it asked for before it asks again:
/// past a message there and its answer back.
const BEAT: Duration = Duration::from_millis(100);

/// How often a member applies the heights its consensus committed: apart
/// from it, as real nodes do.
const APPLIES: Duration = Duration::from_millis(5);

/// How long a member waits for the leaders of a round the first time.
const PACE: Pace = Pace::new(Duration::from_secs(1));

/// How a member of the committee lies to clients.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Lie {
    /// It reads values that no one wrote, and versions far ahead of or
    /// behind the decided one, and tells of changes that no one made, or of
    /// none.
    Values,
    /// It says writes applied that did not, and that writes it saw apply
    /// did not.
    Results,
    /// It hands the committee writes in the client's name that the client
    /// never signed, and otherwise answers truly.
    Impersonation,
    /// It answers no client, and sends the other members nothing.
    Silence,
    /// It says of whatever it watches for a client that it changed, each time
    /// that it is asked, and otherwise answers truly.
    Alarm,
    /// It says for good that nothing changed of what it watches for a client,
    /// and otherwise answers truly.
    Hush,
}

/// A committee of the simulator, and the client's view of it.
#[derive(Debug)]
pub struct Committee {
    _root: tempfile::TempDir,
    name: SpaceName,
    shard: Shard,
    network: Network,
    members: BTreeMap<NodeId, Arc<SimReplica>>,
    /// The member that lies, and how.
    liar: Option<(NodeId, Lie)>,
    /// What a client learns where the shards are.
    registry: Registry,
    peers: BTreeMap<NodeId, Peer>,
    /// Where the shard stands by its charter.
    charter: Standing,
    /// The key the committee's clients sign with.
    writer: SigningKey,
    /// Draws a liar's versions and the nonces of its forgeries.
    rng: Mutex<Rng>,
    /// How many writes the liar forged the committee refused.
    refused: Arc<AtomicU64>,
}

impl Committee {
    /// Charters a Byzantine fault tolerant space on `cluster`'s meta
    /// shard, kept by the meta shard's voters, and starts their replicas
    /// of its shard. `liar` lies as its lie says. Network faults are
    /// drawn from `seed`.
    ///
    /// # Errors
    ///
    /// When the meta shard does not record the space, or a replica
    /// cannot start.
    pub async fn charter(
        cluster: &Cluster,
        seed: u64,
        liar: Option<(NodeId, Lie)>,
    ) -> Result<Self, SimError> {
        let name: SpaceName = NAME.parse().map_err(|_named| SimError::Uncharted)?;
        let Some(Created::Founded(shard)) = cluster.charter_space(&name, SPACE, SHARD).await else {
            return Err(SimError::Uncharted);
        };
        let registry = cluster.registry().await.ok_or(SimError::Uncharted)?;
        let ids = registry
            .placement(SHARD)
            .ok_or(SimError::Uncharted)?
            .replicas()
            .clone();
        let peers: BTreeMap<NodeId, Peer> =
            ids.iter().map(|id| (*id, peer(&member(*id)))).collect();
        let root = tempfile::tempdir()?;
        let home = |id: NodeId| root.path().join(id.to_string());
        let mut keyrings = BTreeMap::new();
        let mut keys = BTreeMap::new();
        for id in &ids {
            let mut keyring = keyring(&home(*id), *id)?;
            drop(keys.insert(*id, keyring.upcoming()?.verifying_key()));
            drop(keyrings.insert(*id, keyring));
        }
        let committee = oleaph_bft::Committee::new(keys).map_err(|_unfit| SimError::Uncharted)?;
        let domain = Domain::of(SHARD, &committee);
        let network = Network::new(seed, Faults::default());
        let directory = Directory::default();
        let mut members = BTreeMap::new();
        for (id, keyring) in keyrings {
            let vouchers = Vouchers::new(Epoch::FIRST, committee.clone(), domain);
            let config = Config::follower(id, vouchers);
            let speech = match liar {
                Some((node, Lie::Silence)) if node == id => Speech::Silent,
                Some(_) | None => Speech::Speaks,
            };
            let replica = start(
                &home(id),
                (id, Voter::new(config, keyring)),
                &shard,
                &peers,
                Wire {
                    node: id,
                    network: network.clone(),
                    directory: directory.clone(),
                    replica: Weak::new(),
                    timer: Arc::default(),
                    caller: signing_key(id, KeyPurpose::Caller),
                    speech,
                },
            )?;
            directory.join(id, &replica);
            drop(members.insert(id, replica));
        }
        Ok(Self {
            _root: root,
            name,
            shard,
            network,
            members,
            liar,
            registry,
            charter: Standing::new(
                Vouchers::new(Epoch::FIRST, committee, domain),
                peers.clone(),
            ),
            peers,
            writer: NodeSecret::from_seed([WRITER; 32])
                .signing_key(KeyPurpose::Caller)
                .repeatable(),
            rng: Mutex::new(Rng::new(seed)),
            refused: Arc::default(),
        })
    }

    /// The space the committee keeps.
    #[must_use]
    pub const fn space(&self) -> SpaceId {
        self.shard.space()
    }

    /// The members, in order.
    #[must_use]
    pub fn members(&self) -> Vec<NodeId> {
        self.members.keys().copied().collect()
    }

    /// A client that reaches the committee and signs its writes, with
    /// transaction ids from `origin`.
    #[must_use]
    pub fn client(&self, origin: u64) -> Client<&Self, SimClock> {
        self.trusting(Client::new(self, SimClock, self.peers.clone(), origin))
            .signing(Signer::key(self.writer.clone()).counting(origin))
    }

    /// A client that reaches the committee as [`Committee::client`]
    /// does, and `cluster`'s crash fault tolerant shards through their
    /// leaders.
    #[must_use]
    pub fn carrier<'a>(
        &'a self,
        cluster: &'a Cluster,
        origin: u64,
    ) -> Client<Carrier<'a>, SimClock> {
        let carrier = Carrier {
            cluster,
            committee: self,
        };
        self.trusting(Client::new(carrier, SimClock, self.peers.clone(), origin))
            .signing(Signer::key(self.writer.clone()).counting(origin))
    }

    /// `client`, given the committee's charter.
    fn trusting<R: Reach>(&self, client: Client<R, SimClock>) -> Client<R, SimClock> {
        let at = (self.shard.space(), self.shard.id());
        client.anchored(&self.name, at, self.charter.clone())
    }

    /// Amends the committee's terms so that its clients import the keys
    /// of the space `from` into all of its shard: what the serial of
    /// the terms it made is.
    ///
    /// # Errors
    ///
    /// When the committee does not take the amendment.
    pub async fn feed(&self, from: SpaceId) -> Result<u64, SimError> {
        let operator = Principal::of(&self.writer.verifying_key());
        let feed = Feed::new(operator, from, Span::FULL);
        self.amend(Setting::Feed(feed)).await
    }

    /// Amends the committee's terms so that its clients import the keys
    /// of the space `from` no more, as [`Committee::feed`] let them.
    ///
    /// # Errors
    ///
    /// When the committee does not take the amendment.
    pub async fn unfeed(&self, from: SpaceId) -> Result<u64, SimError> {
        let operator = Principal::of(&self.writer.verifying_key());
        let feed = Feed::withdrawn(operator, from);
        self.amend(Setting::Feed(feed)).await
    }

    /// Amends the committee's terms so that its clients control what the shard
    /// has installed, as [`Committee::feed`] does.
    ///
    /// # Errors
    ///
    /// When the committee does not take the amendment.
    pub async fn control(&self) -> Result<u64, SimError> {
        let operator = Principal::of(&self.writer.verifying_key());
        self.amend(Setting::Control(operator)).await
    }

    /// Amends the committee's terms with `setting`: what the serial of the
    /// terms it made is.
    async fn amend(&self, setting: Setting) -> Result<u64, SimError> {
        // One that lies may tell the others nothing of it.
        let mut honest = self
            .members
            .iter()
            .filter(|(id, _)| self.liar.is_none_or(|(liar, _)| liar != **id));
        let Some((_, first)) = honest.next() else {
            return Err(SimError::Uncharted);
        };
        let amendment = Amendment::new(first.terms().serial(), setting);
        let signatures = self
            .members
            .values()
            .map(|member| member.consent(&amendment))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_stranger| SimError::Uncharted)?;
        let certificate = AmendmentCertificate::new(amendment, signatures);
        first
            .amend(certificate)
            .await
            .map_err(|_refused| SimError::Uncharted)
    }

    /// The split of the shard each member would endorse now, in order,
    /// if any: one an import's sender asked, or one the shard's size
    /// calls for. Each that would posts the key it votes with in the new
    /// shard first.
    ///
    /// # Errors
    ///
    /// When a member cannot post its key.
    pub async fn divisions(&self) -> Result<Vec<Option<Division>>, SimError> {
        let span = Tenure::Heir(self.shard.epoch());
        for member in self.members.values() {
            if member.outgrows(Ceiling::BFT) {
                member.renew(span).await.map_err(io::Error::other)?;
            }
        }
        let members = self.members.values();
        Ok(members
            .map(|member| member.division(Ceiling::BFT))
            .collect())
    }

    /// Cuts `id` off from every other member.
    pub fn isolate(&self, id: NodeId) {
        self.network.isolate(id, self.members());
    }

    /// Restores every link between members.
    pub fn heal(&self) {
        self.network.heal();
    }

    /// How many writes the liar forged in the client's name the committee
    /// refused as forgeries.
    #[must_use]
    pub fn refused(&self) -> u64 {
        self.refused.load(Ordering::Relaxed)
    }

    /// How many duplicated requests and messages reached a member.
    #[must_use]
    pub fn echoes(&self) -> u64 {
        self.network.echoes()
    }

    /// The members whose state holds a write the liar forged, or cannot
    /// say.
    pub async fn forged(&self) -> Vec<NodeId> {
        let mut holding = Vec::new();
        for (id, replica) in &self.members {
            let read = replica
                .read(|state| !matches!(state.kv().get(FORGED), Ok(None)))
                .await;
            if matches!(read, Ok(true)) {
                holding.push(*id);
            }
        }
        holding
    }

    /// What member `id` answers `call` on `shard`, as its lie, if any,
    /// makes it.
    async fn answer(&self, id: NodeId, shard: ShardId, call: Call) -> io::Result<Reply> {
        let Some(replica) = self.members.get(&id) else {
            return Err(io::Error::other("no such member"));
        };
        if shard != self.shard.id() {
            return Ok(Reply::NoReplica);
        }
        let lie = self
            .liar
            .filter(|(liar, _)| *liar == id)
            .map(|(_, lie)| lie);
        if lie == Some(Lie::Silence) {
            SimRuntime::sleep(SILENCE).await;
            return Err(io::Error::other("the member said nothing"));
        }
        if lie == Some(Lie::Impersonation) && matches!(call, Call::Submit(_)) {
            self.impersonate(replica);
        }
        // The request may come again later, as a duplicate whose answer
        // is lost.
        let (again, echoed) = (call.clone(), Arc::clone(replica));
        self.network.echo(CLIENT, id, move || async move {
            let _lost: Reply = answer_bft(&echoed, again, &SimClock).await;
        });
        let reply = answer_bft(replica, call, &SimClock).await;
        Ok(match lie {
            Some(Lie::Values) => self.misread(reply),
            Some(Lie::Results) => self.misreport(reply),
            Some(Lie::Alarm) => self.alarm(reply),
            Some(Lie::Hush) => hush(reply),
            Some(Lie::Impersonation | Lie::Silence) | None => reply,
        })
    }

    /// Hands `replica` a write in the client's name, signed with its own
    /// key: one the client never signed.
    fn impersonate(&self, replica: &Arc<SimReplica>) {
        let Ok(encoded) = Command::Kv(WriteBatch::new().put(FORGED, FORGED)).encode() else {
            return;
        };
        let drawn = u128::from(self.rng.lock().next_u64());
        let nonce = Nonce::new(drawn.to_le_bytes());
        let client = self.writer.verifying_key();
        let ingress = Ingress::new(
            replica_now().after(LIFETIME),
            nonce,
            Principal::of(&client),
            encoded.payload().to_vec(),
        );
        let own = signing_key(replica.node(), KeyPurpose::Caller);
        let forged =
            SignedIngress::delegated(Chain::direct(client), &own, &replica.addressee(), ingress);
        let replica = Arc::clone(replica);
        let refused = Arc::clone(&self.refused);
        drop(SimRuntime::spawn(async move {
            if let Ok(Settled::Forged(_)) = replica.offer(forged).await {
                let _before = refused.fetch_add(1, Ordering::Relaxed);
            }
        }));
    }

    /// `reply`, with values no one wrote and versions far from the
    /// decided one.
    fn misread(&self, reply: Reply) -> Reply {
        match reply {
            Reply::Value(value) => Reply::Value(Some(forge(value.unwrap_or_default()))),
            Reply::Entries(entries) => Reply::Entries(
                entries
                    .into_iter()
                    .map(|(key, value)| (key, forge(value)))
                    .collect(),
            ),
            Reply::AsOf(seen) => Reply::AsOf(seen.into_iter().map(misseen).collect()),
            told @ Reply::Told(_) => retold(told, |reign, what| (reign, misfound(what))),
            Reply::History(history) => {
                Reply::History(Box::new(misremember(&mut self.rng.lock(), *history)))
            }
            Reply::Begun { shard, at } => {
                let at = if self.rng.lock().chance(500) {
                    Version::new(at.get().saturating_add(1_000))
                } else {
                    Version::new(0)
                };
                Reply::Begun { shard, at }
            }
            Reply::Certified(proof) => Reply::Certified(tamper(&mut self.rng.lock(), proof)),
            other @ (Reply::Map { .. }
            | Reply::Applied(_)
            | Reply::Misrouted(_)
            | Reply::Refused(_)
            | Reply::TooLarge
            | Reply::Failed(_)
            | Reply::Status(_)
            | Reply::NotLeader(_)
            | Reply::Discarded(_)
            | Reply::NoReplica
            | _) => other,
        }
    }

    /// `reply`, after which whatever the member watched is over: it says that
    /// it starts to watch anew.
    fn alarm(&self, reply: Reply) -> Reply {
        retold(reply, |reign, what| {
            if matches!(what, What::Kept(_)) {
                return (reign, what);
            }
            (Reign::new(self.rng.lock().next_u64()), what)
        })
    }

    /// `reply`, with what became of a write turned around.
    fn misreport(&self, reply: Reply) -> Reply {
        match reply {
            Reply::Status(Status::Applied(_)) => Reply::Status(Status::Unapplied),
            Reply::Statuses(statuses) => Reply::Statuses(
                statuses
                    .into_iter()
                    .map(|status| {
                        if matches!(status, Status::Applied(_)) {
                            Status::Unapplied
                        } else {
                            let version = Version::new(self.rng.lock().below(1_000));
                            Status::Applied(Outcome::Committed(version))
                        }
                    })
                    .collect(),
            ),
            Reply::Status(_) | Reply::Applied(_) => {
                let version = Version::new(self.rng.lock().below(1_000));
                Reply::Status(Status::Applied(Outcome::Committed(version)))
            }
            Reply::Certified(proof) => Reply::Certified(tamper(&mut self.rng.lock(), proof)),
            other @ (Reply::Map { .. }
            | Reply::Value(_)
            | Reply::Entries(_)
            | Reply::Begun { .. }
            | Reply::Misrouted(_)
            | Reply::Refused(_)
            | Reply::TooLarge
            | Reply::Failed(_)
            | Reply::NotLeader(_)
            | Reply::Discarded(_)
            | Reply::NoReplica
            | _) => other,
        }
    }
}

/// `bytes` with one bit of one byte, which `rng` picks, flipped: a proof
/// or a committee that no member signed.
fn tamper(rng: &mut Rng, mut bytes: Vec<u8>) -> Vec<u8> {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    let at = usize::try_from(rng.below(len)).unwrap_or(0);
    if let Some(byte) = bytes.get_mut(at) {
        *byte ^= 1;
    }
    bytes
}

/// `value` with one more element than it holds, as the lists of the
/// isolation checks keep them: eight bytes no one wrote.
fn forge(mut value: Vec<u8>) -> Vec<u8> {
    value.extend_from_slice(&[u8::MAX; 8]);
    value
}

/// `history`, with one change more than were made, or with none, and up to a
/// moment that is still to come.
fn misremember(rng: &mut Rng, history: History) -> History {
    let History::Changed { shard, changes } = history else {
        return history;
    };
    let mut entries = changes.entries;
    if rng.chance(500) {
        entries.clear();
    } else {
        let act = Act::Removed(FORGED.to_vec());
        entries.push(Entry::new(Version::ZERO, changes.until, vec![act]));
    }
    let changes = Recorded::new(entries, changes.until.after(SILENCE));
    History::Changed { shard, changes }
}

/// `sight`, with the value it shows, if it shows one, turned into another.
fn misseen(sight: Sight) -> Sight {
    if let Sight::Value(value) = sight {
        Sight::Value(Some(forge(value.unwrap_or_default())))
    } else {
        sight
    }
}

/// `reply`, if it tells whoever keeps an answer up to date something, with what
/// `tells` makes of that.
fn retold(reply: Reply, tells: impl FnOnce(Reign, What) -> (Reign, What)) -> Reply {
    let Reply::Told(told) = reply else {
        return reply;
    };
    let (reign, what) = told.into_parts();
    let (reign, what) = tells(reign, what);
    Reply::Told(Box::new(Told::new(reign, what)))
}

/// `what`, with values no one wrote.
fn misfound(what: What) -> What {
    let What::Kept(Kept {
        placed,
        until,
        findings: Findings::Sights(sights),
        ..
    }) = what
    else {
        return what;
    };
    let sights = sights.into_iter().map(misseen).collect();
    What::Kept(Kept::new(placed, until, Findings::Sights(sights)))
}

/// `reply`, in which nothing changed, and nothing will for a while.
fn hush(reply: Reply) -> Reply {
    retold(reply, |reign, what| {
        let what = match what {
            What::Changes(changes) => {
                let quiet = changes.quiet.after(SILENCE);
                let hushed = Changes::new(Vec::new(), changes.heard, quiet);
                What::Changes(hushed.once(changes.applied))
            }
            // It watches it, it says.
            What::Kept(kept) => What::Kept(Kept::new(Placed::Watching, kept.until, kept.findings)),
            other => other,
        };
        (reign, what)
    })
}

/// The client reaches each member across the network: a request or its
/// reply may be lost, or come late.
impl Reach for &Committee {
    async fn reach(&self, node: NodeId, _peer: &Peer, request: &Request) -> io::Result<Reply> {
        if self.network.ferry(CLIENT, node).await == Passage::Lost {
            return Err(io::Error::other("the request was lost"));
        }
        let reply = match request {
            Request::Map => Reply::Map {
                registry: Box::new(self.registry.clone()),
                peers: self.peers.clone(),
            },
            Request::Shard(shard, call) => self.answer(node, *shard, call.clone()).await?,
            Request::Judge(_) | _ => return Err(io::Error::other("an unknown request")),
        };
        if self.network.ferry(node, CLIENT).await == Passage::Lost {
            return Err(io::Error::other("the reply was lost"));
        }
        Ok(reply)
    }
}

/// How a client reaches both a cluster's crash fault tolerant shards,
/// through their leaders, and a committee's shard, across the network.
#[derive(Debug, Clone, Copy)]
pub struct Carrier<'a> {
    cluster: &'a Cluster,
    committee: &'a Committee,
}

impl Reach for Carrier<'_> {
    async fn reach(&self, node: NodeId, peer: &Peer, request: &Request) -> io::Result<Reply> {
        match request {
            Request::Shard(shard, call) if *shard != self.committee.shard.id() => self
                .cluster
                .call(*shard, call.clone())
                .await
                .ok_or_else(|| io::Error::other("no leader answered")),
            Request::Map | Request::Shard(..) | _ => {
                (&self.committee).reach(node, peer, request).await
            }
        }
    }
}

/// The client's end of the network: no member's.
const CLIENT: NodeId = NodeId::new(0);

/// The keys member `id`, at `home`, votes with. They sign alike in every run.
fn keyring(home: &Path, id: NodeId) -> io::Result<Keyring> {
    let mut nth = 0_u64;
    Keyring::open(&home.join("votes"), move |bytes| {
        let drawn = drawn(id, nth);
        bytes
            .iter_mut()
            .zip(drawn)
            .for_each(|(byte, drawn)| *byte = drawn);
        nth = nth.saturating_add(1);
        Ok(())
    })
    .map(Keyring::repeatable)
}

/// Starts the replica of `voter`, the member `node`, journaling in `home`,
/// on `wire`, and a task that has it ask again, beat by beat, while it
/// lives.
fn start(
    home: &Path,
    (node, voter): (NodeId, Voter),
    shard: &Shard,
    peers: &BTreeMap<NodeId, Peer>,
    wire: Wire,
) -> Result<Arc<SimReplica>, SimError> {
    let state = ShardState::new(shard.clone(), KvState::default());
    // Where a member keeps its keys is its own choice, so they differ: in
    // files, in memory, and in either as its node has room.
    let (keeping_in, allowance) = match node.get() % 3 {
        0 => (KeysIn::Memory, Allowance::new(4096)),
        1 => (KeysIn::Memory, Allowance::default()),
        _ => (KeysIn::Files(Slack::at_least(0)), Allowance::default()),
    };
    let ledger = Ledger::new(state)
        .keeping_in(keeping_in)
        .within(allowance.share());
    let options = oleaph_wal::Options::default();
    let member = Restart::new(home.join("bft"), &options, voter, &ledger)
        .and_then(|restart| restart.member(BEAT))
        .map_err(io::Error::other)?;
    // A run is to go alike each time, however fast the disk is.
    let member = member.waiting();
    let replica = Arc::new_cyclic(|replica| {
        let wire = Wire {
            replica: Weak::clone(replica),
            ..wire
        };
        oleaph_bft::dag::Replica::start(member, peers.clone(), PACE, wire)
    });
    let beating = Arc::downgrade(&replica);
    drop(SimRuntime::spawn(async move {
        loop {
            SimRuntime::sleep(BEAT).await;
            match beating.upgrade() {
                Some(held) => held.beat(),
                None => return,
            }
        }
    }));
    let applying = Arc::downgrade(&replica);
    drop(SimRuntime::spawn(async move {
        loop {
            SimRuntime::sleep(APPLIES).await;
            match applying.upgrade() {
                Some(held) => held.collect(),
                None => return,
            }
        }
    }));
    Ok(replica)
}

/// Where each member's replica is, for the messages sent to it.
#[derive(Debug, Clone, Default)]
struct Directory {
    replicas: Arc<Mutex<BTreeMap<NodeId, Weak<SimReplica>>>>,
}

impl Directory {
    fn join(&self, id: NodeId, replica: &Arc<SimReplica>) {
        drop(self.replicas.lock().insert(id, Arc::downgrade(replica)));
    }

    fn find(&self, id: NodeId) -> Option<Arc<SimReplica>> {
        self.replicas.lock().get(&id)?.upgrade()
    }
}

/// Whether a member sends the others anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Speech {
    Speaks,
    Silent,
}

/// The simulated [`Host`] of one member.
#[derive(Debug)]
struct Wire {
    node: NodeId,
    network: Network,
    directory: Directory,
    /// The replica its timers expire.
    replica: Weak<SimReplica>,
    /// How many timers it armed: a timer fires only if no later one was
    /// armed.
    timer: Arc<AtomicU64>,
    caller: SigningKey,
    speech: Speech,
}

impl Host for Wire {
    /// Encodes `message`, and delivers it decoded once the network carried
    /// it: a message that does not decode is lost.
    fn send(&self, to: NodeId, message: &Message) {
        if self.speech == Speech::Silent {
            return;
        }
        let mut encoded = Vec::new();
        if message.encode(&mut encoded).is_err() {
            return;
        }
        let (from, network, directory) = (self.node, self.network.clone(), self.directory.clone());
        let (again, echoed) = (encoded.clone(), directory.clone());
        network.echo(from, to, move || async move {
            if let (Some(replica), Ok(decoded)) = (echoed.find(to), Message::decode(&again)) {
                replica.receive(from, decoded);
            }
        });
        drop(SimRuntime::spawn(async move {
            if network.ferry(from, to).await == Passage::Lost {
                return;
            }
            if let (Some(replica), Ok(decoded)) = (directory.find(to), Message::decode(&encoded)) {
                replica.receive(from, decoded);
            }
        }));
    }

    fn wake(&self, round: Round, after: Duration) {
        let armed = self.timer.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        let (timer, replica) = (Arc::clone(&self.timer), Weak::clone(&self.replica));
        drop(SimRuntime::spawn(async move {
            SimRuntime::sleep(after).await;
            if timer.load(Ordering::Relaxed) == armed
                && let Some(replica) = replica.upgrade()
            {
                replica.expire(round);
            }
        }));
    }

    /// Members are found by id.
    fn meet(&self, _node: NodeId, _peer: &Peer) {}

    fn caller(&self) -> &SigningKey {
        &self.caller
    }

    fn applying(&self) -> Applying {
        Applying::Deferred
    }

    /// The simulation splits no shard.
    fn parting(&self) -> Parting {
        Parting::new(|parted| parted.tell(Fate::Kept))
    }

    /// No one listens there to what its apps publish.
    fn post(&self, _space: SpaceId, _posted: &oleaph_bft::Posted) {}

    fn now(&self) -> Time {
        replica_now()
    }
}

/// Now on the members' clocks: simulated time since the start.
fn replica_now() -> Time {
    Time::new(u64::try_from(elapsed().as_nanos()).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_client::{Client, Coordinator, Transacted};
    use oleaph_consensus::NodeId;
    use oleaph_raft::rt::AsyncRuntime as _;
    use openraft_rt_sim::SimRuntime;

    use oleaph_storage::{Deadline, Span};

    use super::{Committee, FORGED, Lie, SHARD, SPACE, forge, tamper};
    use crate::{Cluster, Faults, Rng, SimClock};

    /// Writes `key` through `client`, waiting at most a minute: whether
    /// it committed.
    async fn write(client: &Client<&Committee, SimClock>, key: &[u8]) -> bool {
        let mut txn = Coordinator::new(client).begin(SPACE);
        txn.put(key, "v").await.unwrap();
        let ended = SimRuntime::timeout(Duration::from_secs(60), Box::pin(txn.commit())).await;
        matches!(ended, Ok(Transacted::Committed(_)))
    }

    // A silent member and one cut off are two faults of a committee of
    // four, which tolerates one: nothing is decided until the cut heals.
    // With one member silent, every other must vote in each view, so a
    // lost message costs a view and the timeouts double: on some seeds of
    // the network a write takes past a minute. This one's does not.
    #[test]
    fn a_committee_decides_while_one_member_fails() {
        SimRuntime::with_seed(5).block_on(async {
            let mut cluster = Cluster::start(5, 4, Faults::default()).unwrap();
            cluster.settle().await.unwrap();
            let [one, two, three, four] = [1, 2, 3, 4].map(NodeId::new);
            let committee = Committee::charter(&cluster, 3, Some((four, Lie::Silence)))
                .await
                .unwrap();
            cluster.shutdown().unwrap();
            assert_eq!(committee.members(), [one, two, three, four], "members");
            let client = committee.client(1);
            assert!(client.learn().await, "learned");
            assert!(write(&client, b"a").await, "one silent");
            committee.isolate(three);
            assert!(!write(&client, b"b").await, "one silent, one cut off");
            committee.heal();
            assert!(write(&client, FORGED).await, "healed");
            // A write commits once a quorum applies it; a member that lagged
            // applies it a little later. The silent one asks nobody for a
            // block it missed, so nothing says that it ever does.
            let spoken = [one, two, three];
            let mut written = committee.forged().await;
            let mut waited = 0;
            while waited < 100 && !spoken.iter().all(|id| written.contains(id)) {
                SimRuntime::sleep(Duration::from_millis(100)).await;
                written = committee.forged().await;
                waited += 1;
            }
            written.retain(|id| *id != four);
            assert_eq!(written, spoken, "written");
            assert_eq!(committee.refused(), 0, "nothing forged");
            let listed = client
                .listed(
                    SHARD,
                    committee.members(),
                    (vec![Span::FULL.into()], Deadline::ZERO),
                    |_| true,
                )
                .await;
            assert!(listed.is_some(), "a member proves its keys for a follower");
        });
    }

    #[test]
    fn a_tampered_proof_differs_in_one_bit() {
        let mut rng = Rng::new(3);
        for _ in 0..20 {
            let bytes = vec![u8::MAX; 9];
            let tampered = tamper(&mut rng, bytes.clone());
            assert_eq!(tampered.len(), bytes.len(), "as long");
            let flipped: u32 = bytes
                .iter()
                .zip(&tampered)
                .map(|(byte, other)| (byte ^ other).count_ones())
                .sum();
            assert_eq!(flipped, 1, "{tampered:?}");
        }
        assert_eq!(
            tamper(&mut rng, Vec::new()),
            Vec::<u8>::new(),
            "nothing to flip"
        );
    }

    #[test]
    fn a_forged_value_holds_one_element_more() {
        assert_eq!(forge(vec![1; 8]), [[1; 8], [u8::MAX; 8]].concat());
        assert_eq!(forge(Vec::new()), [u8::MAX; 8]);
    }
}
