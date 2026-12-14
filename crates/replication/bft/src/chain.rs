//! The chain of blocks the members decide round by round: the blocks and
//! the commands they carry, the votes that notarize and finalize them,
//! and proof that a proposer made two.

pub(crate) mod block;
pub(crate) mod evidence;
pub(crate) mod vote;
