//! The global meta shard, s0, kept as a BFT shard, and its registry.
//!
//! The registry holds every BFT shard's committee, epoch by epoch, the
//! operators and nodes that sit in them, and the crash fault tolerant
//! namespaces whose word each shard takes, changed only by the mutations
//! its rules allow.
//!
//! Who must consent to a mutation is the side that bears its risk: a
//! shard's committee changes with a quorum of its committee of today,
//! and a new shard is chartered with a quorum of the meta shard's
//! committee, which vouches for it to everyone who follows the registry,
//! and of its own first committee, which is to decide it. An operator is
//! admitted with a quorum of the meta shard's committee and its own
//! consent, and vouches for its nodes; a committee seats only recorded
//! nodes, one of each operator, so that its members fail apart; the
//! operator declares where each node stands and what it runs on, and the
//! meta shard's committee sets what it requires of members by that. An
//! operator claims its crash fault tolerant namespaces, and a shard takes
//! a namespace's word with a quorum of its committee and the consent of
//! the namespace's operator. An operator says where its region meta
//! listens, so that a client finds its namespaces' placement there, and
//! where each of its nodes listens, so that a committee can seat one.
//! A shard's committee lets an operator import a crash fault tolerant
//! namespace's keys into a span of the shard with a quorum of its own:
//! a feed.
//! A shard's committee splits its span at a key with a quorum of its
//! own, and the registry hands the keys from it on to a new shard, which
//! the same committee decides from its first epoch.
//! Two shards of a namespace hand keys over from one to the other with a
//! quorum of each one's committee: the registry opens the conveyance, and
//! settles it by a proof of what the giver did.
//! A shard's committee has the registry anchor a ledger its members say
//! they applied: the meta shard's word for the shard's state at a height, which
//! outlasts the shard's own committees.
//! A client finds where a namespace lives from its name, key by key
//! ([`Finding`]).
//!
//! Every replica of the meta shard checks each mutation alike, against
//! the registry as it stands, and records it one version further; the
//! record is never overwritten.
//!
//! The protocol is specified in `specs/registry`, and how it goes on with a
//! handover in `specs/convey`. It is built with the
//! `bft` feature: a Raft-only build does not depend on the BFT crate.

mod anchor;
mod conveying;
mod declaration;
mod division;
mod enrolment;
mod feeding;
mod finding;
mod lapse;
mod listening;
mod mutation;
mod namespace;
mod region;
mod registry;
mod requirement;
mod standby;
mod tenants;

pub use self::anchor::{Anchor, AnchorCertificate};
pub use self::conveying::ConveyanceCertificate;
pub use self::declaration::{BadLabel, Capacity, Declaration, Label, Place};
pub use self::division::DivisionCertificate;
pub use self::enrolment::{Node, NodeCertificate, OperatorCertificate};
pub use self::feeding::{Feeding, FeedingCertificate};
pub use self::finding::{Between, Finding, Found, Step};
pub use self::lapse::{Assessment, Lapses};
pub use self::listening::{Listening, ListeningCertificate, Successor};
pub use self::mutation::{Charter, CharterCertificate, Mutation};
pub use self::namespace::{Claim, ClaimCertificate, Holder, Leave, LeaveCertificate, Named};
pub use self::region::{MAX_ENTRIES, Region, RegionCertificate};
pub use self::registry::{Listings, Refusal, Registry, Side, Standing};
pub use self::requirement::{BadShare, Requirements, RequirementsCertificate, Share, Shortfall};
pub use self::standby::Standby;
pub use self::tenants::{Ask, Listed, Phase, Tenants, Unlistable};

use oleaph_codec::{DecodeError, Reader};

/// What `decode` reads of all of `bytes`, a record of the registry's.
fn whole<T>(
    bytes: &[u8],
    decode: impl FnOnce(&mut Reader<'_>) -> Result<T, DecodeError>,
) -> Result<T, DecodeError> {
    let mut reader = Reader::new(bytes);
    let value = decode(&mut reader)?;
    reader.finish()?;
    Ok(value)
}
