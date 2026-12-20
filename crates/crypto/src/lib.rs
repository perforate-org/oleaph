//! Signature keys for OleaphDB, each tagged with its [`Algorithm`].
//!
//! Every key and signature knows which algorithm made it, and every
//! encoding of one names that algorithm first, so a cluster can move to
//! another algorithm, such as the post-quantum ML-DSA (FIPS 204), one
//! purpose at a time: a log signed with one algorithm stays readable after
//! new records are signed with another, and a membership can list peers
//! whose transport keys use different algorithms while they migrate.
//!
//! The algorithms are Ed25519, which signs a node's logs, ECDSA on P-256
//! and on secp256k1, which callers' keys may use: browsers' Web Crypto and
//! Internet Identity's session keys sign with P-256, and many wallets with
//! secp256k1; ML-DSA-65, which a quantum computer does not break; and
//! the composite of ML-DSA-65 and Ed25519, which holds while either
//! does; and SLH-DSA-SHA2-128f, which rests on hashing alone, should
//! ML-DSA fail.
//! Adding one means a new
//! [`Algorithm`] variant, its key types behind [`SigningKey`] and
//! [`VerifyingKey`], its DER encodings, and a derivation context per
//! [`KeyPurpose`]; nothing that stores or sends keys changes shape.
//!
//! Each [`Algorithm`] has a [`Resistance`]: whether a quantum computer
//! breaks it. A [`ResistantKey`] is a key whose algorithm it does not
//! break, for the places that take no other.
//!
//! A node's keys all come from one [`NodeSecret`], one key per
//! [`KeyPurpose`].
//!
//! A caller is named by the [`Principal`] its key authenticates, in the
//! Internet Computer's form, and may let session keys speak for it
//! through a [`Chain`] of delegations, as the Internet Computer's are.
//! With the `ic` feature, the [`ic`] module checks the canister
//! signatures that Internet Identity signs those delegations with.
//!
//! The [`lms`] module holds Leighton–Micali keys, which rest on hashing
//! alone and sign fast, but whose every leaf signs one message: they suit
//! a signer that may say one thing per slot, such as a consensus vote.
//!
//! The [`merkle`] module holds the ordered Merkle tree a Byzantine fault
//! tolerant shard names its state by, and the witnesses that prove what
//! a range of its keys holds.
//!
//! ```
//! use oleaph_crypto::{KeyPurpose, NodeSecret, VerifyingKey};
//!
//! let secret = NodeSecret::from_seed([7; 32]);
//! let key = secret.signing_key(KeyPurpose::WalSigning);
//! let signature = key.sign(b"record");
//! let public: VerifyingKey = key.verifying_key().to_string().parse()?;
//! assert!(public.verify(b"record", &signature));
//! # Ok::<(), oleaph_crypto::InvalidKey>(())
//! ```

mod algorithm;
mod delegation;
mod der;
mod hashed;
#[cfg(feature = "ic")]
pub mod ic;
mod key;
mod lattice;
pub mod lms;
pub mod merkle;
mod principal;
mod resistant;
mod secret;

pub use algorithm::{Algorithm, Resistance};
#[cfg(feature = "ic")]
pub use delegation::CanisterRoot;
pub use delegation::{
    Assertion, Broken, Callers, Chain, Delegation, PasskeyRoot, Root, SignedDelegation, Trust,
};
pub use key::{InvalidKey, InvalidSignature, Signature, SigningKey, VerifyingKey, from_hex};
pub use principal::{InvalidPrincipal, Principal};
pub use resistant::{
    Classical, DualKey, DualSecret, DualSignature, InvalidResistantKey, ResistantKey,
};
pub use secret::{KeyPurpose, NodeSecret};
