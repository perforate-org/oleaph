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
//! `INCR` and `SET NX`, commit only if the key did not change between,
//! and try again otherwise. `DEL` of several keys removes each on its
//! own; `MSET` writes all its keys or none.

pub mod frame;

mod command;
mod connection;
mod grammar;
mod keyspace;
#[cfg(test)]
mod memory;
mod pattern;
mod refusal;
mod reply;
mod serve;

pub use command::{Answer, Catalog, Command, Control, When};
pub use connection::{After, Connection, Cursors};
pub use grammar::read;
pub use keyspace::{Keyspace, Namespaced};
pub use pattern::Pattern;
pub use refusal::Refusal;
pub use reply::{Protocol, Reply};
pub use serve::serve;
