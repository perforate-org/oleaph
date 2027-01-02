//! Oleaph DB's Redis-compatible entry point.
//!
//! A Redis client, `redis-cli` among them, reaches one space's keys
//! through it, over RESP2 or RESP3:
//!
//! - [`frame`] reads requests as clients send them, and [`Reply`] writes
//!   replies in the version a connection speaks.
//! - [`Command`] is what a request asks, typed, as [`read`] finds it;
//!   [`Refusal`] why it fails, in Redis's words.
//! - [`Connection`] runs commands on a [`Keyspace`]: one space of a
//!   cluster, as [`OneSpace`] reaches it, each command touching one
//!   shard where it can.
//! - [`serve`] answers clients over TCP, and sends each what it hears on
//!   the channels it listens on as it hears it.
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
//!
//! Channels carry messages and keep none, as Redis's do: `PUBLISH` hands
//! a message to the connections of the [`Server`] that listen on its
//! channel when it is published, and to no one else.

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
    Access, Added, Answer, Ask, Asked, Beat, Blocking, Bounds, Catalog, Channel, Combine, Command,
    Control, Credentials, Ends, Eval, Function, Gathered, Hash, Kept, List, Listed, Listened,
    Lives, Many, Order, Place, Reading, Renew, Sample, Score, Seek, Shown, Side, Sorted, Taking,
    Tally, Told, Unsorted, When, Whole,
};
pub use connection::{After, Connection, Databases, Guests, Known, Local, Server};
pub use grammar::read;
pub use keyspace::{Cluster, Endpoint, Keyspace, Minding, OneSpace, Telling, Topology};
pub use oleaph_doors::listening::Relay;
pub use part::Piece;
pub use pattern::Pattern;
pub use refusal::Refusal;
pub use reply::{Protocol, Reply};
pub use serve::{Guard, serve};
