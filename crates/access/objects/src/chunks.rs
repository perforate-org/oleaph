//! The chunks long bodies lie in, beside the replicas of the shards whose
//! catalogs name them: where a node keeps them, which are still named, and
//! how they follow the replicas and the keys that name them.

pub(crate) mod depot;
pub(crate) mod following;
pub(crate) mod marking;
pub(crate) mod mending;
