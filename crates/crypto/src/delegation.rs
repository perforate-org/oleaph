//! Delegations: a key lets another key speak for it until a time, as the
//! Internet Computer's delegations do (its interface specification,
//! "Authentication"), so that a caller who signs in once, as with
//! Internet Identity, signs each request with a short-lived session key.
//!
//! A [`Chain`] starts at the key whose [`Principal`] is the caller's, and
//! each [`SignedDelegation`] in it is signed by the key before it: the
//! last key it names, the session key, signs the request. A delegation
//! is signed as the Internet Computer signs one, over the domain
//! separator `\x1Aic-request-auth-delegation` and then the
//! representation-independent hash of the map `{pubkey, expiration}`, so
//! that a delegation made for it checks out here too.

use sha2::{Digest as _, Sha256};

use crate::{Principal, Signature, SigningKey, VerifyingKey};

/// What a delegation's signature covers before its hash.
const DOMAIN: &[u8] = b"\x1Aic-request-auth-delegation";

/// One key letting another speak for it until a time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delegation {
    key: VerifyingKey,
    expiration: u64,
}

impl Delegation {
    /// `key` may speak for the delegating key until `expiration`, in
    /// nanoseconds since the Unix epoch, that instant included.
    #[must_use]
    pub const fn new(key: VerifyingKey, expiration: u64) -> Self {
        Self { key, expiration }
    }

    /// The key it lets speak.
    #[must_use]
    pub const fn key(&self) -> &VerifyingKey {
        &self.key
    }

    /// When it ends, in nanoseconds since the Unix epoch.
    #[must_use]
    pub const fn expiration(&self) -> u64 {
        self.expiration
    }

    /// What the delegating key signs: [`DOMAIN`], then the hash of the
    /// map `{pubkey: <the key's DER>, expiration: <nanoseconds>}`.
    fn signed(&self) -> Vec<u8> {
        let spki = self.key.to_spki();
        let hash = map_hash(&[
            ("pubkey", Value::Blob(&spki)),
            ("expiration", Value::Nat(self.expiration)),
        ]);
        [DOMAIN, hash.as_slice()].concat()
    }
}

/// A [`Delegation`] and the delegating key's signature over it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedDelegation {
    delegation: Delegation,
    signature: Signature,
}

impl SignedDelegation {
    /// `delegation`, signed by `delegating`.
    #[must_use]
    pub fn sign(delegating: &SigningKey, delegation: Delegation) -> Self {
        let signature = delegating.sign(&delegation.signed());
        Self {
            delegation,
            signature,
        }
    }

    /// `delegation` with `signature`, as a caller sends them; [`Chain`]
    /// checks the signature.
    #[must_use]
    pub const fn new(delegation: Delegation, signature: Signature) -> Self {
        Self {
            delegation,
            signature,
        }
    }

    /// The delegation.
    #[must_use]
    pub const fn delegation(&self) -> &Delegation {
        &self.delegation
    }

    /// The delegating key's signature over it.
    #[must_use]
    pub const fn signature(&self) -> &Signature {
        &self.signature
    }
}

/// The keys that speak for a caller: the caller's own, then each that a
/// delegation lets speak.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chain {
    root: VerifyingKey,
    delegations: Vec<SignedDelegation>,
}

/// Why a [`Chain`] lets no key speak for its caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Broken {
    /// More than [`Chain::MAX_DELEGATIONS`] delegations.
    #[error("more delegations than a chain may hold")]
    TooLong,
    /// The delegation at this place, from 0, is not signed by the key
    /// before it.
    #[error("delegation {0} is not signed by the key before it")]
    Signature(usize),
    /// The delegation at this place, from 0, has ended.
    #[error("delegation {0} has ended")]
    Expired(usize),
}

impl Chain {
    /// The most delegations a chain holds, as on the Internet Computer.
    pub const MAX_DELEGATIONS: usize = 20;

    /// The caller `root`, speaking itself.
    #[must_use]
    pub const fn direct(root: VerifyingKey) -> Self {
        Self {
            root,
            delegations: Vec::new(),
        }
    }

    /// The caller `root`, speaking through `delegations` in turn.
    #[must_use]
    pub const fn new(root: VerifyingKey, delegations: Vec<SignedDelegation>) -> Self {
        Self { root, delegations }
    }

    /// The caller's key.
    #[must_use]
    pub const fn root(&self) -> &VerifyingKey {
        &self.root
    }

    /// The delegations, from the caller's key on.
    #[must_use]
    pub fn delegations(&self) -> &[SignedDelegation] {
        &self.delegations
    }

    /// The caller: the principal its key authenticates.
    #[must_use]
    pub fn sender(&self) -> Principal {
        Principal::of(&self.root)
    }

    /// The key that speaks for the caller at `now`, in nanoseconds since
    /// the Unix epoch: the last one the chain names, when each delegation
    /// is signed by the key before it and none has ended.
    ///
    /// # Errors
    ///
    /// How the chain is [`Broken`].
    pub fn session(&self, now: u64) -> Result<&VerifyingKey, Broken> {
        if self.delegations.len() > Self::MAX_DELEGATIONS {
            return Err(Broken::TooLong);
        }
        self.delegations
            .iter()
            .enumerate()
            .try_fold(&self.root, |delegating, (place, signed)| {
                let delegation = &signed.delegation;
                if !delegating.verify(&delegation.signed(), &signed.signature) {
                    return Err(Broken::Signature(place));
                }
                if delegation.expiration < now {
                    return Err(Broken::Expired(place));
                }
                Ok(&delegation.key)
            })
    }
}

/// A value in a map that [`map_hash`] hashes.
#[derive(Debug, Clone, Copy)]
enum Value<'value> {
    Blob(&'value [u8]),
    Nat(u64),
}

impl Value<'_> {
    /// Its representation-independent hash: a blob's or text's SHA-256,
    /// or a natural number's SHA-256 of its unsigned LEB128.
    fn hash(self) -> [u8; 32] {
        match self {
            Self::Blob(bytes) => Sha256::digest(bytes).into(),
            Self::Nat(number) => Sha256::digest(leb128(number)).into(),
        }
    }
}

/// The representation-independent hash of a map: the SHA-256 of each
/// field's key hash then value hash, the fields in the order of those
/// bytes.
fn map_hash(fields: &[(&str, Value<'_>)]) -> [u8; 32] {
    let mut hashed: Vec<[u8; 64]> = fields
        .iter()
        .map(|(key, value)| {
            let mut pair = [0; 64];
            let (left, right) = pair.split_at_mut(32);
            left.copy_from_slice(&Sha256::digest(key.as_bytes()));
            right.copy_from_slice(&value.hash());
            pair
        })
        .collect();
    hashed.sort_unstable();
    hashed
        .iter()
        .fold(Sha256::new(), sha2::Digest::chain_update)
        .finalize()
        .into()
}

/// `number` in unsigned LEB128: seven bits a byte, the lowest first, each
/// but the last with its top bit set.
fn leb128(number: u64) -> Vec<u8> {
    // A `u64` takes at most ten bytes. Bounding the loop also keeps a
    // mistaken condition from growing the output without end.
    let mut bytes = Vec::with_capacity(10);
    let mut rest = number;
    for _ in 0..10 {
        if rest < 0x80 {
            bytes.push(u8::try_from(rest).unwrap_or_default());
            break;
        }
        bytes.push(u8::try_from((rest | 0x80) & 0xff).unwrap_or_default());
        rest >>= 7;
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::{Broken, Chain, Delegation, SignedDelegation, Value, leb128, map_hash};
    use crate::key::from_hex;
    use crate::{Algorithm, Principal, SigningKey};

    fn key(algorithm: Algorithm, seed: u8) -> SigningKey {
        SigningKey::from_seed(algorithm, [seed; 32])
    }

    #[test]
    fn maps_hash_as_the_internet_computer_hashes_them() {
        // The interface specification's example of a request id.
        let hash = map_hash(&[
            ("request_type", Value::Blob(b"call")),
            ("canister_id", Value::Blob(&[0, 0, 0, 0, 0, 0, 0x04, 0xd2])),
            ("method_name", Value::Blob(b"hello")),
            ("arg", Value::Blob(b"DIDL\x00\xfd*")),
        ]);
        let expected = "8781291c347db32a9d8c10eb62b710fce5a93be676474c42babc74c51858f94b";
        let bytes: Vec<u8> = (0..expected.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(expected.get(at..at + 2).unwrap(), 16).unwrap())
            .collect();
        assert_eq!(hash.as_slice(), bytes, "request id");
        assert_eq!(leb128(0), [0], "zero");
        assert_eq!(leb128(127), [0x7f], "one byte");
        assert_eq!(leb128(128), [0x80, 0x01], "two bytes");
        assert_eq!(leb128(624_485), [0xe5, 0x8e, 0x26], "Wikipedia's");
        assert_eq!(leb128(u64::MAX).len(), 10, "the largest");
    }

    #[test]
    fn a_chain_lets_its_last_key_speak_for_its_root_until_it_ends() {
        let root = key(Algorithm::Ed25519, 1);
        let middle = key(Algorithm::EcdsaP256, 2);
        let session = key(Algorithm::EcdsaP256, 3);
        let first = SignedDelegation::sign(&root, Delegation::new(middle.verifying_key(), 100));
        let second = SignedDelegation::sign(&middle, Delegation::new(session.verifying_key(), 50));
        let chain = Chain::new(root.verifying_key(), vec![first.clone(), second.clone()]);
        assert_eq!(
            chain.sender(),
            Principal::of(&root.verifying_key()),
            "the root's"
        );
        assert_eq!(chain.session(50), Ok(&session.verifying_key()), "the last");
        assert_eq!(chain.session(51), Err(Broken::Expired(1)), "ended");
        assert_eq!(
            chain.session(101),
            Err(Broken::Expired(0)),
            "the first ended"
        );
        let direct = Chain::direct(root.verifying_key());
        assert_eq!(
            direct.session(u64::MAX),
            Ok(&root.verifying_key()),
            "itself"
        );
        let skipped = Chain::new(root.verifying_key(), vec![second.clone()]);
        assert_eq!(
            skipped.session(0),
            Err(Broken::Signature(0)),
            "not the root's"
        );
        let reordered = Chain::new(root.verifying_key(), vec![second, first]);
        assert_eq!(
            reordered.session(0),
            Err(Broken::Signature(0)),
            "out of order"
        );
        let stretched = SignedDelegation::new(
            Delegation::new(middle.verifying_key(), 1000),
            chain.delegations().first().unwrap().signature().clone(),
        );
        let forged = Chain::new(root.verifying_key(), vec![stretched]);
        assert_eq!(forged.session(0), Err(Broken::Signature(0)), "a later end");
    }

    #[test]
    fn a_delegation_covers_what_the_internet_computer_s_agents_sign() {
        // These hashes are what `ic_transport_types::Delegation::signable`
        // (agent-rs 0.50) gives for the same delegations, with no targets
        // and no permissions. The crate is not a dependency because it
        // brings crates with security advisories.
        for algorithm in Algorithm::ALL {
            let theirs = match algorithm {
                Algorithm::Ed25519 => {
                    "8ec7ea5dde64fbc2907b306c8295ea24fc55680d18fb961cc75149ec392755d4"
                }
                Algorithm::EcdsaP256 => {
                    "975ffcf4eece8221b1607137bc6d54e143bcb02b8978209dbca72ea5bc49b398"
                }
                Algorithm::EcdsaSecp256k1 => {
                    "918018fa0659241493464e089a9a547354ba5822b39cc69a6f144db2603ea2a1"
                }
            };
            let session = key(algorithm, 2).verifying_key();
            let ours = Delegation::new(session, 1_800_000_000_000_000_000).signed();
            let hash = ours.strip_prefix(b"\x1Aic-request-auth-delegation".as_slice());
            assert_eq!(hash, from_hex(theirs).as_deref(), "{algorithm}");
        }
    }

    #[test]
    fn a_delegation_signs_as_it_always_has() {
        // Ed25519 signs deterministically, so a change to what a
        // delegation's signature covers changes these bytes; a delegation
        // made by the Internet Computer's agents covers the same.
        let root = key(Algorithm::Ed25519, 1);
        let session = key(Algorithm::Ed25519, 2);
        let delegation = Delegation::new(session.verifying_key(), 1_800_000_000_000_000_000);
        let signed = SignedDelegation::sign(&root, delegation);
        assert_eq!(
            signed.signature().to_string(),
            concat!(
                "ed25519:f2777fd709aa158fba1058871af4c212061df30fa96bd3c2343d73060966528a",
                "77066096e46f0766e463f8092bfa48b1f5d56ed71af96f23075d738852278907",
            ),
            "the signature"
        );
    }

    #[test]
    fn a_chain_holds_at_most_twenty_delegations() {
        let root = key(Algorithm::Ed25519, 1);
        let longest = |count: usize| {
            let link = SignedDelegation::sign(&root, Delegation::new(root.verifying_key(), 10));
            Chain::new(root.verifying_key(), vec![link; count])
        };
        assert_eq!(
            longest(Chain::MAX_DELEGATIONS).session(0),
            Ok(&root.verifying_key()),
            "twenty"
        );
        assert_eq!(
            longest(Chain::MAX_DELEGATIONS.checked_add(1).unwrap()).session(0),
            Err(Broken::TooLong),
            "twenty-one"
        );
    }
}
