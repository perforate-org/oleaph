//! The boundary between Oleaph DB's replicated shards and the consensus
//! protocol that replicates them.
//!
//! Each shard is replicated on a few nodes by a consensus protocol: Raft
//! today ([`oleaph_raft`](https://docs.rs/oleaph-raft)), which tolerates
//! crashes but trusts its leader; a Byzantine fault tolerant protocol
//! later, as ICP runs one per subnet, so that independent operators can
//! hold the replicas. Whatever runs underneath, a layer above it, the meta
//! shard among them, sees a shard's replica only as [`Replicated`]:
//!
//! - who it is, which shard it holds, where writes to the shard go
//!   ([`Route`]) and whether it runs the shard's chores ([`Duty`]);
//! - the [`Members`] of the shard, each with the [`Peer`] it is reached
//!   at, and the position in the shard's history that set them;
//! - transactions ([`Replicated::begin`]) and reads
//!   ([`Replicated::read`]) on the shard's state, which see what
//!   [`Reads`] says and fail with an [`Error`] that names the leader to
//!   ask instead;
//! - writes in one round trip, where the protocol has them ([`FastPath`]).
//!
//! How many members of a Byzantine fault tolerant committee must agree is
//! the [`Tolerance`] of its size, proved with Verus for every size.
//!
//! Wiring a node, its transport and its tests to one protocol stays with
//! that protocol's crate.

mod error;
mod fast;
mod history;
mod node;
mod replicated;
mod tolerance;
mod traced;

pub use error::{BoxedError, Error, Result};
pub use fast::{Accepted, FastId, FastPath, GivenUp, Wait, Witnessed};
pub use history::{Found, History};
pub use node::{NodeId, Peer};
pub use oleaph_watches::Watched;
pub use replicated::{Duty, Members, Reads, Replicated, Role, Route, Transaction};
pub use tolerance::Tolerance;
pub use traced::Traced;
