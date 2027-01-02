//! Spaces made from the console: the meta shard records the space
//! and its first shard, and the nodes where the shard fits best start
//! it.
//!
//! A Byzantine fault tolerant space is made by its committee's
//! charter instead, which the node records in the meta shard with
//! [`charter`].
//!
//! The meta shard records how durably each space's replicas keep its
//! writes; every node reads that from its own replica of the meta shard
//! now and then and has each replica it holds sync its log so, with
//! [`keep`]. The meta shard itself syncs each write, whatever it records.
//! So it reads where the operator's moves keep each space's keys, in
//! memory or in pages, and moves each replica's keys there a step at a
//! time, with [`Placing`].
//!
//! The meta shard takes the space's id and its first shard's id in
//! one transaction, which also records the shard on its voters, so that
//! clients route to it at once. The first of them then seeds its own
//! replica of the shard with that membership; it campaigns, and the other
//! voters receive the shard from it as it leads.
//!
//! The region's operator, whose node signs with its caller key, moves
//! spans of a crash fault tolerant space's keys from the console, a
//! [`Region`] command:
//!
//! ```text
//! operator [<key>]                       hand the region to <key>, or to this node's caller key;
//!                                        the first claims it with its own signature
//! move <space> <start>..[<end>] to memory|pages
//!                                        keep the span's keys in that medium
//! move <space> <start>..[<end>] into <space>
//!                                        move the span's keys into a bft space
//! move <space> <start>..[<end>] flush <space> [whole] [carry|evict] [every <ms>|above <bytes>]
//!                                        write the span's keys into another cft space,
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
//! into a space
//! the node then carries out at once, as a client signing with its caller
//! key: it locks the span, imports it into the space's shard, which
//! takes it only where the shard's terms feed the operator from the
//! space, and clears it where it came from once the import is
//! sealed. It records in the meta shard how far the move got, moved or
//! stopped; a move stopped is ordered again to try again. A flush runs
//! in rounds, now and then as its cadence says, on the node that leads
//! the shard where its span starts, or when asked with `flush`; see
//! [`Flushes`].

use crate::chores::levels;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use oleaph_allowance::{Allowance, Share, Shares, Shed, Standing};
use oleaph_bft::Landing;
use oleaph_client::{Carriage, Client, Round, Signer, Unflushed};
use oleaph_consensus::Replicated as _;
use oleaph_crypto::{SigningKey, VerifyingKey};
use oleaph_graph::Swap;
use oleaph_meta::{
    Advance, Advanced, Assurance, Cadence, Chartered, Created, Creation, Destination, Durability,
    Flow, Flushing, Meta, MetaError, Moves, Noted, Operating, Ordered, Registry, Space, SpaceName,
    Stage, Unhanded, Unordered,
};
use oleaph_net::{BftReplica, Founding, Inbox, Quic, Replica, Store, Wall};
use oleaph_objects::{Following, Refused};
use oleaph_raft::{Flush, NodeId, Peer, Protection};
use oleaph_shard::{Shard, ShardId, ShardMap, ShardStateOn, SpaceId};
use oleaph_storage::{Footprint, InMemory, Restrata, Room, Span, Spans, Version};
use parking_lot::Mutex;

use oleaph_join::Anchors;

use crate::chores::balance::homes::{self, Unchanged};
use crate::chores::balance::pace::Pace;

/// Why a space was not made, or not started.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Uncreated {
    /// The node holds no replica of the meta shard to find its leader by.
    #[error("this node holds no replica of the meta shard")]
    NoMeta,
    /// A Byzantine fault tolerant space is made by its committee's
    /// charter, not from the console.
    #[error("a bft space is made by its committee's charter: `space <id> <name>`")]
    Chartered,
    /// A space of that name is there already: this one.
    #[error("there is a space of that name already: {0}")]
    Taken(Space),
    /// The ids a charter names were handed out already.
    #[error("the charter's space or shard id is taken")]
    Spent,
    /// The meta shard did not record the space.
    #[error(transparent)]
    Meta(#[from] MetaError),
    /// The meta shard recorded the space, but its first shard did not
    /// start yet: the leader of the meta shard has it started.
    #[error("{shard} is recorded, but did not start yet: {error}")]
    Unstarted {
        /// The shard.
        shard: Shard,
        /// Why.
        error: Box<Unchanged>,
    },
}

/// Makes a space called `name`, kept as `assurance` says, and starts
/// its first shard on the nodes where it fits best ([`homes::founders`]).
/// Returns that shard.
///
/// # Errors
///
/// As [`Uncreated`] says.
pub async fn create(
    inbox: &Inbox,
    ask: &Quic,
    name: &SpaceName,
    assurance: Assurance,
) -> Result<Shard, Uncreated> {
    if assurance != Assurance::Cft {
        return Err(Uncreated::Chartered);
    }
    let replica = inbox.replica(ShardId::META).ok_or(Uncreated::NoMeta)?;
    let meta = Meta::new(&replica, ask);
    let registry = meta.registry().await?;
    let voters = homes::founders(&replica, &registry, ask).await;
    let replicas: BTreeSet<NodeId> = voters.keys().copied().collect();
    // The shard's seed is the first entry of its log.
    let creation = Creation::new(name.clone(), replicas, 0);
    let shard = made(meta.create(creation).await?)?;
    let founding = Founding::new(shard.clone(), voters, levels::course(&registry, &replica));
    homes::found((inbox, ask), founding)
        .await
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

/// Starts the shards that `registry` records of `space` and this node
/// does not hold.
///
/// [`create`] recorded them just before the node stopped. Only for a node
/// that votes alone, as no other may have started them then.
///
/// # Errors
///
/// As [`Uncreated`] says.
pub fn found_again(inbox: &Inbox, registry: &Registry, space: SpaceId) -> Result<(), Uncreated> {
    let meta = inbox.replica(ShardId::META).ok_or(Uncreated::NoMeta)?;
    let course = levels::course(registry, &meta);
    let map = registry.map(space);
    for shard in map.iter().flat_map(ShardMap::iter) {
        if inbox.replica(shard.id()).is_none() {
            let founded = inbox.found_shard(shard.clone(), voters(&meta), course);
            founded.map_err(|error| Uncreated::Unstarted {
                shard: shard.clone(),
                error: Box::new(error.into()),
            })?;
        }
    }
    Ok(())
}

/// Has the keys of the space so called be kept in pages, through `meta`,
/// signed by `caller`, who claims the region if nobody has.
///
/// # Errors
///
/// When the meta shard did not record it: why.
pub(crate) async fn keep_in_pages(
    meta: &Meta<'_, Replica, Quic>,
    caller: &SigningKey,
    space: &SpaceName,
) -> Result<(), String> {
    let moves = meta.moves().await.map_err(|error| error.to_string())?;
    if moves.paged(space) == Spans::from(Span::FULL) {
        return Ok(());
    }
    if !moves.operated() {
        let _claimed = operate(meta, caller, None).await?;
    }
    let to = Destination::Medium(oleaph_meta::Medium::Pages);
    let asked = Asked::new(space.clone(), Span::FULL, to);
    order(meta, caller, asked).await.map(drop)
}

/// Records the space `chartered` names in the meta shard, through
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

/// The shard of a space the meta shard made, or why it made none.
fn made(created: Created) -> Result<Shard, Uncreated> {
    match created {
        Created::Founded(shard) => Ok(shard),
        Created::Taken(space) => Err(Uncreated::Taken(space)),
        Created::Spent => Err(Uncreated::Spent),
        other => Err(MetaError::Remote(format!("unexpected {other:?}")).into()),
    }
}

/// The id of the space called `name`, as the meta shard records it,
/// asked through this node's replica of the meta shard and `ask`. The
/// default space needs no asking.
///
/// # Errors
///
/// [`Unnamed::NoMeta`] when the node holds no replica of the meta shard,
/// [`Unnamed::Meta`] when the registry cannot be read, and
/// [`Unnamed::Unknown`] when there is no such space.
pub async fn resolve(store: &Store, ask: &Quic, name: &SpaceName) -> Result<SpaceId, Unnamed> {
    if *name == SpaceName::default_name() {
        return Ok(SpaceId::DEFAULT);
    }
    let meta = store
        .inbox()
        .replica(ShardId::META)
        .ok_or(Unnamed::NoMeta)?;
    let registry = Meta::new(&meta, ask).registry().await?;
    registry
        .space(name)
        .map(Space::id)
        .ok_or_else(|| Unnamed::Unknown(name.clone()))
}

/// Why a space's name did not resolve.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unnamed {
    /// The node holds no replica of the meta shard to ask.
    #[error("this node holds no replica of the meta shard")]
    NoMeta,
    /// The registry could not be read.
    #[error(transparent)]
    Meta(#[from] MetaError),
    /// There is no space of that name.
    #[error("there is no space {0}")]
    Unknown(SpaceName),
}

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
/// space's durability and protection say.
///
/// The records are those this node's replica of the meta shard last
/// applied; the meta shard's own replica always syncs each write and
/// checksums its log. A replica that holds no state yet does not
/// know its space, and is kept on a later call.
///
/// # Errors
///
/// [`Unkept`]; the replicas before a failing one are kept.
pub fn keep(store: &Store) -> Result<(), Unkept> {
    let meta = store.inbox().replica(ShardId::META).ok_or(Unkept::NoMeta)?;
    let registry = meta.read_local(|state| Registry::read(state.kv()))?;
    meta.protect(Protection::Checksum);
    for replica in held(store) {
        let space = replica.read_local(|state| state.shard().space());
        replica.set_flush(flush(registry.durability(space)));
        replica.protect(registry.protection(space));
    }
    Ok(())
}

/// The replicas `store` holds that hold state, of every shard but the meta
/// shard: those a space's records apply to. The meta shard's own
/// replica always syncs each write and keeps its keys in memory, whatever
/// the default space's records say.
fn held(store: &Store) -> impl Iterator<Item = Arc<Replica>> {
    store
        .replicas()
        .into_iter()
        .filter(|replica| replica.shard_id() != ShardId::META && replica.is_initialized())
}

/// Rounds of moving the keys of the replicas a node holds between memory and
/// pages on disk, each off the node's loop.
///
/// The operator says which spans of a space lie in pages alone. Of all other
/// keys, memory holds as many as the node's [`Allowance`] lets it, together
/// with the ledgers of its BFT shards. Past that, the shard that holds the
/// most lets go of the keys that were not read or written of late, one by one,
/// until all have room again. Its pages keep every key.
///
/// The graph of each shard has a share of its own beside that of its keys:
/// of the one that holds the most, pages that were not looked at of late go
/// to a file, and come back once they are.
#[derive(Debug)]
pub struct Placing {
    allowance: Allowance,
    orders: Orders,
    /// Where each replica stands, which a round takes along.
    places: Arc<Mutex<BTreeMap<ShardId, Place>>>,
    graphs: Arc<Mutex<Shares<ShardId>>>,
    /// Where the pages of graphs go.
    swap: Arc<Swap>,
    round: Option<tokio::task::JoinHandle<()>>,
}

impl Placing {
    /// How often a round comes: often, for the keys written meanwhile take
    /// memory past what they may.
    pub const EVERY: Duration = Duration::from_secs(1);

    /// Rounds that keep as many keys in memory as `allowance` allows them,
    /// with all others that have a share of it, and what pages of their
    /// graphs find no room in a file of its own in `dir`.
    ///
    /// # Errors
    ///
    /// When the file cannot be made.
    pub fn within(allowance: Allowance, dir: &Path) -> io::Result<Self> {
        Ok(Self {
            graphs: Arc::new(Mutex::new(Shares::of(allowance.clone()))),
            swap: Arc::new(Swap::new(dir)?),
            allowance,
            orders: Orders::default(),
            places: Arc::default(),
            round: None,
        })
    }

    /// Starts the next round, unless the last one goes on: it reads where
    /// the keys go, and moves them there a step at a time. Then it lets pages
    /// go of the graphs of those replicas and of `bft`, those of its BFT
    /// shards.
    /// What a round leaves where it was moves in the next.
    pub fn next(&mut self, store: &Store, bft: BTreeMap<ShardId, Arc<BftReplica>>) {
        let goes_on = |round: &tokio::task::JoinHandle<()>| !round.is_finished();
        if self.round.as_ref().is_some_and(goes_on) {
            return;
        }
        if self.orders.follow(store).is_err() {
            return;
        }
        let replicas: Vec<(Arc<Replica>, Spans)> = held(store)
            .map(|replica| {
                let space = replica.read_local(|state| state.shard().space());
                let paged = self.orders.paged(space);
                (replica, paged)
            })
            .collect();
        let (allowance, places) = (self.allowance.clone(), Arc::clone(&self.places));
        let (graphs, swap) = (Arc::clone(&self.graphs), Arc::clone(&self.swap));
        self.round = Some(tokio::task::spawn_blocking(move || {
            let mut places = places.lock();
            let held = replicas.iter().map(|(replica, _)| replica.shard_id());
            forget_all_but(&mut places, &held.collect());
            for (replica, paged) in &replicas {
                let place = places
                    .entry(replica.shard_id())
                    .or_insert_with(|| Place::new(allowance.share()));
                // One whose keys cannot be moved keeps them where they are.
                drop(place.round((replica, paged), allowance.spare()));
            }
            drop(places);
            let bft = bft.into_iter().map(|(shard, of)| (shard, Graph::Bft(of)));
            let cft = replicas.into_iter();
            let cft = cft.map(|(of, _)| (of.shard_id(), Graph::Cft(of)));
            let all = bft
                .chain(cft)
                .map(|(shard, graph)| (shard, Swapped { graph, swap: &swap }));
            let all: BTreeMap<_, _> = all.collect();
            graphs.lock().round(&all);
        }));
    }
}

/// Forgets the places of replicas that are gone, and with each its share.
fn forget_all_but(places: &mut BTreeMap<ShardId, Place>, held: &BTreeSet<ShardId>) {
    places.retain(|shard, _| held.contains(shard));
}

/// The spans of each space whose keys the operator wants in pages, as this
/// node's replica of the meta shard last applied its moves.
#[derive(Debug, Default)]
struct Orders {
    /// The version of the meta shard they were read at.
    at: Option<Version>,
    paged: BTreeMap<SpaceId, Spans>,
}

impl Orders {
    /// Reads them again, if the meta shard changed.
    ///
    /// # Errors
    ///
    /// [`Unkept::NoMeta`] and [`Unkept::Unread`].
    fn follow(&mut self, store: &Store) -> Result<(), Unkept> {
        let meta = store.inbox().replica(ShardId::META).ok_or(Unkept::NoMeta)?;
        meta.read_local(|state| {
            let kv = state.kv();
            if self.at == Some(kv.version()) {
                return Ok(());
            }
            let (registry, moves) = (Registry::read(kv)?, Moves::read(kv)?);
            let spaces = registry.spaces();
            self.paged = spaces
                .map(|(name, space)| (space.id(), moves.paged(name)))
                .collect();
            self.at = Some(kv.version());
            Ok(())
        })
    }

    fn paged(&self, space: SpaceId) -> Spans {
        self.paged.get(&space).cloned().unwrap_or_default()
    }
}

/// The most steps a round takes with one replica: what bounds it even if a
/// replica never settled. What is left goes on in the next.
const MOST_STEPS: usize = 1 << 16;

/// One replica among those that share the node's memory.
#[derive(Debug)]
struct Place {
    share: Share,
    room: Room,
}

impl Place {
    const fn new(share: Share) -> Self {
        Self {
            share,
            room: Room::All,
        }
    }

    /// Moves the keys of `replica` a step at a time, until those of `paged`
    /// lie in pages alone and memory holds as many of the others as it has
    /// room for, of the `limit` bytes that all replicas may take. Those that
    /// return to memory are read while entries apply. Otherwise entries
    /// apply between steps, and get most of the time while there are some
    /// ([`Pace`]). It blocks while it moves them.
    ///
    /// # Errors
    ///
    /// When the replica's pages cannot be made or its keys read or kept.
    fn round(
        &mut self,
        (replica, paged): (&Replica, &Spans),
        spare: u64,
    ) -> Result<(), oleaph_raft::Error> {
        let holds = replica.read_local(|state| {
            let all = state.kv().footprint().map_err(oleaph_raft::Error::Medium)?;
            Ok::<_, oleaph_raft::Error>(Holds {
                memory: state.in_memory(),
                all: all.bytes(),
            })
        })?;
        let standing = self.share.note(holds.memory.total());
        self.room = holds.room(standing, (self.room, spare));
        for _ in 0..MOST_STEPS {
            if replica.bring_back(paged, self.room)? != Restrata::Going {
                break;
            }
        }
        let applied = || replica.read_local(|state| state.kv().version());
        let mut pace = Pace::new(applied());
        for _ in 0..MOST_STEPS {
            let since = Instant::now();
            if replica.restrata(paged, self.room)? != Restrata::Going {
                break;
            }
            thread::sleep(pace.after(since.elapsed(), applied()));
        }
        let memory = replica.read_local(ShardStateOn::in_memory);
        let _standing = self.share.note(memory.total());
        Ok(())
    }
}

/// The graph of the shard of a replica.
#[derive(Debug)]
enum Graph {
    Cft(Arc<Replica>),
    Bft(Arc<BftReplica>),
}

/// A graph whose pages go to a file.
#[derive(Debug)]
struct Swapped<'s> {
    graph: Graph,
    swap: &'s Arc<Swap>,
}

impl Shed for Swapped<'_> {
    type Error = oleaph_raft::Error;

    fn in_memory(&self) -> u64 {
        match &self.graph {
            Graph::Cft(replica) => replica.read_local(ShardStateOn::graph_in_memory),
            Graph::Bft(replica) => replica.graph_in_memory(),
        }
    }

    fn shed(&self, room: u64) -> Result<(), oleaph_raft::Error> {
        let Self { graph, swap } = self;
        match graph {
            Graph::Cft(replica) => replica.shed_graph(swap, room),
            Graph::Bft(replica) => Ok(replica.shed_graph(swap, room)?),
        }
    }
}

/// How many bytes a replica holds.
#[derive(Debug, Clone, Copy)]
struct Holds {
    /// In memory.
    memory: InMemory,
    /// Of keys, wherever they lie.
    all: u64,
}

impl Holds {
    /// How much memory it may take from now on where they had `before`, as
    /// they are `standing`, and `spare` bytes are to be left.
    ///
    /// Between letting keys go and taking all back lies an eighth of the
    /// limit, so that a shard does not go to and fro.
    const fn room(self, standing: Standing, (before, spare): (Room, u64)) -> Room {
        match standing {
            Standing::Within(left) => {
                let left = left.saturating_sub(spare);
                let away = self.all.saturating_sub(self.memory.keys());
                if away == 0 || away.saturating_add(spare) <= left {
                    return Room::All;
                }
                // Others may take what is left at the same time.
                Room::Bytes(self.memory.total().saturating_add(left >> 1))
            }
            Standing::Owes(over) => Room::Bytes(
                self.memory
                    .total()
                    .saturating_sub(over.saturating_add(spare)),
            ),
            Standing::Beyond | _ => before,
        }
    }
}

/// Why a round of a flush did not run, or was not recorded.
#[derive(Debug, thiserror::Error)]
enum Unran {
    /// The client does not know a space the flush names.
    #[error("there is no space {0}")]
    Unknown(SpaceName),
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
    let id = |name: &SpaceName| {
        client
            .space(name)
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
/// every [`KEPT_EVERY`](crate::chores::KEPT_EVERY): one that runs every so often is due once that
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
/// on its own, with the shard of its space where its span starts, if
/// the registry names its space.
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
                    .space(name)
                    .and_then(|space| registry.map(space.id()))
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
    /// Moves a span of a space's keys, signed by this node's caller.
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
    /// caller key, and says what came of it. A move into a space is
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
                    Destination::Space(name) => Some(name.clone()),
                    Destination::Medium(_) | _ => None,
                };
                let (space, span) = (asked.space.clone(), asked.span.clone());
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
                        carry(&client, (&space, &into), span).await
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

/// What `move` is asked to do: the keys of a span of a space, and
/// where they go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    space: SpaceName,
    span: Span,
    to: Destination,
}

impl Asked {
    /// The keys of `span` in the space so called, to `to`.
    #[must_use]
    pub const fn new(space: SpaceName, span: Span, to: Destination) -> Self {
        Self { space, span, to }
    }

    /// Reads `<space> <start>..[<end>] to <medium>`, `... into
    /// <space>` or `... flush <flow>`.
    fn parse(words: &[&str]) -> Option<Self> {
        let [space, span, how, rest @ ..] = words else {
            return None;
        };
        let to = match (*how, rest) {
            ("to", [to]) => Destination::Medium(to.parse().ok()?),
            ("into", [to]) => Destination::Space(to.parse().ok()?),
            ("flush", flow) => Destination::Flush(Flow::parse(flow)?),
            _ => return None,
        };
        Some(Self::new(space.parse().ok()?, crate::args::span(span)?, to))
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
        Ok(moves) => moves.order(asked.space, asked.span, asked.to, caller),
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
        Ok(Ordered::Unknown(name)) => format!("error: there is no space {name}"),
        Ok(Ordered::Unmovable(space)) => {
            format!("error: {space} is not crash fault tolerant: its committee keeps its keys")
        }
        Ok(Ordered::Unfit(space)) => {
            format!("error: {space} is not byzantine fault tolerant: moves go into a bft one")
        }
        Ok(Ordered::Untrusting(space)) => {
            format!("error: {space} is not crash fault tolerant: flushes go into a cft one")
        }
        Ok(Ordered::Looped) => "error: a flush writes into another space".to_owned(),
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

/// Carries the keys of `span` from the space `from` into the one
/// `into` through `client`, which signs as the operator.
async fn carry(
    client: &Client<Quic, Wall>,
    (from, into): (&SpaceName, &SpaceName),
    span: Span,
) -> Carrying {
    if !client.learn().await {
        return Carrying::Stopped("no node told where the shards are".to_owned());
    }
    let (Some(source), Some(target)) = (client.space(from), client.space(into)) else {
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
    use std::collections::{BTreeMap, BTreeSet};
    use std::num::NonZeroU64;
    use std::time::Duration;

    use oleaph_allowance::Allowance;
    use oleaph_allowance::Standing::{Beyond, Owes, Within};
    use oleaph_consensus::Replicated as _;
    use oleaph_graph::{Change, Vgp};
    use oleaph_meta::{After, Cadence, Destination, Durability, Flow, Medium, Period};
    use oleaph_raft::Flush;
    use oleaph_shard::{ShardId, ShardStateOn};
    use oleaph_storage::{Command, End, Footprint, InMemory, Room, Span};

    use super::{Asked, Holds, Place, Placing, Region, flush, forget_all_but, insisted, ripe};
    use crate::chores::install::discard::tests::{founded, leading};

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
    fn a_shard_that_left_the_node_gives_its_share_back() {
        let allowance = Allowance::new(100);
        let place = |bytes| {
            let place = Place::new(allowance.share());
            let _standing = place.share.note(bytes);
            place
        };
        let (stays, leaves) = (ShardId::FIRST, ShardId::META);
        let mut places = BTreeMap::from([(stays, place(40)), (leaves, place(60))]);
        forget_all_but(&mut places, &BTreeSet::from([stays]));
        assert!(places.keys().eq([&stays]), "{places:?}");
        assert_eq!(places[&stays].share.note(40), Within(60), "all the rest");
    }

    #[tokio::test]
    async fn graphs_past_what_a_node_may_hold_leave_memory() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _server) = founded(dir.path());
        let replica = leading(&store, ShardId::FIRST).await;
        let add = Change::AddNode {
            vgp: Vgp::new(1),
            labels: Vec::new(),
        };
        let _added = replica.propose(Command::Graph(add)).await.unwrap();
        let in_memory = || replica.read_local(ShardStateOn::graph_in_memory);
        let before = in_memory();
        let mut placing = Placing::within(Allowance::new(1), dir.path()).unwrap();
        // What was looked at stays once.
        for _ in 0..2 {
            placing.next(&store, BTreeMap::new());
            placing.round.take().unwrap().await.unwrap();
        }
        let after = in_memory();
        assert!(after < before, "{after} of {before}");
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
    fn a_move_goes_to_a_medium_or_into_a_space() {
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
                Destination::Space("pages".parse().unwrap())
            )),
            "into a space that happens to be called so"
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

    //= docs/cluster.md#memory
    //# or all together once there is room for all.
    #[test]
    fn keys_leave_memory_until_there_is_some_to_spare_and_come_back_once_all_fit() {
        let holds = |keys, all| Holds {
            memory: InMemory::new(keys, 0),
            all,
        };
        let room = |held: Holds, standing| held.room(standing, (Room::Bytes(7), 100));
        assert_eq!(room(holds(900, 900), Within(700)), Room::All, "all in it");
        assert_eq!(room(holds(900, 900), Within(0)), Room::All, "still");
        assert_eq!(
            room(holds(900, 900), Owes(50)),
            Room::Bytes(750),
            "a sixteenth more than it owes"
        );
        assert_eq!(
            room(holds(60, 900), Owes(50)),
            Room::Bytes(0),
            "at most all"
        );
        assert_eq!(room(holds(900, 900), Beyond), Room::Bytes(7), "as before");
        assert_eq!(
            room(holds(700, 1000), Within(499)),
            Room::Bytes(899),
            "half of what is left"
        );
        assert_eq!(room(holds(700, 1000), Within(500)), Room::All, "all fit");
        assert_eq!(room(holds(700, 1000), Within(90)), Room::Bytes(700));
        let read = Holds {
            memory: InMemory::new(700, 100),
            all: 1000,
        };
        assert_eq!(room(read, Within(499)), Room::Bytes(999), "pages as well");
        assert_eq!(room(read, Owes(50)), Room::Bytes(650), "of all it takes");
        assert_eq!(room(read, Within(500)), Room::All, "the keys alone return");
    }
}
