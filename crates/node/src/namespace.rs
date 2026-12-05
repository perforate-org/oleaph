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
//! stopped; a move stopped is ordered again to try again.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use oleaph_bft::Landing;
use oleaph_client::{Carriage, Client, Signer};
use oleaph_consensus::Replicated as _;
use oleaph_crypto::{SigningKey, VerifyingKey};
use oleaph_meta::{
    Advance, Advanced, Assurance, Chartered, Created, Creation, Destination, Durability, Meta,
    MetaError, Moves, Namespace, NamespaceName, Operating, Ordered, Registry, Stage, Unhanded,
    Unordered,
};
use oleaph_net::{Quic, Replica, Store, Wall};
use oleaph_raft::{Flush, NodeId, Peer};
use oleaph_shard::{NamespaceId, Shard, ShardId};
use oleaph_storage::{Restrata, Span, Spans};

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
    store: &Store,
    ask: &Quic,
    name: &NamespaceName,
    assurance: Assurance,
) -> Result<Shard, Uncreated> {
    if assurance != Assurance::Cft {
        return Err(Uncreated::Chartered);
    }
    let meta = store
        .inbox()
        .replica(ShardId::META)
        .ok_or(Uncreated::NoMeta)?;
    let members = meta.members();
    if !members.votes(store.id()) {
        return Err(Uncreated::NotVoter);
    }
    let voters: BTreeMap<NodeId, Peer> = members
        .peers()
        .filter(|(id, _)| members.votes(*id))
        .map(|(id, peer)| (id, peer.clone()))
        .collect();
    let replicas: BTreeSet<NodeId> = voters.keys().copied().collect();
    // The shard's seed is the first entry of its log.
    let creation = Creation::new(name.clone(), replicas, 0);
    let shard = made(Meta::new(&meta, ask).create(creation).await?)?;
    store
        .found_shard(shard.clone(), voters)
        .await
        .map_err(|error| Uncreated::Unstarted {
            shard: shard.clone(),
            error: Box::new(error),
        })?;
    Ok(shard)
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

/// Has each replica `store` holds sync its log as its namespace's
/// durability says.
///
/// The durabilities are those this node's replica of the meta shard last
/// applied; the meta shard's own replica always syncs each write. A replica that holds no state yet does not
/// know its namespace, and is kept on a later call.
///
/// # Errors
///
/// [`Unkept`]; the replicas before a failing one are kept.
pub fn keep(store: &Store) -> Result<(), Unkept> {
    let meta = store.inbox().replica(ShardId::META).ok_or(Unkept::NoMeta)?;
    let registry = meta.read_local(|state| Registry::read(state.kv()))?;
    for replica in held(store) {
        let namespace = replica.read_local(|state| state.shard().namespace());
        replica.set_flush(flush(registry.durability(namespace)))?;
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

/// How a replica's log syncs to keep writes as durably as `durability`.
const fn flush(durability: Durability) -> Flush {
    match durability {
        Durability::Interval(period) => Flush::Every(period.get()),
        Durability::Sync | _ => Flush::EachAppend,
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
    /// Shows the region's operator and every move.
    Moves,
}

impl Region {
    /// Reads `operator [<key>]`, `move ...` or `moves`.
    pub(crate) fn parse(words: &[&str]) -> Option<Self> {
        match words {
            ["operator"] => Some(Self::Operator(None)),
            ["operator", key] => key.parse().ok().map(Some).map(Self::Operator),
            ["move", rest @ ..] => Asked::parse(rest).map(Self::Move),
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
        (store, quic): (&Store, &Quic),
    ) -> String {
        match self {
            Self::Operator(to) => operate(meta, caller, to).await,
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
                let stage = match crate::transacting(store, quic) {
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

    /// Reads `<namespace> <start>..[<end>] to <medium>` or `... into
    /// <namespace>`.
    fn parse(words: &[&str]) -> Option<Self> {
        let [namespace, span, how, to] = words else {
            return None;
        };
        let to = match *how {
            "to" => Destination::Medium(to.parse().ok()?),
            "into" => Destination::Namespace(to.parse().ok()?),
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
/// `caller`: the operator's key, or the new one's when there is none.
async fn operate(
    meta: &Meta<'_, Replica, Quic>,
    caller: &SigningKey,
    to: Option<VerifyingKey>,
) -> String {
    let handover = match meta.moves().await {
        Ok(moves) => moves.hand_over(to, caller),
        Err(error) => return format!("error: {error}"),
    };
    let Some(handover) = handover else {
        return "error: the region was handed over as often as it can be".to_owned();
    };
    let shown = handover.to_string();
    match meta.operate(handover).await {
        Ok(Operating::Handed) => format!("ok: {shown}"),
        Ok(Operating::Unhanded(Unhanded::Forged)) => {
            "error: only the region's operator hands it over".to_owned()
        }
        Ok(Operating::Unhanded(Unhanded::Stale(recorded))) => {
            format!("error: handover {recorded} is recorded already; try again")
        }
        Ok(other) => format!("error: unexpected {other:?}"),
        Err(error) => format!("error: {error}"),
    }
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
        Ok(other) => format!("error: unexpected {other:?}"),
        Err(error) => format!("error: {error}"),
    })
}

/// What came of carrying a span: the keys moved, landed and stayed too,
/// or did not move, and why.
#[derive(Debug, Clone)]
enum Carrying {
    /// They are where they went, and no longer where they were.
    Moved { landed: u64, cleared: u64 },
    /// They landed where they went, and are still where they were.
    Landed(u64),
    /// They did not move.
    Stopped(String),
}

impl From<Carrying> for Stage {
    fn from(carrying: Carrying) -> Self {
        match carrying {
            Carrying::Moved { landed, cleared } => Self::Moved { landed, cleared },
            Carrying::Landed(at) => Self::Landed(at),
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
    match client
        .carry(&Carriage::new(source, target, span, Landing::Fresh))
        .await
    {
        Ok(carried) => {
            let landed = carried.at().get();
            carried
                .cleared()
                .map_or(Carrying::Landed(landed), |cleared| Carrying::Moved {
                    landed,
                    cleared: cleared.get(),
                })
        }
        Err(uncarried) => Carrying::Stopped(uncarried.to_string()),
    }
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
        Carrying::Moved { .. } | Carrying::Landed(_) => {
            let stage = Stage::from(carrying.clone());
            format!("ok: {shown}, recorded; {stage}{unrecorded}")
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_meta::{Destination, Durability, Medium, Period};
    use oleaph_raft::Flush;
    use oleaph_storage::{End, Span};

    use super::{Asked, Region, flush};

    #[test]
    fn a_durability_is_a_flush() {
        assert_eq!(flush(Durability::Sync), Flush::EachAppend, "sync");
        let period = Period::from_millis(40).unwrap();
        assert_eq!(
            flush(Durability::Interval(period)),
            Flush::Every(Duration::from_millis(40)),
            "interval"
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
