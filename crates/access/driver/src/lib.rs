//! What OleaphDB's clients for other languages share.
//!
//! Each is the Rust client behind a binding of its language: the
//! connections, the routing to shards, the signatures and the checking of
//! proofs are those every client has. The language lays keys and values out
//! itself, so only bytes cross between the two: a call hands over one buffer
//! and is answered with one ([`Answer`]), whatever it reads or writes.
//!
//! A call here takes what it needs of the buffer it is handed before it
//! returns, as the language may write to the buffer soon after. The future
//! it returns borrows nothing, so that a binding can run it on Tokio's
//! threads and hand its answer over as its language likes.
//!
//! - [`Cluster`], its [`Namespace`]s, a [`Snapshot`] of a graph and a
//!   [`Look`] at a key are what a binding wraps.
//! - `frame` reads the writes a call hands over and lays out what it is
//!   answered; `graph` does the same for reads and changes of the graph, and
//!   `query` for queries and their answers.
//! - [`Failure`] names what went wrong by the code the languages tell errors
//!   apart by.

mod cluster;
mod failure;
mod frame;
mod graph;
mod link;
mod namespace;
mod query;

pub use cluster::{Cluster, client_key};
pub use failure::Failure;
pub use frame::{Answer, put_answer};
pub use namespace::{Look, Namespace, Snapshot};
