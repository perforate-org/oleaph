//! The chunks a node keeps beside its replicas' shards, outside their
//! histories.

use std::fmt;
use std::io;

use oleaph_client::{ChunkName, Leaf, Part, Reply, Share, Sharing};
use oleaph_shard::NamespaceId;

/// What keeps the chunks clients hand this node, whole or in pieces, for the
/// shards it holds replicas of, or as a keeper of pieces: by namespace, as a
/// namespace's shards share its chunks.
pub trait Holding: Send + Sync + fmt::Debug {
    /// Whether this node keeps parts of chunks for shards it may hold no
    /// replica of.
    fn offer(&self) -> Offer;

    /// Keeps `share` of a chunk of `namespace` durably, once and for all:
    /// when it returns, a crash does not lose it.
    ///
    /// # Errors
    ///
    /// When it could not.
    fn hold(&self, namespace: NamespaceId, share: &Share) -> io::Result<()>;

    /// `part` of the chunk of `namespace` named `name`, if it keeps it or
    /// can cut it from the whole.
    ///
    /// # Errors
    ///
    /// When it could not read it.
    fn give(
        &self,
        namespace: NamespaceId,
        name: ChunkName,
        part: Part,
    ) -> io::Result<Option<Share>>;

    /// Whatever it keeps of the chunk of `namespace` named `name`.
    ///
    /// # Errors
    ///
    /// When it could not read it.
    fn shares(&self, namespace: NamespaceId, name: ChunkName) -> io::Result<Vec<Share>>;

    /// `name`, if it keeps `part` of the chunk of `namespace` named so, once
    /// it read it whole: from then on it keeps it as one held now.
    ///
    /// # Errors
    ///
    /// When it could not read it.
    fn affirm(
        &self,
        namespace: NamespaceId,
        name: ChunkName,
        part: Part,
    ) -> io::Result<Option<ChunkName>>;
}

/// Whether a node keeps parts of chunks for shards of others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Offer {
    /// It does.
    Room,
    /// It keeps those of the shards it holds replicas of alone.
    NoRoom,
}

/// What shows that this node has `share`, by its leaf `leaf`.
fn shown(share: &Share, leaf: Leaf) -> Reply {
    share.prove(leaf).map_or_else(
        || Reply::Failed("the part of the chunk has no such leaf".to_owned()),
        Reply::Proof,
    )
}

/// What `holding` answers to `sharing` about a chunk of `namespace`.
///
/// # Errors
///
/// When it could not read or write what it keeps.
pub(crate) fn shared(
    holding: &dyn Holding,
    namespace: NamespaceId,
    sharing: Sharing,
) -> io::Result<Reply> {
    Ok(match sharing {
        Sharing::Hold(share) => {
            holding.hold(namespace, &share)?;
            Reply::Held(share.chunk())
        }
        Sharing::Affirm(name, part) => holding
            .affirm(namespace, name, part)?
            .map_or_else(|| Reply::Shares(Vec::new()), Reply::Held),
        Sharing::Give(name, part) => {
            Reply::Shares(holding.give(namespace, name, part)?.into_iter().collect())
        }
        Sharing::Any(name) => Reply::Shares(holding.shares(namespace, name)?),
        Sharing::Prove(name, part, leaf) => {
            let had = holding.give(namespace, name, part)?;
            had.map_or_else(|| Reply::Shares(Vec::new()), |share| shown(&share, leaf))
        }
        _ => Reply::Failed("an ask about a chunk this node does not know".to_owned()),
    })
}
