//! What the meta shard records of the nodes: what each announces of itself,
//! where it stands, and which of them hold each shard.

pub(crate) mod absence;
pub(crate) mod announcement;
pub mod keepers;
pub(crate) mod place;
pub(crate) mod placement;
#[cfg(feature = "bft")]
pub(crate) mod standing;
