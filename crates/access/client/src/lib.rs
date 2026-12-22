//! OleaphDB's client.
//!
//! A client is not a replica. It reads at a version it chose, so its reads
//! need no lock, and it writes by handing the shard's leader a
//! [`Command`](oleaph_storage::Command): a write batch, a transaction
//! that commits only if what it read did not change, or a step of a
//! transaction across shards. The leader replicates the command and
//! answers with its [`Outcome`](oleaph_storage::Outcome). A node that
//! does not lead names the leader it knows of.
//!
//! - [`Request`] and [`Reply`] are what a client and a node say, and
//!   [`answer`] is how a node answers from its replica.
//! - [`Client`] finds the shards and their leaders over the network. It
//!   believes a Byzantine fault tolerant shard's reads only when enough of
//!   its committee answer alike.
//! - [`Direct`] reads, writes and changes keys one shard at a time, each
//!   write one command in the shard's log.
//! - [`Coordinator`] runs transactions across shards in two phases, and
//!   [`Collector`] forgets their decisions once no one can ask about
//!   them. Both reach the shards through [`Shards`], so a simulation
//!   runs the same code on its replicas.

mod across;
#[cfg(feature = "bft")]
mod agree;
mod client;
mod direct;
mod flush;
#[cfg(feature = "bft")]
mod proved;
mod remote;
mod shards;
#[cfg(feature = "bft")]
mod signed;
#[cfg(feature = "bft")]
mod terms;

pub use across::collect::{Collected, Collector};
pub use across::resolve::{Lock, resolve_expired};
pub use across::{Across, BFT_LOCK_TTL, Coordinator, LOCK_TTL, Mixed, Transacted};
#[cfg(feature = "bft")]
pub use client::{Carriage, Carried, Uncarried, Unresolved};
pub use client::{Client, Time};
pub use direct::installs::Controller;
pub use direct::{Direct, Next, Page, Snapshot, Step};
pub use flush::{Round, Unflushed, flush};
#[cfg(feature = "json")]
pub use remote::json;
pub use remote::{
    ASKED_PASSAGES, Answered, AsOf, Ask, Asking, Call, Chosen, Chunk, ChunkName, Hit, Indexed,
    Indexing, JUDGE_PATIENCE, Judging, MOST_CHUNK, MOST_HITS, MOST_JUDGED, MOST_LATEST,
    MOST_PROCEDURES, MOST_RANKED, NotAChunkName, Order, Place, Placed, Procedure, Progress,
    Quality, Ranked, Ranking, Reach, Reply, Request, Routed, Search, Sorted, Standing, Status,
    UnknownQuality, answer,
};
pub use shards::{Ended, Error, Shards, Witnesses};
#[cfg(feature = "bft")]
pub use signed::{Signer, answer_bft, patience};
