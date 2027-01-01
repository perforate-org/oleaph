//! What a node shows of how it fares, and of the apps that ran there.
//!
//! It gives [`metrics`] to what gathers them, an [`overview`] to the browsers
//! of its operators, and how it [fares](crate::chores::balance::fare) to the
//! other nodes that ask. What happens to it is told by [`noticing`]. What it
//! [`Kept`] is what the apps logged, and the statements it was asked.

mod apps;
mod cluster;
mod github;
mod graph;
mod kept;
mod linking;
mod logs;
pub mod metrics;
pub mod noticing;
pub mod others;
pub mod overview;
mod statements;
mod steering;

pub(crate) use self::graph::Graphs;
pub use self::kept::Kept;
