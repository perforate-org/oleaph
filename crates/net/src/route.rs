//! Routing of the questions clients ask in words, among the procedures
//! the apps of a shard's namespace say they have.

use std::fmt;

use oleaph_client::{Procedure, Routed};

use crate::Replica;

/// What routes a client's questions on this node, as the apps installed
/// on its replicas' shards describe their procedures, outside the
/// shards' histories.
pub trait Routing: Send + Sync + fmt::Debug {
    /// Where `question` goes, among the procedures of the apps
    /// installed on `replica`'s shard.
    fn route(&self, replica: &Replica, question: &str) -> Routed;

    /// The procedures of the apps installed on `replica`'s shard that a
    /// question may go to, which a client may also call by name.
    fn procedures(&self, replica: &Replica) -> Vec<Procedure>;
}
