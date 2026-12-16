//! The chain of blocks the members decide round by round: the blocks and
//! the commands they carry, the votes that notarize and finalize them,
//! and proof that a proposer made two.
//!
//! And the blocks of a committee's DAG as its members write and sign
//! them ([`header`], [`vertex`]): the consensus that orders those is
//! `crate::dag`, and a ledger checks the certificates their headers
//! make without it.

pub(crate) mod block;
pub(crate) mod evidence;
pub(crate) mod header;
pub(crate) mod vertex;
pub(crate) mod vote;
