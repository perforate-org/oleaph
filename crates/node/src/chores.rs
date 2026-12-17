//! What a node does on its own, now and then, besides what its console
//! asks: each chore runs on its own interval, and one that fails runs
//! again on the next.

pub mod balance;
pub mod endorse;
pub mod follow;
pub mod index;
pub mod install;
pub mod outcall;
pub mod reap;
pub mod record;
pub mod report;
pub mod split;
pub mod sweep;
