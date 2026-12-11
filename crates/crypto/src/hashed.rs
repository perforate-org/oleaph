//! SLH-DSA-SHA2-128f keys (FIPS 205): the stateless hash-based signature,
//! secure as long as SHA-256 is, which a quantum computer does not
//! break. It is the fallback should a flaw be found in ML-DSA's lattices,
//! not an everyday algorithm: its signatures are 17 KiB and take
//! milliseconds to make.
//!
//! The fast (`f`) parameter set rather than the small (`s`) one, because
//! a replica signs every vote: `f` signs in about 7 ms where `s` takes
//! about 150 ms, at twice the size. SHA-2 rather than SHAKE, which is
//! about four times slower here.

use slh_dsa::Sha2_128f;
use slh_dsa::signature::{Keypair as _, Signer as _, Verifier as _};

use crate::Algorithm;

/// The length of a public key: `PK.seed`, then `PK.root`.
const PUBLIC_LEN: usize = Algorithm::SlhDsaSha2_128f.public_len();

/// The length of each of the three seeds FIPS 205 derives a key from,
/// and of each half of a public key: `n`. A test checks it.
const N: usize = 16;

/// An SLH-DSA-SHA2-128f secret key.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct HashedSecret(slh_dsa::SigningKey<Sha2_128f>);

impl HashedSecret {
    /// The key whose secret is `seed`: FIPS 205's `SK.seed`, `SK.prf`
    /// and `PK.seed` are BLAKE3's output for it, in that order, and
    /// `slh_keygen_internal` is FIPS 205's `KeyGen_internal`.
    pub(crate) fn from_seed(seed: [u8; 32]) -> Self {
        let mut seeds = zeroize::Zeroizing::new([0; 3 * N]);
        blake3::Hasher::new_derive_key("oleaph 2026-12 slh-dsa-sha2-128f seeds")
            .update(&seed)
            .finalize_xof()
            .fill(seeds.as_mut_slice());
        let (sk_seed, rest) = seeds.split_at(N);
        let (sk_prf, pk_seed) = rest.split_at(N);
        Self(slh_dsa::SigningKey::slh_keygen_internal(
            sk_seed, sk_prf, pk_seed,
        ))
    }

    pub(crate) fn public(&self) -> HashedPublic {
        HashedPublic::new(self.0.verifying_key())
    }

    /// The key as FIPS 205 encodes it, and PKCS #8 holds it: `SK.seed`,
    /// `SK.prf`, `PK.seed`, `PK.root`. The bytes are as secret as the key.
    pub(crate) fn to_bytes(&self) -> zeroize::Zeroizing<Vec<u8>> {
        zeroize::Zeroizing::new(self.0.to_vec())
    }

    /// The deterministic `slh_sign` of `message`, with an empty context.
    pub(crate) fn sign(&self, message: &[u8]) -> Box<[u8]> {
        self.0.sign(message).to_vec().into_boxed_slice()
    }
}

/// An SLH-DSA-SHA2-128f public key, with its encoding.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct HashedPublic {
    key: slh_dsa::VerifyingKey<Sha2_128f>,
    encoded: [u8; PUBLIC_LEN],
}

impl HashedPublic {
    fn new(key: slh_dsa::VerifyingKey<Sha2_128f>) -> Self {
        let encoded = key.to_bytes().into();
        Self { key, encoded }
    }

    /// The key encoded as `bytes`: any string of the right length is one.
    pub(crate) fn from_bytes(bytes: &[u8]) -> Option<Self> {
        slh_dsa::VerifyingKey::try_from(bytes).ok().map(Self::new)
    }

    pub(crate) const fn as_bytes(&self) -> &[u8] {
        &self.encoded
    }

    /// Whether `signature` is this key's over `message`.
    pub(crate) fn verify(&self, message: &[u8], signature: &[u8]) -> bool {
        slh_dsa::Signature::<Sha2_128f>::try_from(signature)
            .is_ok_and(|decoded| self.key.verify(message, &decoded).is_ok())
    }
}

#[cfg(test)]
mod tests {
    use pkcs8::{DecodePrivateKey as _, DecodePublicKey as _};
    use slh_dsa::signature::Keypair as _;

    use crate::{Algorithm, Signature, SigningKey};

    #[test]
    fn a_public_key_is_two_of_n() {
        assert_eq!(Some(super::N), super::PUBLIC_LEN.checked_div(2), "n");
    }

    #[test]
    fn keys_sign_check_and_encode_as_fips_205_says() {
        let secret = SigningKey::from_seed(Algorithm::SlhDsaSha2_128f, [1; 32]);
        let public = secret.verifying_key();
        let signature = secret.sign(b"message");
        assert_eq!(signature.as_bytes().len(), 17088, "length");
        assert_eq!(secret.sign(b"message"), signature, "deterministic");
        assert!(public.verify(b"message", &signature), "own");
        assert!(!public.verify(b"other", &signature), "another message");
        let other = SigningKey::from_seed(Algorithm::SlhDsaSha2_128f, [2; 32]);
        assert_ne!(other, secret, "another seed");
        assert!(
            !other.verifying_key().verify(b"message", &signature),
            "another key"
        );
        let mut damaged = signature.as_bytes().to_vec();
        if let Some(byte) = damaged.last_mut() {
            *byte ^= 1;
        }
        let damaged = Signature::from_parts(Algorithm::SlhDsaSha2_128f, &damaged).unwrap();
        assert!(!public.verify(b"message", &damaged), "damaged");

        let read =
            slh_dsa::SigningKey::<slh_dsa::Sha2_128f>::from_pkcs8_der(&secret.to_pkcs8()).unwrap();
        assert_eq!(read.verifying_key().to_vec(), public.as_bytes(), "PKCS #8");
        let spki =
            slh_dsa::VerifyingKey::<slh_dsa::Sha2_128f>::from_public_key_der(&public.to_spki())
                .unwrap();
        assert_eq!(spki.to_vec(), public.as_bytes(), "SPKI");
        let theirs = slh_dsa::signature::Signer::sign(&read, b"message");
        assert_eq!(
            theirs.to_vec(),
            signature.as_bytes(),
            "the crate's own bytes"
        );
    }
}
