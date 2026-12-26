//! GQL over a graph held in memory: queries whose answers are written out,
//! and made-up queries over made-up graphs, whose answers a plain model
//! gives. Likewise for queries that change the graph, and for those in SQL.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "test code: a failure should panic with context"
)]

mod asked;
mod declared;
mod edits;
mod graph;
mod inline;
mod lookups;
mod made_up;
mod outlines;
mod shown;
mod tables;
mod viewed;
mod written;
