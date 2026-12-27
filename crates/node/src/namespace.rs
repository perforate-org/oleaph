//! Namespaces made from the console: the meta shard records the namespace
//! and its first shard, and this node starts that shard on the meta
//! shard's voters.
//!
//! A Byzantine fault tolerant namespace is made by its committee's
//! charter instead, which the node records in the meta shard with
//! [`charter`].
//!
//! The meta shard records how durably each namespace's replicas keep its
//! writes; every node reads that from its own replica of the meta shard
//! now and then and has each replica it holds sync its log so, with
//! [`keep`]. The meta shard itself syncs each write, whatever it records.
//! So it reads where the operator's moves keep each namespace's keys, in
//! memory or in pages, and moves each replica's keys there a step at a
//! time, with [`Placing`].
//!
//! The meta shard takes the namespace's id and its first shard's id in
//! one transaction, which also records the shard on the voters, so that
//! clients route to it at once. This node then seeds its own replica of
//! the shard with that membership; it campaigns, and the other voters
//! receive the shard from it as it leads.
//!
//! The region's operator, whose node signs with its caller key, moves
//! spans of a crash fault tolerant namespace's keys from the console, a
//! [`Region`] command:
//!
//! ```text
//! operator [<key>]                       hand the region to <key>, or to this node's caller key;
//!                                        the first claims it with its own signature
//! move <namespace> <start>..[<end>] to memory|pages
//!                                        keep the span's keys in that medium
//! move <namespace> <start>..[<end>] into <namespace>
//!                                        move the span's keys into a bft namespace
//! move <namespace> <start>..[<end>] flush <namespace> [whole] [carry|evict] [every <ms>|above <bytes>]
//!                                        write the span's keys into another cft namespace,
//!                                        now and then
//! flush <serial>                         run a round of the flush now
//! stop <serial>                          stop a move that is only ordered, or a flush
//! moves                                  the operator, and every move with how far it got
//! ```
//!
//! Keys are text, as `put` writes them; a span without an end runs to the
//! last key.
//!
//! The meta shard records each move as ordered. A move to a medium every
//! node carries out on the replicas it holds, each on its own, as it reads
//! the moves now and then: where a replica keeps its keys is its own
//! affair, and changes neither what it holds nor how it reads, so no
//! entry goes through the log for it. A replica that keeps its keys in
//! memory alone is given pages the first time some go into pages, which
//! then hold every key as of each checkpoint, those in memory too. A move
//! into a namespace
//! the node then carries out at once, as a client signing with its caller
//! key: it locks the span, imports it into the namespace's shard, which
//! takes it only where the shard's terms feed the operator from the
//! namespace, and clears it where it came from once the import is
//! sealed. It records in the meta shard how far the move got, moved or
//! stopped; a move stopped is ordered again to try again. A flush runs
//! in rounds, now and then as its cadence says, on the node that leads
//! the shard where its span starts, or when asked with `flush`; see
//! [`Flushes`].

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use oleaph_bft::Landing;
use oleaph_client::{Carriage, Client, Round, Signer, Unflushed};
use oleaph_consensus::Replicated as _;
use oleaph_crypto::{SigningKey, VerifyingKey};
use oleaph_meta::{
    Advance, Advanced, Assurance, Cadence, Chartered, Created, Creation, Destination, Durability,
    Flow, Flushing, Meta, MetaError, Moves, Namespace, NamespaceName, Noted, Operating, Ordered,
    Registry, Stage, Unhanded, Unordered,
};
use oleaph_net::{Inbox, Quic, Replica, Store, Wall};
use oleaph_objects::{Following, Refused};
use oleaph_raft::{Flush, NodeId, Peer, Protection};
use oleaph_shard::{NamespaceId, Shard, ShardId, ShardMap};
use oleaph_storage::{Footprint, Restrata, Span, Spans};

use oleaph_join::Anchors;

/// Why a namespace was not made, or not started.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Uncreated {
    /// The node holds no replica of the meta shard to find its leader by.
    #[error("this node holds no replica of the meta shard")]
    NoMeta,
    /// The node does not vote in the meta shard, so it would not be a
    /// voter of the new shard either, and could not start it.
    #[error("this node does not vote in the meta shard")]
    NotVoter,
    /// A Byzantine fault tolerant namespace is made by its committee's
    /// charter, not from the console.
    #[error("a bft namespace is made by its committee's charter: `namespace <id> <name>`")]
    Chartered,
    /// A namespace of that name is there already: this one.
    #[error("there is a namespace of that name already: {0}")]
    Taken(Namespace),
    /// The ids a charter names were handed out already.
    #[error("the charter's namespace or shard id is taken")]
    Spent,
    /// The meta shard did not record the namespace.
    #[error(transparent)]
    Meta(#[from] MetaError),
    /// The meta shard recorded the namespace, but its first shard did not
    /// start on this node.
    #[error("{shard} is recorded, but did not start: {error}")]
    Unstarted {
        /// The shard.
        shard: Shard,
        /// Why.
        error: Box<oleaph_raft::Error>,
    },
}

/// Makes a namespace called `name`, kept as `assurance` says, and starts
/// its first shard on the meta shard's voters, this node among them.
/// Returns that shard.
///
/// # Errors
///
/// As [`Uncreated`] says.
pub async fn create(
    inbox: &Inbox,
    ask: &Quic,
    name: &NamespaceName,
    assurance: Assurance,
) -> Result<Shard, Uncreated> {
    if assurance != Assurance::Cft {
        return Err(Uncreated::Chartered);
    }
    let meta = inbox.replica(ShardId::META).ok_or(Uncreated::NoMeta)?;
    let members = meta.members();
    if !members.votes(inbox.id()) {
        return Err(Uncreated::NotVoter);
    }
    let voters = voters(&meta);
    let replicas: BTreeSet<NodeId> = voters.keys().copied().collect();
    // The shard's seed is the first entry of its log.
    let creation = Creation::new(name.clone(), replicas, 0);
    let shard = made(Meta::new(&meta, ask).create(creation).await?)?;
    inbox
        .found_shard(shard.clone(), voters)
        .map_err(|error| Uncreated::Unstarted {
            shard: shard.clone(),
            error: Box::new(error),
        })?;
    Ok(shard)
}

/// The voters of the meta shard, as `meta` knows them.
fn voters(meta: &Replica) -> BTreeMap<NodeId, Peer> {
    let members = meta.members();
    members
        .peers()
        .filter(|(id, _)| members.votes(*id))
        .map(|(id, peer)| (id, peer.clone()))
        .collect()
}

/// Starts the shards that `registry` records of `namespace` and this node
/// does not hold.
///
/// [`create`] recorded them just before the node stopped. Only for a node
/// that votes alone, as no other may have started them then.
///
/// # Errors
///
/// As [`Uncreated`] says.
pub fn found_again(
    inbox: &Inbox,
    registry: &Registry,
    namespace: NamespaceId,
) -> Result<(), Uncreated> {
    let meta = inbox.replica(ShardId::META).ok_or(Uncreated::NoMeta)?;
    let map = registry.map(namespace);
    for shard in map.iter().flat_map(ShardMap::iter) {
        if inbox.replica(shard.id()).is_none() {
            let founded = inbox.found_shard(shard.clone(), voters(&meta));
            founded.map_err(|error| Uncreated::Unstarted {
                shard: shard.clone(),
                error: Box::new(error),
            })?;
        }
    }
    Ok(())
}

/// Has the keys of the namespace so called be kept in pages, through `meta`,
/// signed by `caller`, who claims the region if nobody has.
///
/// # Errors
///
/// When the meta shard did not record it: why.
pub(crate) async fn keep_in_pages(
    meta: &Meta<'_, Replica, Quic>,
    caller: &SigningKey,
    namespace: &NamespaceName,
) -> Result<(), String> {
    let moves = meta.moves().await.map_err(|error| error.to_string())?;
    if moves.paged(namespace) == Spans::from(Span::FULL) {
        return Ok(());
    }
    if !moves.operated() {
        let _claimed = operate(meta, caller, None).await?;
    }
    let to = Destination::Medium(oleaph_meta::Medium::Pages);
    let asked = Asked::new(namespace.clone(), Span::FULL, to);
    order(meta, caller, asked).await.map(drop)
}

/// Records the namespace `chartered` names in the meta shard, through
/// this node's replica of it and `ask`, so that clients find it. Returns
/// its shard, which this node's replica of it decides already.
///
/// # Errors
///
/// As [`Uncreated`] says.
pub async fn charter(store: &Store, ask: &Quic, chartered: Chartered) -> Result<Shard, Uncreated> {
    let meta = store
        .inbox()
        .replica(ShardId::META)
        .ok_or(Uncreated::NoMeta)?;
    made(Meta::new(&meta, ask).charter(chartered).await?)
}

/// The shard of a namespace the meta shard made, or why it made none.
fn made(created: Created) -> Result<Shard, Uncreated> {
    match created {
        Created::Founded(shard) => Ok(shard),
        Created::Taken(namespace) => Err(Uncreated::Taken(namespace)),
        Created::Spent => Err(Uncreated::Spent),
        other => Err(MetaError::Remote(format!("unexpected {other:?}")).into()),
    }
}

/// The id of the namespace called `name`, as the meta shard records it,
/// asked through this node's replica of the meta shard and `ask`. The
/// default namespace needs no asking.
///
/// # Errors
///
/// [`Unnamed::NoMeta`] when the node holds no replica of the meta shard,
/// [`Unnamed::Meta`] when the registry cannot be read, and
/// [`Unnamed::Unknown`] when there is no such namespace.
pub async fn resolve(
    store: &Store,
    ask: &Quic,
    name: &NamespaceName,
) -> Result<NamespaceId, Unnamed> {
    if *name == NamespaceName::default_name() {
        return Ok(NamespaceId::DEFAULT);
    }
    let meta = store
        .inbox()
        .replica(ShardId::META)
        .ok_or(Unnamed::NoMeta)?;
    let registry = Meta::new(&meta, ask).registry().await?;
    registry
        .namespace(name)
        .map(Namespace::id)
        .ok_or_else(|| Unnamed::Unknown(name.clone()))
}

/// Why a namespace's name did not resolve.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unnamed {
    /// The node holds no replica of the meta shard to ask.
    #[error("this node holds no replica of the meta shard")]
    NoMeta,
    /// The registry could not be read.
    #[error(transparent)]
    Meta(#[from] MetaError),
    /// There is no namespace of that name.
    #[error("there is no namespace {0}")]
    Unknown(NamespaceName),
}

/// How often the node looks at the durabilities the meta shard records,
/// and keeps its replicas so with [`keep`].
pub const KEPT_EVERY: Duration = Duration::from_secs(5);

/// Why the replicas were not kept as the records say.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unkept {
    /// The node holds no replica of the meta shard to read them from.
    #[error("this node holds no replica of the meta shard")]
    NoMeta,
    /// The meta shard's records do not read: they do not decode, or its
    /// disk failed.
    #[error("the meta shard's records do not read: {0}")]
    Unread(#[from] oleaph_meta::Unread<oleaph_storage::PagedError>),
    /// A replica's log failed.
    #[error(transparent)]
    Log(#[from] oleaph_raft::Error),
}

/// Has each replica `store` holds sync and protect its log as its
/// namespace's durability and protection say.
///
/// The records are those this node's replica of the meta shard last
/// applied; the meta shard's own replica always syncs each write and
/// checksums its log. A replica that holds no state yet does not
/// know its namespace, and is kept on a later call.
///
/// # Errors
///
/// [`Unkept`]; the replicas before a failing one are kept.
pub fn keep(store: &Store) -> Result<(), Unkept> {
    let meta = store.inbox().replica(ShardId::META).ok_or(Unkept::NoMeta)?;
    let registry = meta.read_local(|state| Registry::read(state.kv()))?;
    meta.protect(Protection::Checksum);
    for replica in held(store) {
        let namespace = replica.read_local(|state| state.shard().namespace());
        replica.set_flush(flush(registry.durability(namespace)));
        replica.protect(registry.protection(namespace));
    }
    Ok(())
}

/// The replicas `store` holds that hold state, of every shard but the meta
/// shard: those a namespace's records apply to. The meta shard's own
/// replica always syncs each write and keeps its keys in memory, whatever
/// the default namespace's records say.
fn held(store: &Store) -> impl Iterator<Item = Arc<Replica>> {
    store
        .replicas()
        .into_iter()
        .filter(|replica| replica.shard_id() != ShardId::META && replica.is_initialized())
}

/// Rounds of moving the keys of the replicas a node holds between memory
/// and pages, as the operator's moves say, each off the node's loop.
#[derive(Debug, Default)]
pub struct Placing {
    round: Option<tokio::task::JoinHandle<()>>,
}

impl Placing {
    /// Starts the next round, unless the last one goes on: it reads where
    /// the keys go, and moves them there a step at a time.
    /// What a round leaves where it was moves in the next.
    pub fn next(&mut self, store: &Store) {
        if self
            .round
            .as_ref()
            .is_some_and(|round| !round.is_finished())
        {
            return;
        }
        if let Ok(layered) = layered(store) {
            self.round = Some(tokio::task::spawn_blocking(move || {
                drop(place(&layered));
            }));
        }
    }
}

/// The replicas `store` holds, each with the spans of its namespace whose
/// keys go into pages.
///
/// They are as this node's replica of the meta shard last applied the
/// operator's moves: what [`place`] moves the keys of each to. A replica
/// that holds no state yet does not know its namespace, and is left to a
/// later call.
///
/// # Errors
///
/// [`Unkept::NoMeta`] and [`Unkept::Unread`].
fn layered(store: &Store) -> Result<Vec<(Arc<Replica>, Spans)>, Unkept> {
    let meta = store.inbox().replica(ShardId::META).ok_or(Unkept::NoMeta)?;
    let (registry, moves) = meta.read_local(|state| {
        Ok::<_, Unkept>((Registry::read(state.kv())?, Moves::read(state.kv())?))
    })?;
    let names: BTreeMap<NamespaceId, &NamespaceName> = registry
        .namespaces()
        .map(|(name, namespace)| (namespace.id(), name))
        .collect();
    Ok(held(store)
        .map(|replica| {
            let namespace = replica.read_local(|state| state.shard().namespace());
            let paged = names
                .get(&namespace)
                .map(|name| moves.paged(name))
                .unwrap_or_default();
            (replica, paged)
        })
        .collect())
}

/// The most steps [`place`] takes with one replica: what bounds it even
/// if a replica never settled. What is left goes on at the next call.
const MOST_STEPS: usize = 1 << 16;

/// Moves the keys of each replica of `layered` a step at a time, as
/// [`layered`] says, until every key is where it goes: entries apply
/// between steps. It blocks while it moves them.
///
/// # Errors
///
/// [`Unkept::Log`] when a replica's pages cannot be made or its keys read
/// or kept; the replicas before it are placed.
fn place(layered: &[(Arc<Replica>, Spans)]) -> Result<(), Unkept> {
    for (replica, paged) in layered {
        for _ in 0..MOST_STEPS {
            if replica.restrata(paged)? != Restrata::Going {
                break;
            }
        }
    }
    Ok(())
}

/// Why a round of a flush did not run, or was not recorded.
#[derive(Debug, thiserror::Error)]
enum Unran {
    /// The client does not know a namespace the flush names.
    #[error("there is no namespace {0}")]
    Unknown(NamespaceName),
    /// The round stopped.
    #[error(transparent)]
    Flush(#[from] Unflushed),
    /// The chunks of the large objects it carries were not all copied.
    #[error("the chunks of large objects did not follow: {0}")]
    Unfollowed(#[from] Refused),
    /// The round ran, but the meta shard did not record it.
    #[error("flushed, but not recorded: {0}")]
    Unrecorded(MetaError),
}

/// Runs a round of `flushing` through `client`, which knows where the
/// shards are, and records it through `meta`: the round, and how the meta
/// shard took it.
///
/// # Errors
///
/// As [`Unran`] says.
async fn run(
    client: &Client<Quic, Wall>,
    meta: &Meta<'_, Replica, Quic>,
    flushing: &Flushing,
) -> Result<(Round, Noted), Unran> {
    let (from, _) = flushing.source();
    let into = flushing.flow().into();
    let id = |name: &NamespaceName| {
        client
            .namespace(name)
            .ok_or_else(|| Unran::Unknown(name.clone()))
    };
    let (from, into) = (id(from)?, id(into)?);
    // The chunks of large objects go before the entries that name them.
    let mut following = Following::begin(client, (from, into), flushing.source().1).await?;
    let round = oleaph_client::flush(client, (from, into), flushing).await?;
    let _copied = following.finish().await?;
    let noted = meta
        .note(round.note().clone())
        .await
        .map_err(Unran::Unrecorded)?;
    Ok((round, noted))
}

/// The rounds of the operator's flushes that a node runs on its own, each
/// by the node that leads the shard where its span starts, as its cadence
/// says.
///
/// The node looks at the flushes its replica of the meta shard records
/// every [`KEPT_EVERY`]: one that runs every so often is due once that
/// long passed since this node ran it last, and one that runs above a
/// size once the shard where its span starts holds more. A round runs off
/// the node's loop, as a client of the cluster, and the meta shard
/// records it only after the round it read: of two nodes that ran the
/// same round, as one took over the shard from the other, only one
/// records it, and the other's is run again.
#[derive(Debug, Default)]
pub struct Flushes {
    /// When this node last ran a round of each flush, by serial.
    ran: BTreeMap<u64, Instant>,
    batch: Option<tokio::task::JoinHandle<()>>,
}

impl Flushes {
    /// Runs the rounds that are due, unless the last batch goes on: of
    /// the flushes whose span starts in a shard this node leads.
    pub async fn next(&mut self, store: &Store, quic: &Quic, anchors: &Anchors) {
        if self
            .batch
            .as_ref()
            .is_some_and(|batch| !batch.is_finished())
        {
            return;
        }
        let Some(meta) = store.inbox().replica(ShardId::META) else {
            return;
        };
        let Ok(flushes) = flushes(&meta) else {
            return;
        };
        let now = Instant::now();
        // Only the flushes that go on are remembered.
        let mut ran = BTreeMap::new();
        let mut due = Vec::new();
        for (flushing, shard) in flushes {
            let serial = flushing.serial();
            let last = self.ran.get(&serial).copied();
            if is_due(store, &flushing, shard, (last, now)).await {
                let _new: Option<Instant> = ran.insert(serial, now);
                due.push(flushing);
            } else if let Some(last) = last {
                let _new: Option<Instant> = ran.insert(serial, last);
            }
        }
        self.ran = ran;
        let Some(client) = (!due.is_empty())
            .then(|| crate::transacting((store, quic, anchors)).ok())
            .flatten()
        else {
            return;
        };
        let quic = quic.clone();
        self.batch = Some(tokio::spawn(async move {
            if !client.learn().await {
                return;
            }
            let meta = Meta::new(meta.as_ref(), &quic);
            for flushing in due {
                // A round that did not run is run again when next due.
                drop(run(&client, &meta, &flushing).await);
            }
        }));
    }
}

/// Every flush the meta shard's replica `meta` last applied, that runs
/// on its own, with the shard of its namespace where its span starts, if
/// the registry names its namespace.
fn flushes(
    meta: &Replica,
) -> Result<Vec<(Flushing, Option<ShardId>)>, oleaph_meta::Unread<oleaph_storage::PagedError>> {
    meta.read_local(|state| {
        let registry = Registry::read(state.kv())?;
        let moves = Moves::read(state.kv())?;
        Ok(moves
            .flushes()
            .into_iter()
            .filter(|flushing| flushing.flow().cadence() != Cadence::Manual)
            .map(|flushing| {
                let (name, span) = flushing.source();
                let shard = registry
                    .namespace(name)
                    .and_then(|namespace| registry.map(namespace.id()))
                    .map(|map| map.locate(span.start()).id());
                (flushing, shard)
            })
            .collect())
    })
}

/// Whether a round of `flushing` is due on this node, which last ran one
/// at `last`, if it did, and now is `now`: this node leads `shard`, where
/// the span starts, and the cadence says it is due.
async fn is_due(
    store: &Store,
    flushing: &Flushing,
    shard: Option<ShardId>,
    (last, now): (Option<Instant>, Instant),
) -> bool {
    let Some(replica) = shard.and_then(|shard| store.inbox().replica(shard)) else {
        return false;
    };
    // A replica that does not lead refuses the read: its leader runs it.
    let Ok(Ok(footprint)) = replica
        .read(|state| oleaph_storage::KvStateOn::footprint(state.kv()))
        .await
    else {
        return false;
    };
    let since = last.map(|last| now.saturating_duration_since(last));
    ripe(flushing.flow().cadence(), footprint, since)
}

/// Whether `cadence` calls for a round when the shard's keys take
/// `footprint`, and a round last ran `since` ago, if one did.
fn ripe(cadence: Cadence, footprint: Footprint, since: Option<Duration>) -> bool {
    match cadence {
        Cadence::Every(period) => since.is_none_or(|since| since >= period.get()),
        Cadence::Above(bytes) => footprint > Footprint::new(bytes.get()),
        Cadence::Manual | _ => false,
    }
}

/// How a replica's log syncs to keep writes as durably as `durability`.
const fn flush(durability: Durability) -> Flush {
    match durability {
        Durability::Interval(period) => Flush::Every(period.get()),
        Durability::Leader(period) => Flush::Leader(period.get()),
        Durability::Sync | Durability::Fast | _ => Flush::EachAppend,
    }
}

/// A console command on the region's operator and its moves.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Region {
    /// Hands the region to the key, or to this node's caller's.
    Operator(Option<VerifyingKey>),
    /// Moves a span of a namespace's keys, signed by this node's caller.
    Move(Asked),
    /// Runs a round of the flush with this serial now.
    Flush(u64),
    /// Stops the move with this serial: a flush, or one only ordered.
    Stop(u64),
    /// Shows the region's operator and every move.
    Moves,
}

impl Region {
    /// Reads `operator [<key>]`, `move ...`, `flush <serial>`, `stop
    /// <serial>` or `moves`.
    pub(crate) fn parse(words: &[&str]) -> Option<Self> {
        match words {
            ["operator"] => Some(Self::Operator(None)),
            ["operator", key] => key.parse().ok().map(Some).map(Self::Operator),
            ["move", rest @ ..] => Asked::parse(rest).map(Self::Move),
            ["flush", serial] => serial.parse().ok().map(Self::Flush),
            ["stop", serial] => serial.parse().ok().map(Self::Stop),
            ["moves"] => Some(Self::Moves),
            _ => None,
        }
    }

    /// Runs the command on `meta`, signing with `caller`, this node's
    /// caller key, and says what came of it. A move into a namespace is
    /// carried out at once, through the nodes `store` knows of, reached
    /// through `quic`.
    pub(crate) async fn run(
        self,
        meta: &Meta<'_, Replica, Quic>,
        caller: &SigningKey,
        (store, quic, anchors): (&Store, &Quic, &Anchors),
    ) -> String {
        match self {
            Self::Operator(to) => operate(meta, caller, to)
                .await
                .unwrap_or_else(|unhanded| unhanded),
            Self::Move(asked) => {
                let into = match &asked.to {
                    Destination::Namespace(name) => Some(name.clone()),
                    Destination::Medium(_) | _ => None,
                };
                let (namespace, span) = (asked.namespace.clone(), asked.span.clone());
                let (shown, serial) = match order(meta, caller, asked).await {
                    Ok(recorded) => recorded,
                    Err(refused) => return refused,
                };
                let Some(into) = into else {
                    return format!("ok: {shown}, recorded");
                };
                let stage = match crate::transacting((store, quic, anchors)) {
                    Ok(client) => {
                        let client = client.signing(Signer::key(caller.clone()));
                        carry(&client, (&namespace, &into), span).await
                    }
                    Err(error) => Carrying::Stopped(error.to_string()),
                };
                let advanced = meta
                    .advance(Advance::new(serial, stage.clone().into()))
                    .await;
                said(&shown, &stage, advanced)
            }
            Self::Flush(serial) => flush_now(meta, (store, quic, anchors), serial).await,
            Self::Stop(serial) => stop(meta, serial).await,
            Self::Moves => match meta.moves().await {
                Ok(moves) => moves.to_string(),
                Err(error) => format!("error: {error}"),
            },
        }
    }
}

/// What `move` is asked to do: the keys of a span of a namespace, and
/// where they go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    namespace: NamespaceName,
    span: Span,
    to: Destination,
}

impl Asked {
    /// The keys of `span` in the namespace so called, to `to`.
    #[must_use]
    pub const fn new(namespace: NamespaceName, span: Span, to: Destination) -> Self {
        Self {
            namespace,
            span,
            to,
        }
    }

    /// Reads `<namespace> <start>..[<end>] to <medium>`, `... into
    /// <namespace>` or `... flush <flow>`.
    fn parse(words: &[&str]) -> Option<Self> {
        let [namespace, span, how, rest @ ..] = words else {
            return None;
        };
        let to = match (*how, rest) {
            ("to", [to]) => Destination::Medium(to.parse().ok()?),
            ("into", [to]) => Destination::Namespace(to.parse().ok()?),
            ("flush", flow) => Destination::Flush(Flow::parse(flow)?),
            _ => return None,
        };
        Some(Self::new(
            namespace.parse().ok()?,
            crate::args::span(span)?,
            to,
        ))
    }
}

/// Hands the region to `to`, or to `caller`'s own key, signed with
/// `caller`: the operator's key, or the new one's when there is none. What came of it, or
/// why not.
async fn operate(
    meta: &Meta<'_, Replica, Quic>,
    caller: &SigningKey,
    to: Option<VerifyingKey>,
) -> Result<String, String> {
    let handover = match meta.moves().await {
        Ok(moves) => moves.hand_over(to, caller),
        Err(error) => return Err(format!("error: {error}")),
    };
    let Some(handover) = handover else {
        return Err("error: the region was handed over as often as it can be".to_owned());
    };
    let shown = handover.to_string();
    Err(match meta.operate(handover).await {
        Ok(Operating::Handed) => return Ok(format!("ok: {shown}")),
        Ok(Operating::Unhanded(Unhanded::Forged)) => {
            "error: only the region's operator hands it over".to_owned()
        }
        Ok(Operating::Unhanded(Unhanded::Stale(recorded))) => {
            format!("error: handover {recorded} is recorded already; try again")
        }
        Ok(other) => format!("error: unexpected {other:?}"),
        Err(error) => format!("error: {error}"),
    })
}

/// Signs the move `asked` with `caller`, the operator's key, under the
/// next serial, and records it: the move as shown, and its serial, or
/// why it was not recorded.
async fn order(
    meta: &Meta<'_, Replica, Quic>,
    caller: &SigningKey,
    asked: Asked,
) -> Result<(String, u64), String> {
    let given = match meta.moves().await {
        Ok(moves) => moves.order(asked.namespace, asked.span, asked.to, caller),
        Err(error) => return Err(format!("error: {error}")),
    };
    let shown = given.to_string();
    Err(match meta.order(given).await {
        Ok(Ordered::Recorded(serial)) => return Ok((shown, serial)),
        Ok(Ordered::Unordered(Unordered::Unoperated)) => {
            "error: no operator has claimed the region: `operator` first".to_owned()
        }
        Ok(Ordered::Unordered(Unordered::Forged)) => {
            "error: only the region's operator moves its keys".to_owned()
        }
        Ok(Ordered::Unordered(Unordered::Stale(_))) => {
            "error: another move took the serial; try again".to_owned()
        }
        Ok(Ordered::Unknown(name)) => format!("error: there is no namespace {name}"),
        Ok(Ordered::Unmovable(namespace)) => {
            format!("error: {namespace} is not crash fault tolerant: its committee keeps its keys")
        }
        Ok(Ordered::Unfit(namespace)) => {
            format!("error: {namespace} is not byzantine fault tolerant: moves go into a bft one")
        }
        Ok(Ordered::Untrusting(namespace)) => {
            format!("error: {namespace} is not crash fault tolerant: flushes go into a cft one")
        }
        Ok(Ordered::Looped) => "error: a flush writes into another namespace".to_owned(),
        Ok(other) => format!("error: unexpected {other:?}"),
        Err(error) => format!("error: {error}"),
    })
}

/// Runs a round of the flush with `serial` now, through the nodes `store`
/// knows of, reached through `quic`, and records it through `meta`.
async fn flush_now(
    meta: &Meta<'_, Replica, Quic>,
    (store, quic, anchors): (&Store, &Quic, &Anchors),
    serial: u64,
) -> String {
    let flushes = match meta.moves().await {
        Ok(moves) => moves.flushes(),
        Err(error) => return format!("error: {error}"),
    };
    let Some(flushing) = flushes
        .into_iter()
        .find(|flushing| flushing.serial() == serial)
    else {
        return format!("error: no flush {serial} goes on");
    };
    let client = match crate::transacting((store, quic, anchors)) {
        Ok(client) => client,
        Err(error) => return format!("error: {error}"),
    };
    if !client.learn().await {
        return "error: no node told where the shards are".to_owned();
    }
    match run(&client, meta, &flushing).await {
        Ok((round, noted)) => {
            let recorded = match noted {
                Noted::Recorded => String::new(),
                Noted::Behind(recorded) => {
                    format!(" (not recorded: round {recorded} was recorded already)")
                }
                Noted::Unknown(_) | _ => " (not recorded: the flush stopped)".to_owned(),
            };
            format!(
                "ok: flush {serial}, round {}: {} parcels written, {} unchanged, {} left for the next{recorded}",
                round.note().flushed().round(),
                round.written(),
                round.unchanged(),
                round.aborted(),
            )
        }
        Err(unran) => format!("error: {unran}"),
    }
}

/// Stops the move with `serial`, through `meta`.
async fn stop(meta: &Meta<'_, Replica, Quic>, serial: u64) -> String {
    match meta.advance(Advance::new(serial, Stage::Stopped)).await {
        Ok(Advanced::Recorded) => format!("ok: move {serial} stopped"),
        Ok(Advanced::Unknown(_)) => format!("error: there is no move {serial}"),
        Ok(Advanced::Settled(stage)) => format!("error: move {serial} is {stage} already"),
        Ok(other) => format!("error: unexpected {other:?}"),
        Err(error) => format!("error: {error}"),
    }
}

/// What came of carrying a span: the keys moved, landed and stayed too,
/// or did not move, and why.
#[derive(Debug, Clone)]
enum Carrying {
    /// They are where they went, and no longer where they were.
    Moved { landed: u64, cleared: u64 },
    /// They landed where they went, and are still where they were.
    Landed(u64),
    /// They got to this stage, but not all chunks of the large objects put
    /// while they moved followed them, and why.
    Trailing { stage: Stage, why: String },
    /// They did not move.
    Stopped(String),
}

impl From<Carrying> for Stage {
    fn from(carrying: Carrying) -> Self {
        match carrying {
            Carrying::Moved { landed, cleared } => Self::Moved { landed, cleared },
            Carrying::Landed(at) => Self::Landed(at),
            Carrying::Trailing { stage, .. } => stage,
            Carrying::Stopped(_) => Self::Stopped,
        }
    }
}

/// Carries the keys of `span` from the namespace `from` into the one
/// `into` through `client`, which signs as the operator.
async fn carry(
    client: &Client<Quic, Wall>,
    (from, into): (&NamespaceName, &NamespaceName),
    span: Span,
) -> Carrying {
    if !client.learn().await {
        return Carrying::Stopped("no node told where the shards are".to_owned());
    }
    let (Some(source), Some(target)) = (client.namespace(from), client.namespace(into)) else {
        return Carrying::Stopped(format!("{from} or {into} is not known"));
    };
    if client.unanchored(into) {
        return Carrying::Stopped(oleaph_join::Error::Unanchored(into.clone()).to_string());
    }
    // The chunks of large objects go before the entries that name them.
    let mut following = match Following::begin(client, (source, target), &span).await {
        Ok(following) => following,
        Err(refused) => return Carrying::Stopped(Unran::from(refused).to_string()),
    };
    let carriage = Carriage::new(source, target, span.clone(), Landing::Fresh);
    match client.carry(&carriage).await {
        Ok(carried) => {
            let landed = carried.at().get();
            let carrying = carried
                .cleared()
                .map_or(Carrying::Landed(landed), |cleared| Carrying::Moved {
                    landed,
                    cleared: cleared.get(),
                });
            // The old nodes still keep the chunks put while the keys moved.
            match insisted(async || following.finish().await).await {
                Ok(_copied) => carrying,
                Err(refused) => Carrying::Trailing {
                    stage: carrying.into(),
                    why: refused.to_string(),
                },
            }
        }
        Err(uncarried) => Carrying::Stopped(uncarried.to_string()),
    }
}

/// How often the chunks put while keys moved are copied, when that fails.
const FINISHES: usize = 5;

/// How long to wait before they are copied again.
const FINISH_AGAIN: Duration = Duration::from_secs(1);

/// What `tried` came to, tried again a few times while it fails.
async fn insisted<T, E>(mut tried: impl AsyncFnMut() -> Result<T, E>) -> Result<T, E> {
    let mut came = tried().await;
    for _ in 1..FINISHES {
        if came.is_ok() {
            break;
        }
        tokio::time::sleep(FINISH_AGAIN).await;
        came = tried().await;
    }
    came
}

/// What the console says of the move `shown` that came to `carrying`,
/// once the meta shard was told: `advanced`.
fn said(shown: &str, carrying: &Carrying, advanced: Result<Advanced, MetaError>) -> String {
    let unrecorded = match advanced {
        Ok(Advanced::Recorded) => String::new(),
        Ok(other) => format!(" (the meta shard kept {other:?})"),
        Err(error) => format!(" (the meta shard was not told: {error})"),
    };
    match carrying {
        Carrying::Stopped(why) => {
            format!("error: {shown}, recorded, but stopped: {why}{unrecorded}")
        }
        Carrying::Trailing { stage, why } => format!(
            "error: {shown}, recorded; {stage}{unrecorded}, but not every large object put \
             meanwhile followed: {why}"
        ),
        Carrying::Moved { .. } | Carrying::Landed(_) => {
            let stage = Stage::from(carrying.clone());
            format!("ok: {shown}, recorded; {stage}{unrecorded}")
        }
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;
    use std::time::Duration;

    use oleaph_meta::{After, Cadence, Destination, Durability, Flow, Medium, Period};
    use oleaph_raft::Flush;
    use oleaph_storage::{End, Footprint, Span};

    use super::{Asked, Region, flush, insisted, ripe};

    /// Which call was the last of something that fails `fails` times, and
    /// whether that one went well.
    async fn insisting(fails: u64) -> Result<u64, u64> {
        let mut calls = 1..;
        let trying = async || {
            let call = calls.next().unwrap_or(0);
            (call > fails).then_some(call).ok_or(call)
        };
        insisted(trying).await
    }

    #[tokio::test(start_paused = true)]
    async fn what_fails_is_tried_a_few_times() {
        assert_eq!(insisting(0).await, Ok(1), "once");
        assert_eq!(insisting(4).await, Ok(5), "at last");
        assert_eq!(insisting(5).await, Err(5), "not for ever");
    }

    #[test]
    fn a_cadence_says_when_a_round_is_due() {
        let never = None;
        let bytes = NonZeroU64::new(100).unwrap();
        let above = Cadence::Above(bytes);
        assert!(!ripe(above, Footprint::new(100), never), "at the bound");
        assert!(ripe(above, Footprint::new(101), never), "above it");
        let every = Cadence::Every(Period::from_millis(40).unwrap());
        assert!(ripe(every, Footprint::new(0), never), "never ran");
        let soon = Some(Duration::from_millis(39));
        assert!(!ripe(every, Footprint::new(0), soon), "too soon");
        let since = Some(Duration::from_millis(40));
        assert!(ripe(every, Footprint::new(0), since), "a period on");
        assert!(!ripe(Cadence::Manual, Footprint::new(101), never), "asked");
    }

    #[test]
    fn a_durability_is_a_flush() {
        assert_eq!(flush(Durability::Sync), Flush::EachAppend, "sync");
        assert_eq!(flush(Durability::Fast), Flush::EachAppend, "fast");
        let period = Period::from_millis(40).unwrap();
        assert_eq!(
            flush(Durability::Interval(period)),
            Flush::Every(Duration::from_millis(40)),
            "interval"
        );
        assert_eq!(
            flush(Durability::Leader(period)),
            Flush::Leader(Duration::from_millis(40)),
            "leader"
        );
    }

    #[test]
    fn a_move_goes_to_a_medium_or_into_a_namespace() {
        let logs = "logs".parse().unwrap();
        let old = Span::new("2025", End::Before(b"2026".to_vec())).unwrap();
        assert_eq!(
            Asked::parse(&["logs", "2025..2026", "to", "pages"]),
            Some(Asked::new(
                logs,
                old.clone(),
                Destination::Medium(Medium::Pages)
            )),
            "to"
        );
        assert_eq!(
            Asked::parse(&["logs", "2025..2026", "into", "pages"]),
            Some(Asked::new(
                "logs".parse().unwrap(),
                old,
                Destination::Namespace("pages".parse().unwrap())
            )),
            "into a namespace that happens to be called so"
        );
        assert_eq!(
            Asked::parse(&["logs", "a..", "to", "disk"]),
            None,
            "no such medium"
        );
        assert_eq!(
            Asked::parse(&["logs", "a..", "onto", "pages"]),
            None,
            "to or into"
        );
        assert_eq!(Asked::parse(&["logs", "a..", "to"]), None, "where");
        assert_eq!(
            Asked::parse(&["logs", "a..", "to", "pages", "now"]),
            None,
            "one medium"
        );
        let flow = Flow::new("archive".parse().unwrap()).after(After::Evict);
        assert_eq!(
            Asked::parse(&["logs", "a..", "flush", "archive", "evict"]),
            Some(Asked::new(
                "logs".parse().unwrap(),
                Span::new("a", End::Unbounded).unwrap(),
                Destination::Flush(flow)
            )),
            "flushed"
        );
        assert_eq!(
            Asked::parse(&["logs", "a..", "flush", "archive", "never"]),
            None,
            "as a flow says"
        );
    }

    #[test]
    fn region_commands_parse() {
        assert_eq!(
            Region::parse(&["operator"]),
            Some(Region::Operator(None)),
            "self"
        );
        assert_eq!(Region::parse(&["operator", "nonsense"]), None, "a key");
        assert_eq!(Region::parse(&["moves"]), Some(Region::Moves), "moves");
        assert_eq!(Region::parse(&["moves", "all"]), None, "nothing after");
        assert!(
            matches!(
                Region::parse(&["move", "logs", "a..", "to", "pages"]),
                Some(Region::Move(_))
            ),
            "move"
        );
    }
}
