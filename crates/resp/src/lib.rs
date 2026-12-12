//! OleaphDB's Redis-compatible entry point.
//!
//! A Redis client, `redis-cli` among them, reaches one namespace's keys
//! through it, over RESP2 or RESP3:
//!
//! - [`frame`] reads requests as clients send them, and [`Reply`] writes
//!   replies in the version a connection speaks.
//! - [`Command`] is what a request asks, typed, as [`read`] finds it;
//!   [`Refusal`] why it fails, in Redis's words.
//! - [`Connection`] runs commands on a [`Keyspace`]: one namespace of a
//!   cluster, as [`Namespaced`] reaches it, each command touching one
//!   shard where it can.
//! - [`serve`] answers clients over TCP.
//!
//! Every value is a string. Commands that read and then write, such as
//! `INCR` and `SET NX`, go to the shard as a script that it runs as it
//! applies it, on the value the key holds then: one round trip and one
//! round of replication, and no other write comes between. `DEL` of
//! several keys removes them at once when one shard holds them all, and
//! each on its own otherwise; `MSET` writes all its keys or none.
//!
//! A value may expire, as `SET EX`, `EXPIRE` and their kin ask. The
//! deadline is part of the value, in the version that writes it, and is
//! judged by the clock the shard's commands carry: a relative expiry runs
//! from the moment its command applies, and reads at the newest version
//! judge it by the leader's clock. `INCR` and `APPEND` keep a value's
//! lifetime and `SET` without `KEEPTTL` ends it, as in Redis.

pub mod frame;

mod command;
mod connection;
mod grammar;
mod keyspace;
mod part;
mod pattern;
mod refusal;
mod reply;
mod serve;

pub use command::{
    Added, Answer, Ask, Asked, Beat, Bounds, Catalog, Combine, Command, Control, Ends, Gathered,
    Hash, List, Lives, Many, Order, Place, Reading, Renew, Sample, Score, Seek, Shown, Side,
    Sorted, Tally, Told, Unsorted, When, Whole,
};
pub use connection::{After, Connection, Cursors};
pub use grammar::read;
pub use keyspace::{Cluster, Keyspace, Namespaced, Topology};
pub use pattern::Pattern;
pub use refusal::Refusal;
pub use reply::{Protocol, Reply};
pub use serve::serve;
