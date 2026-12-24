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

mod beside;
mod declared;
mod edits;
mod graph;
mod lookups;
mod made_up;
mod made_up_edits;
mod model;
mod model_of_edits;
mod shown;
mod sought;
mod tables;
mod written;
