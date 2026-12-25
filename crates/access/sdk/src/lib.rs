//! Typed data structures over Oleaph DB.
//!
//! A [`Map`] names a part of a namespace and the types of its keys and
//! values: `Map<UserId, Profile>` in place of bytes under a prefix. [`Db`]
//! reads and writes maps through the client, each operation in as few
//! round trips as it allows, and says how many in its type:
//!
//! - [`Db::get`], [`Db::get_all`] and [`Db::range`] read in one round
//!   trip to each shard they touch.
//! - [`Db::write`] applies a [`Batch`] of puts and removes in one round
//!   trip when one shard holds its keys, and as one transaction across
//!   the shards that do otherwise.
//! - [`Db::run`] applies a [`Guarded`] batch, whose writes stand only if
//!   its conditions hold as the shard applies it (a key still absent, a
//!   counter staying within bounds), in one round trip: the shard checks
//!   them, so nothing can come between.
//! - [`Db::change`] reads a value, lets the caller decide, and writes
//!   back: two round trips, and again when another write came between.
//!   What only needs the shard to decide belongs in a [`Guarded`] batch.
//!   [`Db::look`] and [`Db::run_while`] are its two halves, for a caller
//!   that takes its time between them.
//! - [`Db::search`] finds the passages of a searchable namespace that
//!   best match a query, in words or in meaning: one round trip to each
//!   shard, whose leader answers from the index its node keeps.
//! - [`Db::ask`] answers a question in words: for now with the passages
//!   a search finds for it.
//!
//! A [`Graph`] is a namespace's graph, which [`Db::graph`] opens. Its
//! methods are named as those of `lara-graph`, the graph each partition
//! of a namespace is, and take its labels: [`Graph::add_node`],
//! [`Graph::add_edge`], [`Graph::neighbors_directed`].
//! [`Graph::extend_with_edges`] adds many edges at once. A [`Snapshot`]
//! reads many nodes, whichever shards hold them, as of one moment. An
//! edge can carry a value ([`Graph::add_edge_with_value`]) and a node have
//! some under a [`Property`] ([`Graph::set_property`]), each a [`GraphValue`],
//! of up to 32 bytes, kept in the graph where a traversal reads them. What else a program keeps about its nodes
//! is a map of them: `Map<NodeId, Profile>`.
//!
//! Keys are encoded so that their byte order is their order as values
//! ([`KeyPart`]), so a range of typed keys is a range of the namespace.
//! Values are encoded as [`Value`] says; integers in decimal, as Redis
//! keeps them, so a counter a map writes is one `INCR` adds to. The
//! layout is `oleaph-data`'s, which Wasm procedures share, so a
//! procedure reads what a client wrote.
//!
//! ```
//! use oleaph_sdk::{Batch, Map};
//! use oleaph_shard::NamespaceId;
//!
//! let scores: Map<(String, u32), i64> = Map::named(NamespaceId::DEFAULT, "scores");
//! let batch = Batch::new().put(&scores, &("alice".to_owned(), 1), &120);
//! assert_eq!(batch.len(), 1);
//! ```

mod batch;
mod db;
mod error;
mod graph;
mod map;

pub use batch::{Batch, Guarded};
pub use db::{Change, Db};
pub use error::{Error, Unfinished};
pub use graph::{Graph, Snapshot};
pub use lara_graph::{Direction, EdgeLabel, NodeLabel, Property, Value as GraphValue};
pub use map::Map;
pub use oleaph_client::{Answered, Hit, Quality, Step, Watched};
pub use oleaph_data::{Counter, Key, KeyPart, KeyReader, Malformed, NodeId, Raw, Value};
