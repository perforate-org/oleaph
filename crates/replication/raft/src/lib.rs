//! Raft replication for Oleaph DB, on `oleaph-cft`, its own Raft core.
//!
//! A cluster is one shard replicated on a few [`Replica`]s, usually three.
//! Each replica keeps:
//!
//! ```text
//! <dir>/log/        the Raft log: a WAL (oleaph_wal::Integrity::Keyed)
//! <dir>/snapshot/   the latest snapshot of the state machine
//! ```
//!
//! - **Durability, set by the space.** Under [`Flush::EachAppend`]
//!   a replica syncs every append before it acknowledges it, so a write
//!   that returned survives any minority of crashes. Under
//!   [`Flush::Every`] a quorum holds it in memory until the next sync,
//!   and under [`Flush::Leader`] the leader answers once its own log
//!   holds it.
//! - **Protection, set by the space.** Every record of the log
//!   carries a checksum, which finds torn and damaged writes. Under
//!   [`Protection::Signature`] it also carries the digest of the record
//!   before it, and each synced batch the replica's signature, so a
//!   changed, removed or reordered record is found when the log is
//!   opened.
//! - **Memory-first state.** A replica holds the whole
//!   [`KvState`](oleaph_storage::KvState) in memory, or its keys in
//!   pages on disk. A restart loads the snapshot and replays the log
//!   after it; a follower that fell behind the purged log receives the
//!   leader's snapshot instead, only the chunks it lacks.
//!
//! - **Transactions.** [`Replicated::begin`](oleaph_consensus::Replicated::begin) starts a [`Txn`] that reads one
//!   version of the state and commits its writes as one log entry. Each
//!   replica checks, as it applies that entry, whether a write after the
//!   read version touched what the transaction read, so every replica
//!   commits or aborts it alike and the committed ones are serializable.
//!   A transaction that only read logs nothing; the replica it read from
//!   confirms it with the same check, since a transaction across shards
//!   may have committed elsewhere and still be locked here.
//!   A version is the index of the entry that made it.
//!
//! - **Membership changes.** A new node joins as a learner, catches up
//!   from the snapshot and the log, and only then becomes a voter
//!   ([`Replica::add_learner`], [`Replica::progress`],
//!   [`Replica::promote`]); [`Replica::remove`] takes a node out. Each
//!   member's [`Peer`], its address and transport key, travels in the
//!   shard's own state.
//!
//! Two things are left open. [`declare_config!`] binds the types to an
//! async runtime: Tokio in production, a deterministic simulator in tests.
//! And a [`Transport`] carries [`Request`]s and [`Response`]s between
//! replicas, delivering into each replica's [`Inbox`]: QUIC in production,
//! a simulated network in tests. Both speak the same binary encoding.

mod backup;
mod config;
mod error;
mod keys;
mod layout;
mod network;
mod proposal;
mod replica;
mod snapshot;
mod types;

pub use backup::archive::audit::{Audit, Check, Checkup, Verdict};
pub use backup::archive::held::Held;
pub use backup::archive::last::Last;
pub use backup::archive::library::Find;
pub use backup::archive::trace::{Likeness, Retrace, Trace};
pub use backup::archive::trim::{Trim, Trimmed};
pub use backup::archive::{Archive, Broken, Sent};
pub use backup::rewind::deed::{Deed, What};
pub use backup::rewind::{Played, Rewind, Unplayable};
pub use backup::{Backup, Writing};
pub use config::{BadSettings, Clock, Config, Drive, Settings, wall};
pub use error::{BoxedError, Error, Result, SnapshotDamage};
pub use network::rpc::{Card, Message, Refusal, Request, Response, Said};
pub use network::{Connection, Failure, Transport};
pub use oleaph_cft::{Compaction, Waiting};
pub use oleaph_consensus::Role;
pub use oleaph_feed::{Followed, Following};
pub use oleaph_shard::Applied;
pub use oleaph_storage::Deadline;
pub use oleaph_vault::Vault;
pub use oleaph_wal::Protection;
/// The async runtime abstraction a [`Config`] names.
pub use openraft_rt as rt;
pub use proposal::Proposal;
pub use replica::cft::Replica;
pub use replica::cft::machine::{Footing, Herald};
pub use replica::cft::store::{Inbox, Memberships, Moment, Store};
pub use replica::cft::ward::{Notice, Ward};
pub use replica::load::{Busy, Rate};
pub use replica::txn::{Holder, Txn};
pub use replica::{Member, Status};
pub use snapshot::SnapshotBytes;
pub use types::{Flush, NodeId, Peer, Progress, Recall};
