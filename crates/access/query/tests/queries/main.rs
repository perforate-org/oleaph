//! GQL over a graph on two shards of a simulated cluster: queries whose
//! answers are written out, and made-up queries over made-up graphs, whose
//! answers a plain model gives.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "test code: a failure should panic with context"
)]

mod graph;
mod made_up;
mod model;
mod moved;
mod written;
