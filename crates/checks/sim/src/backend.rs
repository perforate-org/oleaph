//! The replicas a simulated cluster runs: on openraft, or with the `cft`
//! feature on oleaph-cft, OleaphDB's own Raft core.

#[cfg(feature = "cft")]
pub(crate) use oleaph_raft::cft::{Inbox, Replica, Store};
#[cfg(not(feature = "cft"))]
pub(crate) use oleaph_raft::{Inbox, Replica, Store};
