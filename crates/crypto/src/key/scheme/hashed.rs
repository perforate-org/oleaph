//! SLH-DSA-SHA2-128 keys (FIPS 205): the stateless hash-based signature,
//! secure as long as SHA-256 is, which a quantum computer does not
//! break. It is the fallback should a flaw be found in ML-DSA's lattices,
//! not an everyday algorithm.
//!
//! Two parameter sets: the fast (`f`) one, for a signer that signs often,
//! which signs in about 7 ms at 17 KiB; and the small (`s`) one, for a
//! long-lived key that signs rarely, which takes about 150 ms for half
//! the size. SHA-2 rather than SHAKE, which is about four times slower
//! here.

use slh_dsa::signature::{Keypair as _, Verifier as _};
use slh_dsa::{Sha2_128f, Sha2_128s};

use crate::key::scheme::attempt::Attempt;

/// An SLH-DSA parameter set this crate signs with.
pub(crate) trait Hashed: slh_dsa::ParameterSet {
    /// The BLAKE3 context a key's three seeds come from. Fixed forever:
    /// changing it changes every key.
    const SEEDS: &'static str;
}

impl Hashed for Sha2_128f {
    const SEEDS: &'static str = "oleaph 2026-12 slh-dsa-sha2-128f seeds";
}

impl Hashed for Sha2_128s {
    const SEEDS: &'static str = "oleaph 2026-12 slh-dsa-sha2-128s seeds";
}

/// The length of each of the three seeds FIPS 205 derives a key from,
/// and of each half of a public key, `PK.seed` and `PK.root`: `n`, the
/// same in both parameter sets. A test checks it.
const N: usize = 16;

/// An SLH-DSA secret key of parameter set `P`.
pub(crate) struct HashedSecret<P: Hashed>(slh_dsa::SigningKey<P>);

// By hand: derived impls would ask the parameter set itself, a marker
// type, to be comparable.
impl<P: Hashed> Clone for HashedSecret<P> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<P: Hashed> PartialEq for HashedSecret<P> {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl<P: Hashed> Eq for HashedSecret<P> {}

impl<P: Hashed> HashedSecret<P> {
    /// The key whose secret is `seed`: FIPS 205's `SK.seed`, `SK.prf`
    /// and `PK.seed` are BLAKE3's output for it, in that order, and
    /// `slh_keygen_internal` is FIPS 205's `KeyGen_internal`.
    pub(crate) fn from_seed(seed: [u8; 32]) -> Self {
        let mut seeds = zeroize::Zeroizing::new([0; 3 * N]);
        blake3::Hasher::new_derive_key(P::SEEDS)
            .update(&seed)
            .finalize_xof()
            .fill(seeds.as_mut_slice());
        let (sk_seed, rest) = seeds.split_at(N);
        let (sk_prf, pk_seed) = rest.split_at(N);
        Self(slh_dsa::SigningKey::slh_keygen_internal(
            sk_seed, sk_prf, pk_seed,
        ))
    }

    pub(crate) fn public(&self) -> HashedPublic<P> {
        HashedPublic::new(self.0.verifying_key())
    }

    /// The key as FIPS 205 encodes it, and PKCS #8 holds it: `SK.seed`,
    /// `SK.prf`, `PK.seed`, `PK.root`. The bytes are as secret as the key.
    pub(crate) fn to_bytes(&self) -> zeroize::Zeroizing<Vec<u8>> {
        zeroize::Zeroizing::new(self.0.to_vec())
    }

    /// `slh_sign` of `message`, with an empty context and `attempt`'s
    /// randomness.
    pub(crate) fn sign(&self, attempt: &Attempt, message: &[u8]) -> Option<Box<[u8]>> {
        let noise = attempt.noise().and_then(|noise| noise.first_chunk::<N>());
        self.0
            .try_sign_with_context(message, &[], noise.map(<[u8; N]>::as_slice))
            .ok()
            .map(|signature| signature.to_vec().into_boxed_slice())
    }
}

/// An SLH-DSA public key of parameter set `P`, with its encoding.
pub(crate) struct HashedPublic<P: Hashed> {
    key: slh_dsa::VerifyingKey<P>,
    encoded: Box<[u8]>,
}

impl<P: Hashed> Clone for HashedPublic<P> {
    fn clone(&self) -> Self {
        Self {
            key: self.key.clone(),
            encoded: self.encoded.clone(),
        }
    }
}

/// Two keys are the same when their encodings are.
impl<P: Hashed> PartialEq for HashedPublic<P> {
    fn eq(&self, other: &Self) -> bool {
        self.encoded == other.encoded
    }
}

impl<P: Hashed> Eq for HashedPublic<P> {}

impl<P: Hashed> std::hash::Hash for HashedPublic<P> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.encoded.hash(state);
    }
}

impl<P: Hashed> HashedPublic<P> {
    fn new(key: slh_dsa::VerifyingKey<P>) -> Self {
        let encoded = key.to_vec().into_boxed_slice();
        Self { key, encoded }
    }

    /// The key encoded as `bytes`: any string of the right length is one.
    pub(crate) fn from_bytes(bytes: &[u8]) -> Option<Self> {
        slh_dsa::VerifyingKey::try_from(bytes).ok().map(Self::new)
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.encoded
    }

    /// Whether `signature` is this key's over `message`.
    pub(crate) fn verify(&self, message: &[u8], signature: &[u8]) -> bool {
        slh_dsa::Signature::<P>::try_from(signature)
            .is_ok_and(|decoded| self.key.verify(message, &decoded).is_ok())
    }
}

#[cfg(test)]
mod tests {
    use pkcs8::{DecodePrivateKey as _, DecodePublicKey as _};
    use slh_dsa::signature::Keypair as _;

    use crate::{Algorithm, Signature, SigningKey};

    #[test]
    fn keys_equal_only_their_own() {
        type Secret = super::HashedSecret<slh_dsa::Sha2_128f>;
        let one = Secret::from_seed([1; 32]);
        let two = Secret::from_seed([2; 32]);
        assert!(one == one.clone(), "a secret");
        assert!(one != two, "another secret");
        assert!(
            one.public() == Secret::from_seed([1; 32]).public(),
            "a public key"
        );
        assert!(one.public() != two.public(), "another public key");
    }

    #[test]
    fn a_public_key_is_two_of_n() {
        for algorithm in [Algorithm::SlhDsaSha2_128f, Algorithm::SlhDsaSha2_128s] {
            assert_eq!(
                Some(super::N),
                algorithm.public_len().checked_div(2),
                "{algorithm}'s n"
            );
        }
    }

    #[test]
    fn keys_sign_check_and_encode_as_fips_205_says() {
        checks_as_fips_205_says::<slh_dsa::Sha2_128f>(Algorithm::SlhDsaSha2_128f, 17088);
        checks_as_fips_205_says::<slh_dsa::Sha2_128s>(Algorithm::SlhDsaSha2_128s, 7856);
    }

    fn checks_as_fips_205_says<P: super::Hashed>(algorithm: Algorithm, len: usize) {
        let secret = SigningKey::from_seed(algorithm, [1; 32]);
        let public = secret.verifying_key();
        let signature = secret.sign(b"message");
        assert_eq!(signature.as_bytes().len(), len, "{algorithm} length");
        assert_ne!(secret.sign(b"message"), signature, "never twice alike");
        let repeatable = secret.clone().repeatable();
        assert_eq!(
            repeatable.sign(b"message"),
            repeatable.sign(b"message"),
            "unless told to"
        );
        assert!(public.verify(b"message", &signature), "own");
        assert!(!public.verify(b"other", &signature), "another message");
        let other = SigningKey::from_seed(algorithm, [2; 32]);
        assert_ne!(other, secret, "another seed");
        assert!(
            !other.verifying_key().verify(b"message", &signature),
            "another key"
        );
        let mut damaged = signature.as_bytes().to_vec();
        if let Some(byte) = damaged.last_mut() {
            *byte ^= 1;
        }
        let damaged = Signature::from_parts(algorithm, &damaged).unwrap();
        assert!(!public.verify(b"message", &damaged), "damaged");

        let read = slh_dsa::SigningKey::<P>::from_pkcs8_der(&secret.to_pkcs8()).unwrap();
        assert_eq!(read.verifying_key().to_vec(), public.as_bytes(), "PKCS #8");
        let spki = slh_dsa::VerifyingKey::<P>::from_public_key_der(&public.to_spki()).unwrap();
        assert_eq!(spki.to_vec(), public.as_bytes(), "SPKI");
        let theirs = slh_dsa::signature::Signer::sign(&read, b"message");
        assert_eq!(
            theirs.to_vec(),
            repeatable.sign(b"message").as_bytes(),
            "the crate's own bytes"
        );
    }
}
