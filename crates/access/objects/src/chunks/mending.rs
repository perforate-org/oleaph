//! How the chunks nodes keep, whole or in pieces, come to lie with those
//! that are to keep them ([`Seats`]). A chunk lies outside its shard's
//! history, so nothing brings it to a new replica, nor a piece to a keeper
//! newly seated, but this: each node looks, now and then, at which chunks
//! the catalog of a namespace names and who is to keep which part of each,
//! and then
//!
//! - sweeps the chunks that nothing names ([`Depot::sweep`]),
//! - pulls the parts it is to keep and lacks, as its replica or seat is
//!   new, or missed the put, or its disk lost them, or was handed the chunk
//!   whole to cut its piece from,
//! - and lets go of the parts it is not to keep, once every node that is to
//!   keep a part of the chunk said that it has its own, or took it.
//!
//! What the node knows of who is to keep a chunk may be old. Two nodes that
//! each take the other for a keeper do not both let go, as one that says
//! that it has its part keeps it as one held then: `specs/mend/mend.qnt`
//! checks that a named chunk outlasts what they do, and
//! `specs/pieces/pieces.qnt` that one in pieces does while the seats
//! change.

use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;
use std::time::SystemTime;

use futures_util::StreamExt as _;
use futures_util::stream;
use oleaph_client::{ChunkName, Direct, Error, Part, Seats, Shards};
use oleaph_consensus::NodeId;
use oleaph_shard::NamespaceId;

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
    unplaced: u64,
}

impl Mended {
    /// The files swept: chunks nothing names.
    #[must_use]
    pub const fn swept(&self) -> u64 {
        self.swept
    }

    /// The parts of chunks it lacked and has now.
    #[must_use]
    pub const fn pulled(&self) -> u64 {
        self.pulled
    }

    /// The parts it still lacks: the nodes it reached do not have enough of
    /// their chunks.
    #[must_use]
    pub const fn lacking(&self) -> u64 {
        self.lacking
    }

    /// The parts it let go of, as those that are to keep their chunks do.
    #[must_use]
    pub const fn left(&self) -> u64 {
        self.left
    }

    /// The parts it is not to keep and still does: one that is to keep a
    /// part of their chunks did not say that it has it.
    #[must_use]
    pub const fn staying(&self) -> u64 {
        self.staying
    }

    /// The chunks of which it does not know who is to keep them.
    #[must_use]
    pub const fn unplaced(&self) -> u64 {
        self.unplaced
    }

    /// Whether nothing is left to do.
    #[must_use]
    pub const fn is_whole(&self) -> bool {
        self.lacking == 0 && self.staying == 0 && self.unplaced == 0
    }
}

/// What a node is to do about a chunk.
#[derive(Debug, Default)]
struct Due {
    /// The parts it is to keep, each with the key of an object that has it
    /// keep them.
    keep: BTreeMap<Part, Arc<[u8]>>,
    /// Who else is to keep the chunk.
    others: Others,
}

/// Who is to keep a chunk, as far as a node knows.
#[derive(Debug)]
enum Others {
    /// Those that are to for an object at each of these keys.
    At(Vec<Arc<[u8]>>),
    /// No one knows who is to for one of the objects.
    Unknown,
}

impl Default for Others {
    fn default() -> Self {
        Self::At(Vec::new())
    }
}

impl Due {
    /// Notes that `seats` are to keep the chunk for an object at `key`,
    /// of whom `me` is this node.
    fn note(&mut self, key: &Arc<[u8]>, seats: Option<&Seats>, me: NodeId) {
        if let Some(part) = seats.and_then(|seats| seats.part_of(me)) {
            let _key = self.keep.entry(part).or_insert_with(|| Arc::clone(key));
        }
        match (&mut self.others, seats) {
            (Others::At(keys), Some(_)) => keys.push(Arc::clone(key)),
            (others, None) => *others = Others::Unknown,
            (Others::Unknown, Some(_)) => {}
        }
    }
}

/// A part of a chunk.
type Piece = (ChunkName, Part);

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
        // What an old catalog does not name yet would be swept.
        let catalog = Catalog::new(Keys::current(self.shards, namespace));
        let marks = Arc::new(Marking::of(&catalog).mark(now).await?);
        let before = now.checked_sub(GRACE).unwrap_or(SystemTime::UNIX_EPOCH);
        let (swept, kept) = {
            let (depot, marks) = (Arc::clone(self.depot), Arc::clone(&marks));
            blocking(move || {
                let swept = depot.sweep(namespace, &marks, before)?;
                Ok((swept, depot.kept(namespace)?))
            })
            .await?
        };
        let (mut lacked, mut leaving, mut unplaced) = (Vec::new(), Vec::new(), 0_u64);
        for (name, _) in marks.iter() {
            let due = self.due(namespace, name, marks.at(name));
            let kept = kept.get(&name);
            let is_kept = |part| kept.is_some_and(|kept| kept.contains(part));
            let pulled = due.keep.iter().filter(|(part, _)| !is_kept(part));
            lacked.extend(pulled.map(|(part, key)| ((name, *part), Arc::clone(key))));
            // Nothing goes while no one knows who is to keep it.
            let Others::At(keys) = &due.others else {
                unplaced = unplaced.saturating_add(1);
                continue;
            };
            let gone = kept.into_iter().flatten();
            let gone = gone.filter(|part| !due.keep.contains_key(part));
            leaving.extend(gone.map(|part| ((name, *part), keys.clone())));
        }
        // Each in an order of its own, so that nodes that let go of parts of
        // the same chunks do not all hand them over.
        leaving.sort_by_cached_key(|((name, _), _)| turn(self.me, *name));
        let pulls = lacked
            .into_iter()
            .map(|(piece, key)| self.pull(namespace, key, piece));
        let (pulled, lacking) = counted(pulls).await;
        let leaves = leaving
            .into_iter()
            .map(|(piece, keys)| self.leave(namespace, keys, piece));
        let (left, staying) = counted(leaves).await;
        Ok(Mended {
            swept,
            pulled,
            lacking,
            left,
            staying,
            unplaced,
        })
    }

    /// What this node is to do about the chunk of `namespace` named `name`,
    /// of the objects at `keys`.
    fn due<'k>(
        &self,
        namespace: NamespaceId,
        name: ChunkName,
        keys: impl Iterator<Item = &'k Arc<[u8]>>,
    ) -> Due {
        let direct = Direct::new(self.shards);
        let mut noted = Vec::new();
        let mut due = Due::default();
        for key in keys {
            let seats = direct.seats(namespace, Some(key), name);
            if !noted.contains(&seats) {
                due.note(key, seats.as_ref(), self.me);
                noted.push(seats);
            }
        }
        due
    }

    /// Pulls `part` of the chunk of `namespace` named `name`, of the object
    /// at `key`, from the nodes that have it, or can make it.
    async fn pull(
        &self,
        namespace: NamespaceId,
        key: Arc<[u8]>,
        (name, part): Piece,
    ) -> Result<Done, Failed> {
        let direct = Direct::new(self.shards);
        let kept = Arc::clone(self.depot);
        let own = blocking(move || kept.shares(namespace, name)).await?;
        let pulled = direct.share(namespace, (&key, name), part, own).await?;
        let Some(share) = pulled else {
            return Ok(Done::Not);
        };
        let depot = Arc::clone(self.depot);
        blocking(move || depot.hold(namespace, &share)).await?;
        Ok(Done::Did)
    }

    /// Lets go of `part` of the chunk of `namespace` named `name` once every
    /// node that is to keep a part of it for the objects at `keys` has it,
    /// unless it is held in the meantime. Those that lack theirs are handed
    /// it when this node has all of the chunk, and pull it themselves
    /// otherwise, as the members of a committee always do.
    async fn leave(
        &self,
        namespace: NamespaceId,
        keys: Vec<Arc<[u8]>>,
        (name, part): Piece,
    ) -> Result<Done, Failed> {
        let direct = Direct::new(self.shards);
        let Some(leaving) = self.depot.leave(namespace, name, part)? else {
            return Ok(Done::Did);
        };
        for key in keys {
            let depot = Arc::clone(self.depot);
            let whole = async move {
                // One that cannot be read is as one it does not have.
                let read = blocking(move || depot.chunk(namespace, name)).await;
                read.ok().flatten()
            };
            direct.affirm(namespace, (&key, name), whole).await?;
        }
        Ok(if leaving.go()? { Done::Did } else { Done::Not })
    }
}

/// When the node `me` comes to the chunk named `name` among those it lets go
/// of.
fn turn(me: NodeId, name: ChunkName) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    let _hasher = hasher
        .update(&me.get().to_le_bytes())
        .update(name.as_bytes());
    *hasher.finalize().as_bytes()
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use oleaph_client::ChunkName;
    use oleaph_consensus::NodeId;

    use super::turn;

    #[test]
    fn each_node_comes_to_the_chunks_in_an_order_of_its_own() {
        let turns: BTreeSet<[u8; 32]> = [1, 2]
            .into_iter()
            .flat_map(|node| {
                [b"one", b"two"].map(|bytes| (NodeId::new(node), ChunkName::of(bytes)))
            })
            .map(|(node, name)| turn(node, name))
            .collect();
        assert_eq!(turns.len(), 4);
    }
}
