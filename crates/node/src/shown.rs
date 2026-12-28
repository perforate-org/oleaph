//! What a node shows of how it fares: [`metrics`] to what gathers them, an
//! [`overview`] to the browsers of its operators, and its [`fare`] to the
//! other nodes that ask. And the [`logs`] of the apps that ran there.

mod cluster;
pub mod fare;
pub mod logs;
pub mod metrics;
mod others;
pub mod overview;
