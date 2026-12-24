//! The native half of `@oleaph/client`, OleaphDB's client for JavaScript.
//!
//! It is the Rust client, as a [Node-API] module: the connections, the
//! routing to shards, the signatures and the checking of proofs are those
//! every client shares. JavaScript lays keys and values out itself
//! (`@oleaph/data`), so only bytes cross between the two: a call hands
//! over one buffer and is answered with one, whatever it reads or writes,
//! because an object made for each entry would cost more than the entry.
//!
//! - `frame` reads the writes a call hands over and lays out what it is
//!   answered.
//! - `graph` does the same for reads and changes of the graph.
//! - `query` does so for queries and their answers.
//! - `failure` names what went wrong by the code JavaScript tells errors
//!   apart by.
//! - `answers` hands them over, those ready at once together.
//! - [`bridge`] is what JavaScript sees.
//!
//! [Node-API]: https://nodejs.org/api/n-api.html

mod answers;
pub mod bridge;
mod failure;
mod frame;
mod graph;
mod query;
