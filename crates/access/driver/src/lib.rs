//! What Oleaph DB's clients for other languages share.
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
//! - [`Cluster`], its [`Space`]s, the [`Graph`] of one, a [`Snapshot`] of it
//!   and a [`Look`] at a key are what a binding wraps.
//! - [`Live`] is some questions whose answers are told again when they change.
//! - [`Rows`] is an answer that comes a page at a time.
//! - `frame` reads the writes a call hands over and lays out what it is
//!   answered; `oleaph_query::frame` lays out the answers of queries.
//! - [`Failure`] names what went wrong by the code the languages tell errors
//!   apart by.

mod asker;
mod cluster;
mod failure;
mod frame;
mod graph;
mod kept;
mod link;
mod live;
mod near;
mod rows;
mod shape;
mod space;
mod stop;
mod transaction;

pub use cluster::{Cluster, GivenKey, new_key};
pub use failure::Failure;
pub use frame::{Answer, put_answer};
pub use graph::{Graph, Snapshot, principal_of};
pub use live::Live;
pub use rows::Rows;
pub use shape::shape;
pub use space::{Look, Space};
pub use stop::{Stop, Stopper};
pub use transaction::Transaction;
