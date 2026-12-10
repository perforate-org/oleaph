//! The replicas a simulated cluster runs: on openraft, or with the `cft`
//! feature on oleaph-cft, OleaphDB's own Raft core.
//!
//! What differs between the two lives here. Mutation testing builds
//! without the feature, so it skips this file (`.cargo/mutants.toml`).

#[cfg(feature = "cft")]
pub(crate) use oleaph_raft::cft::{Inbox, Replica, Store};
#[cfg(not(feature = "cft"))]
pub(crate) use oleaph_raft::{Inbox, Replica, Store};

use oleaph_raft::Flush;

use crate::Sim;

/// Makes `replica` sync its log as `flush` says.
#[cfg(not(feature = "cft"))]
pub(crate) fn set_flush(replica: &Replica<Sim>, flush: Flush) -> oleaph_raft::Result<()> {
    replica.set_flush(flush)
}

/// Makes `replica` sync its log as `flush` says.
#[cfg(feature = "cft")]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the same signature as on openraft, whose logs may fail"
)]
pub(crate) fn set_flush(replica: &Replica<Sim>, flush: Flush) -> oleaph_raft::Result<()> {
    replica.set_flush(flush);
    Ok(())
}
