//! What a node shows of how it fares, and of the apps that ran there.
//!
//! It gives [`metrics`] to what gathers them, an [`overview`] to the browsers
//! of its operators, and how it [fares](crate::chores::balance::fare) to the
//! other nodes that ask. The [`logs`] are those of the apps.

mod apps;
mod cluster;
mod github;
mod linking;
pub mod logs;
pub mod metrics;
mod others;
pub mod overview;
mod steering;
