//! How the chunks a node keeps follow the replicas of their shards. A
//! chunk lies outside its shard's history, so nothing brings it to a new
//! replica but this: each node looks, now and then, at which chunks the
//! catalog of a namespace names and who holds the shards of the objects
//! they are of, and then
//!
//! - sweeps the chunks that nothing names ([`Depot::sweep`]),
//! - pulls those it is to keep and lacks, as its replica is new, or missed
//!   the put, or its disk lost them,
//! - and lets go of those whose shards other nodes hold now, once every
//!   one of these said that it has the chunk, or took it.
//!
//! What the node knows of who holds a shard may be old. Two nodes that
//! each take the other for the holder do not both let go, as one that says
//! that it has a chunk keeps it as one held then: `specs/mend/mend.qnt`
//! checks that a named chunk outlasts what they do.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::Arc;
use std::time::SystemTime;

use futures_util::StreamExt as _;
use futures_util::stream;
use oleaph_client::{ChunkName, Direct, Error, Shards};
use oleaph_consensus::NodeId;
use oleaph_shard::{NamespaceId, ShardId};

use super::depot::Depot;
use super::marking::{GRACE, Marking};
use crate::catalog::{Catalog, Refused};
use crate::store::keys::Keys;

/// How many chunks are pulled, or let go of, at once.
const AT_ONCE: usize = 4;

/// Why a namespace's chunks were not mended.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unmended {
    /// The catalog was not read whole.
    #[error("the catalog was not read: {0}")]
    Unread(#[from] Refused),
    /// The depot was not read or swept.
    #[error("the chunks kept were not read: {0}")]
    Depot(#[from] io::Error),
}

/// What mending a namespace's chunks came to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Mended {
    swept: u64,
    pulled: u64,
    lacking: u64,
    left: u64,
    staying: u64,
}

impl Mended {
    /// The files swept: chunks nothing names.
    #[must_use]
    pub const fn swept(&self) -> u64 {
        self.swept
    }

    /// The chunks it lacked and has now.
    #[must_use]
    pub const fn pulled(&self) -> u64 {
        self.pulled
    }

    /// The chunks it still lacks: no node it reached has them.
    #[must_use]
    pub const fn lacking(&self) -> u64 {
        self.lacking
    }

    /// The chunks it let go of, which the holders of their shards have.
    #[must_use]
    pub const fn left(&self) -> u64 {
        self.left
    }

    /// The chunks it is not to keep and still does: a holder of their
    /// shards did not say that it has them.
    #[must_use]
    pub const fn staying(&self) -> u64 {
        self.staying
    }

    /// Whether nothing is left to do.
    #[must_use]
    pub const fn is_whole(&self) -> bool {
        self.lacking == 0 && self.staying == 0
    }
}

/// Where the chunks named so belong, as far as a node knows.
#[derive(Debug)]
enum Place {
    /// On this node, which holds the shard of an object at this key.
    Here(Arc<[u8]>),
    /// On other nodes: a key in each shard they are to follow.
    Away(Vec<Arc<[u8]>>),
    /// No one knows who holds one of the shards.
    Unknown,
}

/// The mending of the chunks in a node's depot.
#[derive(Debug)]
pub struct Mending<'a, S> {
    shards: &'a S,
    depot: &'a Arc<Depot>,
    me: NodeId,
}

impl<'a, S: Shards> Mending<'a, S> {
    /// The mending of the chunks in `depot`, of the node `me`, which
    /// reaches the others through `shards`.
    #[must_use]
    pub const fn new(shards: &'a S, depot: &'a Arc<Depot>, me: NodeId) -> Self {
        Self { shards, depot, me }
    }

    /// Mends the chunks of `namespace` at `now`: sweeps, pulls and lets
    /// go, as the module says.
    ///
    /// # Errors
    ///
    /// [`Unmended`], when nothing was pulled or let go of. A chunk that
    /// could not be is counted instead.
    pub async fn mend(&self, namespace: NamespaceId, now: SystemTime) -> Result<Mended, Unmended> {
        let catalog = Catalog::new(Keys::of(self.shards, namespace));
        let marks = Arc::new(Marking::of(&catalog).mark(now).await?);
        let before = now.checked_sub(GRACE).unwrap_or(SystemTime::UNIX_EPOCH);
        let (swept, kept) = {
            let (depot, marks) = (Arc::clone(self.depot), Arc::clone(&marks));
            blocking(move || {
                let swept = depot.sweep(namespace, &marks, before)?;
                Ok((swept, depot.names(namespace)?))
            })
            .await?
        };
        let kept: BTreeSet<ChunkName> = kept.into_iter().collect();
        let mut holding = BTreeMap::new();
        let (mut lacked, mut leaving) = (Vec::new(), Vec::new());
        for (name, _) in marks.iter() {
            match self.place(namespace, marks.at(name), &mut holding) {
                Place::Here(key) if !kept.contains(&name) => lacked.push((name, key)),
                Place::Away(keys) if kept.contains(&name) => leaving.push((name, keys)),
                Place::Here(_) | Place::Away(_) | Place::Unknown => {}
            }
        }
        let pulls = lacked
            .into_iter()
            .map(|(name, key)| self.pull(namespace, key, name));
        let (pulled, lacking) = counted(pulls).await;
        let leaves = leaving
            .into_iter()
            .map(|(name, keys)| self.leave(namespace, keys, name));
        let (left, staying) = counted(leaves).await;
        Ok(Mended {
            swept,
            pulled,
            lacking,
            left,
            staying,
        })
    }

    /// Where a chunk of the objects of `namespace` at `keys` belongs, with
    /// who holds each shard noted in `holding`.
    fn place<'k>(
        &self,
        namespace: NamespaceId,
        keys: impl Iterator<Item = &'k Arc<[u8]>>,
        holding: &mut BTreeMap<ShardId, Option<BTreeSet<NodeId>>>,
    ) -> Place {
        let mut shards = BTreeMap::new();
        let mut unknown = None;
        for key in keys {
            let holders = self.shards.locate(namespace, key).and_then(|shard| {
                let _first = shards.entry(shard).or_insert(key);
                holding
                    .entry(shard)
                    .or_insert_with(|| self.shards.holders(shard))
                    .as_ref()
                    .filter(|holders| !holders.is_empty())
            });
            match holders {
                Some(holders) if holders.contains(&self.me) => return Place::Here(Arc::clone(key)),
                Some(_) => {}
                None => unknown = Some(Place::Unknown),
            }
        }
        unknown.unwrap_or_else(|| Place::Away(shards.into_values().cloned().collect()))
    }

    /// Pulls the chunk of `namespace` named `name`, of the object at `key`,
    /// from a node that has it.
    async fn pull(
        &self,
        namespace: NamespaceId,
        key: Arc<[u8]>,
        name: ChunkName,
    ) -> Result<Done, Failed> {
        let direct = Direct::new(self.shards);
        let Some(chunk) = direct.chunk(namespace, &key, name).await? else {
            return Ok(Done::Not);
        };
        let depot = Arc::clone(self.depot);
        blocking(move || depot.hold(namespace, &chunk)).await?;
        Ok(Done::Did)
    }

    /// Lets go of the chunk of `namespace` named `name` once every holder
    /// of the shards of the objects at `keys` has it, unless it is held in
    /// the meantime.
    async fn leave(
        &self,
        namespace: NamespaceId,
        keys: Vec<Arc<[u8]>>,
        name: ChunkName,
    ) -> Result<Done, Failed> {
        let direct = Direct::new(self.shards);
        let Some(leaving) = self.depot.leave(namespace, name)? else {
            return Ok(Done::Did);
        };
        for key in keys {
            let lacking = direct.lacking(namespace, &key, name).await?;
            if lacking.is_empty() {
                continue;
            }
            let depot = Arc::clone(self.depot);
            let Some(chunk) = blocking(move || depot.chunk(namespace, name)).await? else {
                return Ok(Done::Not);
            };
            direct.hand(&lacking, &chunk).await?;
        }
        Ok(if leaving.go()? { Done::Did } else { Done::Not })
    }
}

/// Whether a chunk is where it belongs now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Done {
    /// It is.
    Did,
    /// It is not yet.
    Not,
}

/// Why a chunk is not where it belongs yet. It is tried again next time.
#[derive(Debug, thiserror::Error)]
enum Failed {
    #[error(transparent)]
    Unreached(#[from] Error),
    #[error(transparent)]
    Depot(#[from] io::Error),
}

/// Carries `each` out, [`AT_ONCE`] at a time: how many did, and how many
/// did not.
async fn counted(
    each: impl Iterator<Item = impl Future<Output = Result<Done, Failed>>>,
) -> (u64, u64) {
    stream::iter(each)
        .buffer_unordered(AT_ONCE)
        .fold((0_u64, 0_u64), |(did, not), done| async move {
            match done {
                Ok(Done::Did) => (did.saturating_add(1), not),
                Ok(Done::Not) | Err(_) => (did, not.saturating_add(1)),
            }
        })
        .await
}

/// Carries `work`, which reads or writes files, out off the runtime's
/// threads.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(io::Error::other)?
}
