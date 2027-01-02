//! The meta shard: the registry of every other shard, as the placement
//! driver of `TiKV` and the registry of the Internet Computer keep theirs.
//!
//! The meta shard, [`ShardId::META`](oleaph_shard::ShardId::META), is a
//! Raft group like any other, founded with the cluster on the same voters
//! and never split. Its key space is its own and holds two kinds of
//! record:
//!
//! ```text
//! next              the id the next split names its new shard, u64
//! shard/<id u64 BE> a Placement: the shard, its replicas, and the log
//!                   entry of the membership they come from
//! next-space    the id the next space gets, u32
//! space/<name>  a Space: its id and its Assurance
//! mix/<low u32 BE><high u32 BE>
//!                   leave for one transaction to span the two spaces
//! durability/<space u32 BE>
//!                   how durably the space's replicas keep writes, when
//!                   not Sync: 1 millis u64 for Interval
//! gateway/<node u64 BE>
//!                   where the node serves Redis clients: an address
//! judge/<node u64 BE>
//!                   that the node runs a judge: its model's SHA-256
//! keeper/<node u64 BE>
//!                   that the node keeps pieces of chunks: how much, and
//!                   where it stands
//! layouts           the Layouts: which node keeps which piece of which
//!                   chunk, and before that
//! course            a Heading: the course every crash fault tolerant shard is
//!                   to take, which says by which level they do commands
//! release/<node u64 BE>
//!                   which release the node runs, by the newest level it
//!                   knows, and since when
//! signed/<space u32 BE>
//!                   that the space's replicas sign their logs, with no
//!                   value; the others checksum them
//! operator          a Handover: the region's operator, and the signature
//!                   that handed it the region
//! next-move         the serial the next move must have at least, u64
//! move/<serial u64 BE>
//!                   a Moving: the operator's signed Move, and its Stage
//! ```
//!
//! - **Spaces.** A [`Space`] is a key space of its own, split into
//!   shards of its own, and its [`Assurance`] says how they agree. The
//!   default space, which holds the keys a client names without one,
//!   is there from the start and has no record. [`create`] makes a crash
//!   fault tolerant one, with its first shard; [`charter`] records a
//!   Byzantine fault tolerant one as its committee's charter names it.
//!
//! - **Ids.** [`allocate`] takes the next id in a transaction, so two
//!   splits never get the same id, even when one of them then fails.
//! - **Reports.** Whoever learns where a shard stands [`report`]s it: the
//!   client after a split, a shard's leader as a heartbeat. A report
//!   replaces the record only when it is newer, by epoch and then by
//!   membership, so reports may arrive late, twice or out of order.
//! - **Routing.** [`Registry::map`] is the shard map clients route by in
//!   a space. It is none while the records do not yet tile the
//!   space's keys, between the two reports of a split.
//!
//! - **Moves.** The region's operator alone moves a span of a crash
//!   fault tolerant space's keys to another [`Medium`] or into a
//!   Byzantine fault tolerant space: [`operate`] records who it is,
//!   [`order`] an [`Order`], a move it signed, and [`moves`] reads them
//!   back.
//!
//! Every operation runs on the meta shard's leader, as a transaction or a
//! linearizable read of its replica.

#[cfg(test)]
mod alone;
mod apps;
#[cfg(feature = "bft")]
pub mod global;
mod moving;
mod nodes;
mod registry;
mod remote;
mod space;

pub use apps::bodies::disuse::{Archived, is_any_left, restarted};
pub use apps::bodies::{Consignment, Module, carried, module};
pub use apps::controllers::{BadControllers, Controllers, Controlling};
pub use apps::data::looked::{Left, Look, Looked};
pub use apps::data::stand_ins::Leaving;
pub use apps::data::starting::{Came, Progress, Started};
pub use apps::data::{Migration, Misfit, overtaken};
pub use apps::history::history;
pub use apps::publications::{Admission, Inadmissible, Publication, Published, Standing};
pub use apps::publishers::{BadEnrolment, Enrolled, Enrolling, Enrolment, Publishers};
pub use apps::rollouts::seen::Sighting;
pub use apps::rollouts::{BadSteering, Rolling, Rollout, Steering, due};
pub use apps::{Day, Installing, Spending};
pub use moving::operator::{Handover, Operating, Unhanded};
pub use moving::{
    Advance, Advanced, After, BadMedium, Cadence, Deletes, Destination, Flow, Flushed, Flushing,
    Mark, Medium, Moves, Note, Noted, Order, Ordered, Pick, Stage, Unordered, advance, moves, note,
    operate, order,
};
pub use nodes::absence::{Absence, Away};
pub use nodes::announcement::{Announcement, JudgeNode, Model};
pub use nodes::gateways::{Gateway, HostName, NoHostName};
pub use nodes::image::ImageReport;
pub use nodes::keepers;
pub use nodes::levels::{Known, Lacking, PATIENCE, Ready};
pub use nodes::place::{BadLabel, BadPlace, Label, Place};
pub use nodes::placement::{Placement, Reported};
pub use oleaph_levels::{Heading, Pace};
pub use oleaph_wal::Protection;
pub use registry::Registry;
pub use remote::client::{
    Created, Keeping, Mixing, allocate, announce, charter, control, controllers, create, discard,
    enrol, head, install, keep, looked, mix, protect, registry, report, seat, spend, started,
    widen,
};
pub use remote::{Answer, Ask, Call, Chartered, Creation, Meta, Outside, answer, answer_client};
pub use space::durability::{BadDurability, Durability, Period};
pub use space::mix::Mix;
pub use space::signing::Protecting;
#[cfg(feature = "bft")]
pub use space::tenants;
pub use space::{Assurance, BadAssurance, BadName, Space, SpaceName};

use oleaph_codec::DecodeError;

/// Why a meta operation failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum MetaError {
    /// The meta shard's replica failed or refused: it is not the leader,
    /// say.
    #[error(transparent)]
    Consensus(#[from] oleaph_consensus::Error),
    /// A record does not decode.
    #[error("a meta record does not decode: {0}")]
    Record(#[from] DecodeError),
    /// A record is too long to encode.
    #[error("a meta record does not encode: {0}")]
    Encode(#[from] std::io::Error),
    /// Every shard id, or every space id, is taken.
    #[error("every id is taken")]
    Exhausted,
    /// Other transactions kept changing the records this one read.
    #[error("the meta shard stayed too busy to commit")]
    Contended,
    /// No node the call reached knew a leader of the meta shard.
    #[error("the meta shard has no leader this node knows of")]
    NoLeader,
    /// A node could not be asked.
    #[error("cannot ask {node}: {source}")]
    Unreachable {
        /// The node.
        node: oleaph_consensus::NodeId,
        /// Why.
        #[source]
        source: std::io::Error,
    },
    /// The leader failed to run the call, for this reason.
    #[error("the meta shard's leader failed: {0}")]
    Remote(String),
    /// The leader answered another call than the one asked.
    #[error("the meta shard's leader answered another call")]
    Mismatch,
    /// The meta shard's replica could not read its keys: its disk failed.
    #[error("the meta shard's keys could not be read: {0}")]
    Medium(Box<dyn std::error::Error + Send + Sync>),
}

/// What `decode` reads of all of `bytes`, a record.
#[cfg(feature = "bft")]
fn whole<T>(
    bytes: &[u8],
    decode: impl FnOnce(&mut oleaph_codec::Reader<'_>) -> std::result::Result<T, DecodeError>,
) -> std::result::Result<T, DecodeError> {
    let mut reader = oleaph_codec::Reader::new(bytes);
    let value = decode(&mut reader)?;
    reader.finish()?;
    Ok(value)
}

/// The span of `key` alone.
#[cfg(feature = "bft")]
fn alone(key: Vec<u8>) -> Option<oleaph_storage::Span> {
    let end = oleaph_storage::End::Before([key.as_slice(), &[0]].concat());
    oleaph_storage::Span::new(key, end)
}

/// The span of every key that starts with `prefix`.
#[cfg(feature = "bft")]
fn under(prefix: &[u8]) -> Option<oleaph_storage::Span> {
    let mut end = prefix.to_vec();
    // The first key after every one under the prefix: its last byte that
    // can grow, grown, and what follows it dropped.
    while end.pop_if(|last| *last == u8::MAX).is_some() {}
    let end = match end.last_mut() {
        Some(last) => {
            *last = last.checked_add(1)?;
            oleaph_storage::End::Before(end)
        }
        None => oleaph_storage::End::Unbounded,
    };
    oleaph_storage::Span::new(prefix, end)
}

/// Why records could not be read from a meta shard's state kept on a
/// medium that fails with `E`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unread<E> {
    /// The medium failed.
    #[error("the keys could not be read: {0}")]
    Medium(#[source] E),
    /// A record does not decode.
    #[error("a meta record does not decode: {0}")]
    Record(#[from] DecodeError),
}

impl<E: std::error::Error + Send + Sync + 'static> From<Unread<E>> for MetaError {
    fn from(unread: Unread<E>) -> Self {
        match unread {
            Unread::Medium(error) => Self::Medium(Box::new(error)),
            Unread::Record(error) => Self::Record(error),
        }
    }
}

/// The result of a meta operation.
pub type Result<T> = std::result::Result<T, MetaError>;
