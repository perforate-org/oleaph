//! The replicas a simulated cluster runs: on openraft, or with the `cft`
//! feature on oleaph-cft, OleaphDB's own Raft core.
//!
//! What differs between the two lives here. Mutation testing builds
//! without the feature, so it skips this file (`.cargo/mutants.toml`).

#[cfg(feature = "cft")]
pub(crate) use oleaph_raft::cft::{Inbox, Replica, Store};
#[cfg(not(feature = "cft"))]
pub(crate) use oleaph_raft::{Inbox, Replica, Store};

#[cfg(feature = "cft")]
use oleaph_raft::Flush;

#[cfg(feature = "cft")]
use crate::{Cluster, SimError};

#[cfg(feature = "cft")]
#[expect(
    clippy::multiple_inherent_impl,
    reason = "what only the cft feature builds stays where mutation testing skips it"
)]
impl Cluster {
    /// Makes every replica that is up, of every shard but the meta shard,
    /// sync its log as `flush` says. A replica opened later starts as its
    /// log last said, or syncing each append if it is new: call this
    /// again after steps that open replicas.
    ///
    /// # Errors
    ///
    /// When a log fails, and [`SimError::Unsupported`] when the replicas
    /// cannot sync as `flush` says.
    pub const fn set_flush(&self, flush: Flush) -> Result<(), SimError> {
        // Replicas on oleaph-cft sync each append until they keep the
        // durability levels.
        match flush {
            Flush::EachAppend => Ok(()),
            Flush::Every(_) | _ => Err(SimError::Unsupported(
                "replicas on oleaph-cft sync each append",
            )),
        }
    }
}
