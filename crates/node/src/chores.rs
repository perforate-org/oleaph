//! What a node does on its own, now and then, besides what its console
//! asks: each chore runs on its own interval, and one that fails runs
//! again on the next.

pub mod follow;
pub mod record;
pub mod replace;
pub mod report;
pub mod split;
pub mod sweep;
