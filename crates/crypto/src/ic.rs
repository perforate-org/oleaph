//! What the Internet Computer certifies, for callers of Internet Identity.
//!
//! The module is behind the `ic` feature, which BFT shards turn on and a
//! Raft-only build leaves off.
//!
//! Internet Identity names a user by a [`CanisterKey`]: its canister and
//! a seed. The canister signs a delegation to the user's session key by
//! certifying a hash tree, and a subnet's BLS signature on its state
//! vouches for the tree; the subnet's key is in turn certified by the
//! root subnet, whose key, the [`RootKey`], every node is configured
//! with. [`CanisterKey::verify`] checks all of that, following the
//! Internet Computer's interface specification ("Canister signatures",
//! "Certification").
//!
//! The module is written from that specification, with BLS12-381 from
//! the `bls12_381` crate; it uses none of the Internet Computer's own
//! code.

mod bls;
mod canister;
mod cbor;
mod certificate;
mod tree;

#[cfg(verus_keep_ghost)]
pub(crate) use canister::certified;
pub use canister::{CanisterKey, MAX_SEED_LEN};
pub use certificate::{InvalidRootKey, RootKey};

/// Why a canister signature does not verify.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Rejection {
    /// The signature, a certificate in it, or a value a certificate
    /// gives, is not encoded as the specification says.
    #[error("malformed signature or certificate")]
    Malformed,
    /// A hash tree's labels are out of order, or a leaf stands beside a
    /// label.
    #[error("badly formed hash tree")]
    BadlyFormedTree,
    /// A delegation's certificate has a delegation of its own.
    #[error("nested delegation")]
    NestedDelegation,
    /// The root subnet's certificate does not give the subnet's key.
    #[error("the delegation does not give the subnet's key")]
    NoSubnetKey,
    /// The signing canister is not in the subnet's canister ranges.
    #[error("the canister is not on the subnet that certified it")]
    OutsideSubnet,
    /// The subnet's type is missing, or it is a cloud engine, whose
    /// certificates do not count for canister signatures.
    #[error("the subnet may not certify canister signatures")]
    SubnetType,
    /// The canister's tree does not hold the signature.
    #[error("the canister did not sign this")]
    NotSigned,
    /// The certificate does not certify the canister's tree.
    #[error("the canister's tree is not certified")]
    NotCertified,
    /// A BLS signature does not verify.
    #[error("a certificate's signature does not verify")]
    Forged,
}

impl From<cbor::Malformed> for Rejection {
    fn from(_: cbor::Malformed) -> Self {
        Self::Malformed
    }
}

/// Canister signatures for other modules' tests to check.
#[cfg(test)]
pub(crate) mod testing {
    pub(crate) use super::bls::tests::TestSigner;
    pub(crate) use super::canister::tests::sign;
}
