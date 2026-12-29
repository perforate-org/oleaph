//! What a node shows of how it fares: [`metrics`] to what gathers them, an
//! [`overview`] to the browsers of its operators, and how
//! it [fares](crate::chores::balance::fare) to the other nodes that ask.

mod apps;
mod cluster;
mod github;
mod linking;
pub mod metrics;
mod others;
pub mod overview;
