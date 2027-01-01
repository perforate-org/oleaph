//! The two DER structures TLS needs for a key, written and read byte for
//! byte: each algorithm's keys have one encoding of a fixed length, so a
//! parser is a prefix check.
//!
//! ```text
//! Ed25519 SubjectPublicKeyInfo (RFC 8410)  30 2a 30 05 06 03 2b 65 70 03 21 00 | key [32]
//! Ed25519 OneAsymmetricKey v1 (RFC 8410)   30 2e 02 01 00 30 05 06 03 2b 65 70 04 22 04 20 | seed [32]
//! ```
//!
//! An ECDSA key's (RFC 5480) names the curve after `id-ecPublicKey`, and
//! holds the point uncompressed; its private key (RFC 5915) holds the
//! scalar, then the point:
//!
//! ```text
//! P-256 SubjectPublicKeyInfo      30 59 30 13 06 07 2a 86 48 ce 3d 02 01 06 08 2a 86 48 ce 3d 03 01 07 03 42 00 | point [65]
//! secp256k1 SubjectPublicKeyInfo  30 56 30 10 06 07 2a 86 48 ce 3d 02 01 06 05 2b 81 04 00 0a 03 42 00 | point [65]
//! P-256 PKCS #8                   30 81 87 02 01 00 30 13 <the two OIDs> 04 6d 30 6b 02 01 01 04 20 | scalar [32] | a1 44 03 42 00 | point [65]
//! secp256k1 PKCS #8               30 81 84 02 01 00 30 10 <the two OIDs> 04 6d 30 6b 02 01 01 04 20 | scalar [32] | a1 44 03 42 00 | point [65]
//! ```
//!
//! An ML-DSA-65 key's (RFC 9881) names `id-ml-dsa-65`, with no
//! parameters; its private key is the seed form, the 32-byte `ξ` that
//! FIPS 204 derives the key from:
//!
//! ```text
//! ML-DSA-65 SubjectPublicKeyInfo  30 82 07 b2 30 0b 06 09 60 86 48 01 65 03 04 03 12 03 82 07 a1 00 | key [1952]
//! ML-DSA-65 PKCS #8               30 34 02 01 00 30 0b 06 09 60 86 48 01 65 03 04 03 12 04 22 80 20 | seed [32]
//! ML-DSA-87 SubjectPublicKeyInfo  30 82 0a 32 30 0b 06 09 60 86 48 01 65 03 04 03 13 03 82 0a 21 00 | key [2592]
//! ML-DSA-87 PKCS #8               30 34 02 01 00 30 0b 06 09 60 86 48 01 65 03 04 03 13 04 22 80 20 | seed [32]
//! ```
//!
//! A composite ML-DSA-65 and Ed25519 key's (RFC 10073) names
//! `id-MLDSA65-Ed25519-SHA512`, with no parameters; its private key is
//! the ML-DSA seed, then the Ed25519 seed:
//!
//! ```text
//! composite SubjectPublicKeyInfo  30 82 07 d1 30 0a 06 08 2b 06 01 05 05 07 06 30 03 82 07 c1 00 | ML-DSA key [1952] | Ed25519 key [32]
//! composite PKCS #8               30 51 02 01 00 30 0a 06 08 2b 06 01 05 05 07 06 30 04 40 | ML-DSA seed [32] | Ed25519 seed [32]
//! ```
//!
//! An SLH-DSA-SHA2-128f key's (RFC 9909) names `id-slh-dsa-sha2-128f`
//! (`15`), and an SLH-DSA-SHA2-128s key's `id-slh-dsa-sha2-128s` (`14`),
//! with no parameters; its private key is FIPS 205's, `SK.seed`, `SK.prf`,
//! `PK.seed` and `PK.root`:
//!
//! ```text
//! SLH-DSA SubjectPublicKeyInfo    30 30 30 0b 06 09 60 86 48 01 65 03 04 03 15 03 21 00 | key [32]
//! SLH-DSA PKCS #8                 30 52 02 01 00 30 0b 06 09 60 86 48 01 65 03 04 03 15 04 40 | key [64]
//! ```

use crate::Algorithm;

/// The bytes of an Ed25519 `SubjectPublicKeyInfo` before the key.
const ED25519_SPKI: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];

/// The bytes of an Ed25519 PKCS #8 private key before the seed.
const ED25519_PKCS8: [u8; 16] = [
    0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
];

/// The bytes of a P-256 `SubjectPublicKeyInfo` before the point.
const P256_SPKI: [u8; 26] = [
    0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a,
    0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
];

/// The bytes of a secp256k1 `SubjectPublicKeyInfo` before the point.
const SECP256K1_SPKI: [u8; 23] = [
    0x30, 0x56, 0x30, 0x10, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x05, 0x2b,
    0x81, 0x04, 0x00, 0x0a, 0x03, 0x42, 0x00,
];

/// The bytes of a P-256 PKCS #8 private key before the scalar.
const P256_PKCS8: [u8; 36] = [
    0x30, 0x81, 0x87, 0x02, 0x01, 0x00, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02,
    0x01, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x04, 0x6d, 0x30, 0x6b, 0x02,
    0x01, 0x01, 0x04, 0x20,
];

/// The bytes of a secp256k1 PKCS #8 private key before the scalar.
const SECP256K1_PKCS8: [u8; 33] = [
    0x30, 0x81, 0x84, 0x02, 0x01, 0x00, 0x30, 0x10, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02,
    0x01, 0x06, 0x05, 0x2b, 0x81, 0x04, 0x00, 0x0a, 0x04, 0x6d, 0x30, 0x6b, 0x02, 0x01, 0x01, 0x04,
    0x20,
];

/// The bytes of an ML-DSA-65 `SubjectPublicKeyInfo` before the key.
const ML_DSA_65_SPKI: [u8; 22] = [
    0x30, 0x82, 0x07, 0xb2, 0x30, 0x0b, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03,
    0x12, 0x03, 0x82, 0x07, 0xa1, 0x00,
];

/// The bytes of an ML-DSA-65 PKCS #8 private key before the seed: the
/// `seed` choice, context tag 0, of RFC 9881's private key.
const ML_DSA_65_PKCS8: [u8; 22] = [
    0x30, 0x34, 0x02, 0x01, 0x00, 0x30, 0x0b, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04,
    0x03, 0x12, 0x04, 0x22, 0x80, 0x20,
];

/// The bytes of an ML-DSA-87 `SubjectPublicKeyInfo` before the key.
const ML_DSA_87_SPKI: [u8; 22] = [
    0x30, 0x82, 0x0a, 0x32, 0x30, 0x0b, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03,
    0x13, 0x03, 0x82, 0x0a, 0x21, 0x00,
];

/// The bytes of an ML-DSA-87 PKCS #8 private key before the seed, as
/// for ML-DSA-65.
const ML_DSA_87_PKCS8: [u8; 22] = [
    0x30, 0x34, 0x02, 0x01, 0x00, 0x30, 0x0b, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04,
    0x03, 0x13, 0x04, 0x22, 0x80, 0x20,
];

/// The bytes of a composite ML-DSA-65 and Ed25519 `SubjectPublicKeyInfo`
/// before the key.
const ML_DSA_65_ED25519_SPKI: [u8; 21] = [
    0x30, 0x82, 0x07, 0xd1, 0x30, 0x0a, 0x06, 0x08, 0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x06, 0x30,
    0x03, 0x82, 0x07, 0xc1, 0x00,
];

/// The bytes of a composite ML-DSA-65 and Ed25519 PKCS #8 private key
/// before the two seeds.
const ML_DSA_65_ED25519_PKCS8: [u8; 19] = [
    0x30, 0x51, 0x02, 0x01, 0x00, 0x30, 0x0a, 0x06, 0x08, 0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x06,
    0x30, 0x04, 0x40,
];

/// The bytes of an SLH-DSA-SHA2-128f `SubjectPublicKeyInfo` before the
/// key.
const SLH_DSA_SHA2_128F_SPKI: [u8; 18] = [
    0x30, 0x30, 0x30, 0x0b, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03, 0x15, 0x03,
    0x21, 0x00,
];

/// The bytes of an SLH-DSA-SHA2-128f PKCS #8 private key before the key.
const SLH_DSA_SHA2_128F_PKCS8: [u8; 20] = [
    0x30, 0x52, 0x02, 0x01, 0x00, 0x30, 0x0b, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04,
    0x03, 0x15, 0x04, 0x40,
];

/// The bytes of an SLH-DSA-SHA2-128s `SubjectPublicKeyInfo` before the
/// key.
const SLH_DSA_SHA2_128S_SPKI: [u8; 18] = [
    0x30, 0x30, 0x30, 0x0b, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03, 0x14, 0x03,
    0x21, 0x00,
];

/// The bytes of an SLH-DSA-SHA2-128s PKCS #8 private key before the key.
const SLH_DSA_SHA2_128S_PKCS8: [u8; 20] = [
    0x30, 0x52, 0x02, 0x01, 0x00, 0x30, 0x0b, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04,
    0x03, 0x14, 0x04, 0x40,
];

/// The bytes of an ECDSA private key between the scalar and the point:
/// the point, as an explicitly tagged bit string.
const ECDSA_PKCS8_POINT: [u8; 5] = [0xa1, 0x44, 0x03, 0x42, 0x00];

const fn spki_prefix(algorithm: Algorithm) -> &'static [u8] {
    match algorithm {
        Algorithm::Ed25519 => &ED25519_SPKI,
        Algorithm::EcdsaP256 => &P256_SPKI,
        Algorithm::EcdsaSecp256k1 => &SECP256K1_SPKI,
        Algorithm::MlDsa65 => &ML_DSA_65_SPKI,
        Algorithm::MlDsa65Ed25519 => &ML_DSA_65_ED25519_SPKI,
        Algorithm::SlhDsaSha2_128f => &SLH_DSA_SHA2_128F_SPKI,
        Algorithm::MlDsa87 => &ML_DSA_87_SPKI,
        Algorithm::SlhDsaSha2_128s => &SLH_DSA_SHA2_128S_SPKI,
    }
}

/// The `SubjectPublicKeyInfo` of the `algorithm` public key `key`.
pub(crate) fn spki(algorithm: Algorithm, key: &[u8]) -> Vec<u8> {
    [spki_prefix(algorithm), key].concat()
}

/// The algorithm and the key bytes in `spki`, or `None` when `spki` is
/// anything but what [`spki`] writes for a key of the right length.
pub(crate) fn spki_key(spki: &[u8]) -> Option<(Algorithm, &[u8])> {
    Algorithm::ALL.into_iter().find_map(|algorithm| {
        let key = spki.strip_prefix(spki_prefix(algorithm))?;
        (key.len() == algorithm.public_len()).then_some((algorithm, key))
    })
}

/// The PKCS #8 encoding of the `algorithm` key whose secret is `secret`
/// and whose public key is `public`: an Ed25519 or ML-DSA key holds its
/// seed alone, a composite its two seeds, an SLH-DSA key its FIPS 205
/// encoding, an ECDSA key its scalar and its point.
pub(crate) fn pkcs8(algorithm: Algorithm, secret: &[u8], public: &[u8]) -> Vec<u8> {
    match algorithm {
        Algorithm::Ed25519 => [ED25519_PKCS8.as_slice(), secret].concat(),
        Algorithm::EcdsaP256 => {
            [P256_PKCS8.as_slice(), secret, &ECDSA_PKCS8_POINT, public].concat()
        }
        Algorithm::EcdsaSecp256k1 => [
            SECP256K1_PKCS8.as_slice(),
            secret,
            &ECDSA_PKCS8_POINT,
            public,
        ]
        .concat(),
        Algorithm::MlDsa65 => [ML_DSA_65_PKCS8.as_slice(), secret].concat(),
        Algorithm::MlDsa65Ed25519 => [ML_DSA_65_ED25519_PKCS8.as_slice(), secret].concat(),
        Algorithm::SlhDsaSha2_128f => [SLH_DSA_SHA2_128F_PKCS8.as_slice(), secret].concat(),
        Algorithm::MlDsa87 => [ML_DSA_87_PKCS8.as_slice(), secret].concat(),
        Algorithm::SlhDsaSha2_128s => [SLH_DSA_SHA2_128S_PKCS8.as_slice(), secret].concat(),
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{pkcs8, spki, spki_key};
    use crate::Algorithm;

    #[test]
    fn the_encodings_have_their_fixed_lengths() {
        assert_eq!(spki(Algorithm::Ed25519, &[7; 32]).len(), 44, "SPKI");
        let private = pkcs8(Algorithm::Ed25519, &[7; 32], &[]);
        assert_eq!(private.len(), 48, "PKCS #8");
        assert_eq!(private.get(16..), Some([7; 32].as_slice()), "seed last");
        let lengths = [
            (Algorithm::EcdsaP256, 91, 138),
            (Algorithm::EcdsaSecp256k1, 88, 135),
        ];
        for (algorithm, spki_len, pkcs8_len) in lengths {
            assert_eq!(
                spki(algorithm, &[4; 65]).len(),
                spki_len,
                "{algorithm} SPKI"
            );
            assert_eq!(
                pkcs8(algorithm, &[7; 32], &[4; 65]).len(),
                pkcs8_len,
                "{algorithm} PKCS #8"
            );
        }
        assert_eq!(
            spki(Algorithm::MlDsa65, &[7; 1952]).len(),
            1974,
            "ML-DSA SPKI"
        );
        assert_eq!(
            pkcs8(Algorithm::MlDsa65, &[7; 32], &[]).len(),
            54,
            "ML-DSA PKCS #8"
        );
        assert_eq!(
            spki(Algorithm::MlDsa65Ed25519, &[7; 1984]).len(),
            2005,
            "composite SPKI"
        );
        assert_eq!(
            pkcs8(Algorithm::MlDsa65Ed25519, &[7; 64], &[]).len(),
            83,
            "composite PKCS #8"
        );
        assert_eq!(
            spki(Algorithm::SlhDsaSha2_128f, &[7; 32]).len(),
            50,
            "SLH-DSA SPKI"
        );
        assert_eq!(
            pkcs8(Algorithm::SlhDsaSha2_128f, &[7; 64], &[]).len(),
            84,
            "SLH-DSA PKCS #8"
        );
        assert_eq!(
            spki(Algorithm::MlDsa87, &[7; 2592]).len(),
            2614,
            "ML-DSA-87 SPKI"
        );
        assert_eq!(
            pkcs8(Algorithm::MlDsa87, &[7; 32], &[]).len(),
            54,
            "ML-DSA-87 PKCS #8"
        );
        assert_eq!(
            spki(Algorithm::SlhDsaSha2_128s, &[7; 32]).len(),
            50,
            "SLH-DSA-128s SPKI"
        );
        assert_eq!(
            pkcs8(Algorithm::SlhDsaSha2_128s, &[7; 64], &[]).len(),
            84,
            "SLH-DSA-128s PKCS #8"
        );
    }

    proptest! {
        #[test]
        fn keys_roundtrip(key in any::<[u8; 32]>()) {
            let encoded = spki(Algorithm::Ed25519, &key);
            prop_assert_eq!(spki_key(&encoded), Some((Algorithm::Ed25519, key.as_slice())));
        }

        #[test]
        fn anything_else_is_rejected(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
            if let Some((algorithm, key)) = spki_key(&bytes) {
                prop_assert_eq!(spki(algorithm, key), bytes);
            }
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::{spki, spki_key};
    use crate::Algorithm;

    /// Parsing never panics, and accepts exactly what [`spki`] writes.
    #[kani::proof]
    #[kani::unwind(50)]
    fn spki_parsing_is_total_and_exact() {
        let bytes: [u8; 46] = kani::any();
        let len: usize = kani::any_where(|len| *len <= bytes.len());
        if let Some(input) = bytes.get(..len)
            && let Some((algorithm, key)) = spki_key(input)
        {
            assert!(key.len() == algorithm.public_len(), "full length");
            assert!(
                spki(algorithm, key) == input,
                "only canonical encodings parse"
            );
        }
    }

    /// Every key survives the encoding.
    #[kani::proof]
    #[kani::unwind(50)]
    fn spki_roundtrips() {
        let key: [u8; 32] = kani::any();
        let encoded = spki(Algorithm::Ed25519, &key);
        assert!(
            spki_key(&encoded) == Some((Algorithm::Ed25519, key.as_slice())),
            "roundtrip"
        );
    }
}
