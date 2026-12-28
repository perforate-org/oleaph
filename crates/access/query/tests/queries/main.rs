//! GQL and SQL over a graph on two shards of a simulated cluster, as its names are
//! learned and as its partitions move.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "test code: a failure should panic with context"
)]

#[cfg(feature = "gql-guest")]
mod app;
mod declared;
mod documented;
mod edits;
mod granted;
mod graph;
mod indexes;
mod inline;
mod late;
mod led;
mod moved;
mod sought;
mod statements;
mod tables;
mod transaction;
