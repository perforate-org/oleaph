//! What the meta shard records of the nodes: what each announces of itself,
//! where it stands, which of them hold each shard, and how far back each
//! goes should it start again.

pub(crate) mod absence;
pub(crate) mod announcement;
pub(crate) mod gateways;
pub(crate) mod image;
pub mod keepers;
pub(crate) mod levels;
pub(crate) mod place;
pub(crate) mod placement;
#[cfg(feature = "bft")]
pub(crate) mod standing;
