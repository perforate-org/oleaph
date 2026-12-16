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
//! next-namespace    the id the next namespace gets, u32
//! namespace/<name>  a Namespace: its id and its Assurance
//! mix/<low u32 BE><high u32 BE>
//!                   leave for one transaction to span the two namespaces
//! durability/<namespace u32 BE>
//!                   how durably the namespace's replicas keep writes, when
//!                   not Sync: 1 millis u64 for Interval
//! gateway/<node u64 BE>
//!                   where the node serves Redis clients: an address
//! signed/<namespace u32 BE>
//!                   that the namespace's replicas sign their logs, with no
//!                   value; the others checksum them
//! operator          a Handover: the region's operator, and the signature
//!                   that handed it the region
//! next-move         the serial the next move must have at least, u64
//! move/<serial u64 BE>
//!                   a Moving: the operator's signed Move, and its Stage
//! ```
//!
//! - **Namespaces.** A [`Namespace`] is a key space of its own, split into
//!   shards of its own, and its [`Assurance`] says how they agree. The
//!   default namespace, which holds the keys a client names without one,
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
//!   a namespace. It is none while the records do not yet tile the
//!   namespace's keys, between the two reports of a split.
//!
//! - **Moves.** The region's operator alone moves a span of a crash
//!   fault tolerant namespace's keys to another [`Medium`] or into a
//!   Byzantine fault tolerant namespace: [`operate`] records who it is,
//!   [`order`] an [`Order`], a move it signed, and [`moves`] reads them
//!   back.
//!
//! Every operation runs on the meta shard's leader, as a transaction or a
//! linearizable read of its replica.

mod apps;
mod client;
mod durability;
mod error;
mod gateway;
#[cfg(feature = "bft")]
pub mod global;
mod mix;
mod moving;
mod namespace;
mod operator;
mod placement;
mod registry;
mod remote;
mod signing;

pub use apps::{Installing, module};
pub use client::{
    Created, Keeping, Mixing, Protecting, allocate, announce, charter, create, install, keep, mix,
    protect, registry, report,
};
pub use durability::{BadDurability, Durability, Period};
pub use error::{MetaError, Result, Unread};
pub use gateway::Gateway;
pub use mix::Mix;
pub use moving::{
    Advance, Advanced, After, BadMedium, Cadence, Deletes, Destination, Flow, Flushed, Flushing,
    Mark, Medium, Moves, Note, Noted, Order, Ordered, Pick, Stage, Unordered, advance, moves, note,
    operate, order,
};
pub use namespace::{Assurance, BadAssurance, BadName, Namespace, NamespaceName};
pub use oleaph_wal::Protection;
pub use operator::{Handover, Operating, Unhanded};
pub use placement::{Placement, Reported};
pub use registry::Registry;
pub use remote::{Answer, Ask, Call, Chartered, Creation, Meta, answer};
