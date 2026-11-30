//! The global meta shard, s0, kept as a BFT shard, and its registry: every BFT shard's committee, epoch by epoch, changed only by
//! the mutations its rules allow.
//!
//! Who must consent to a mutation is the side that bears its risk: a
//! shard's committee changes with a quorum of its committee of today,
//! and a new shard is chartered with a quorum of the meta shard's
//! committee, which vouches for it to everyone who follows the registry,
//! and of its own first committee, which is to decide it. Every replica
//! of the meta shard checks each mutation alike, against the registry
//! as it stands, and records it one version further; the record is never
//! overwritten.
//!
//! The protocol is specified in `specs/registry`. It is built with the
//! `bft` feature: a Raft-only build does not depend on the BFT crate.

mod mutation;
mod registry;

pub use self::mutation::{Charter, CharterCertificate, Mutation};
pub use self::registry::{Refusal, Registry, Side, Standing};
