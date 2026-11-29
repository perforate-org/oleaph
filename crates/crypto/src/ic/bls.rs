//! BLS signatures on BLS12-381 as the Internet Computer's subnets make
//! them: signatures in G1, public keys in G2, ciphersuite
//! `BLS_SIG_BLS12381G1_XMD:SHA-256_SSWU_RO_NUL_`.

use core::ops::Neg;

use bls12_381::hash_to_curve::{ExpandMsgXmd, HashToCurve};
use bls12_381::{G1Affine, G1Projective, G2Affine, G2Prepared, Gt, multi_miller_loop};

/// The ciphersuite's domain separation tag.
const DST: &[u8] = b"BLS_SIG_BLS12381G1_XMD:SHA-256_SSWU_RO_NUL_";

/// What comes before a subnet's or the root's 96-byte key in its DER
/// encoding: the algorithm OID 1.3.6.1.4.1.44668.5.3.1.2.1 and the curve
/// OID 1.3.6.1.4.1.44668.5.3.2.1.
const DER_PREFIX: [u8; 37] = [
    0x30, 0x81, 0x82, 0x30, 0x1d, 0x06, 0x0d, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x82, 0xdc, 0x7c, 0x05,
    0x03, 0x01, 0x02, 0x01, 0x06, 0x0c, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x82, 0xdc, 0x7c, 0x05, 0x03,
    0x02, 0x01, 0x03, 0x61, 0x00,
];

/// A subnet's, or the root's, public key: a point of G2 that is not the
/// identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BlsKey {
    point: G2Affine,
}

impl BlsKey {
    /// The key whose compressed point is `bytes`, if it is a valid key.
    pub(crate) fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let bytes: &[u8; 96] = bytes.try_into().ok()?;
        Option::<G2Affine>::from(G2Affine::from_compressed(bytes))
            .filter(|point| !bool::from(point.is_identity()))
            .map(|point| Self { point })
    }

    /// A valid key that no subnet uses: the generator of G2.
    pub(crate) fn fallback() -> Self {
        Self {
            point: G2Affine::generator(),
        }
    }

    /// The key in its DER encoding.
    pub(crate) fn from_der(der: &[u8]) -> Option<Self> {
        Self::from_bytes(der.strip_prefix(DER_PREFIX.as_slice())?)
    }

    /// The key's DER encoding.
    pub(crate) fn to_der(self) -> Vec<u8> {
        let mut der = DER_PREFIX.to_vec();
        der.extend(self.point.to_compressed());
        der
    }

    /// Whether `signature`, a compressed point of G1, signs `message`.
    pub(crate) fn verifies(&self, message: &[u8], signature: &[u8]) -> bool {
        let Ok(signature) = <&[u8; 48]>::try_from(signature) else {
            return false;
        };
        let Some(signature) = Option::<G1Affine>::from(G1Affine::from_compressed(signature)) else {
            return false;
        };
        let hashed = G1Affine::from(<G1Projective as HashToCurve<
            ExpandMsgXmd<sha2_bls::Sha256>,
        >>::hash_to_curve([message], DST));
        // e(signature, g2) = e(H(message), key), as one product that must
        // be the identity.
        let product = multi_miller_loop(&[
            (
                &signature,
                &G2Prepared::from(Neg::neg(G2Affine::generator())),
            ),
            (&hashed, &G2Prepared::from(self.point)),
        ]);
        product.final_exponentiation() == Gt::identity()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use core::ops::Mul;

    use bls12_381::hash_to_curve::{ExpandMsgXmd, HashToCurve};
    use bls12_381::{G1Affine, G1Projective, G2Affine, Scalar};

    use super::{BlsKey, DST};

    /// A key made from `secret`, and a way to sign with it, for tests.
    pub(crate) struct TestSigner {
        secret: Scalar,
    }

    impl TestSigner {
        pub(crate) fn new(secret: u64) -> Self {
            Self {
                secret: Scalar::from(secret),
            }
        }

        pub(crate) fn key(&self) -> BlsKey {
            BlsKey::from_bytes(
                &G2Affine::from(Mul::mul(G2Affine::generator(), self.secret)).to_compressed(),
            )
            .unwrap()
        }

        pub(crate) fn root(&self) -> crate::ic::RootKey {
            crate::ic::RootKey::from_der(&self.key().to_der()).unwrap()
        }

        pub(crate) fn sign(&self, message: &[u8]) -> Vec<u8> {
            let hashed =
                <G1Projective as HashToCurve<ExpandMsgXmd<sha2_bls::Sha256>>>::hash_to_curve(
                    [message],
                    DST,
                );
            G1Affine::from(Mul::mul(hashed, self.secret))
                .to_compressed()
                .to_vec()
        }
    }

    pub(crate) fn decode(hex: &str) -> Vec<u8> {
        hex.as_bytes()
            .chunks(2)
            .map(|pair| u8::from_str_radix(str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect()
    }

    /// The Internet Computer's root key.
    pub(crate) const MAINNET: &str = concat!(
        "814c0e6ec71fab583b08bd81373c255c3c371b2e84863c98a4f1e08b74235d14",
        "fb5d9c0cd546d9685f913a0c0b2cc5341583bf4b4392e467db96d65b9bb4cb71",
        "7112f8472e0d5a4d14505ffd7484b01291091c5f87b98883463f98091a0baaae",
    );

    // Vectors from agent-rs, by way of DFINITY's ic-verify-bls-signature
    // tests (Apache-2.0): two state roots, each signed by its key.
    const SIGNATURE_A: &str = "ace9fcdd9bc977e05d6328f889dc4e7c99114c737a494653cb27a1f55c06f4555e0f160980af5ead098acc195010b2f7";
    const MESSAGE_A: &str = "0d69632d73746174652d726f6f74e6c01e909b4923345ce5970962bcfe3004bfd8474a21dae28f50692502f46d90";
    const SIGNATURE_B: &str = "89a2be21b5fa8ac9fab1527e041327ce899d7da971436a1f2165393947b4d942365bfe5488710e61a619ba48388a21b1";
    const MESSAGE_B: &str = "0d69632d73746174652d726f6f74b294b418b11ebe5dd7dd1dcb099e4e0372b9a42aef7a7a37fb4f25667d705ea9";
    const KEY_B: &str = concat!(
        "9933e1f89e8a3c4d7fdcccdbd518089e2bd4d8180a261f18d9c247a52768ebce",
        "98dc7328a39814a8f911086a1dd50cbe015e2a53b7bf78b55288893daa15c346",
        "640e8831d72a12bdedd979d28470c34823b8d1c3f4795d9c3984a247132e94fe",
    );

    #[test]
    fn the_internet_computer_s_signatures_verify() {
        let a = BlsKey::from_bytes(&decode(MAINNET)).unwrap();
        let b = BlsKey::from_bytes(&decode(KEY_B)).unwrap();
        assert!(a.verifies(&decode(MESSAGE_A), &decode(SIGNATURE_A)), "a");
        assert!(b.verifies(&decode(MESSAGE_B), &decode(SIGNATURE_B)), "b");
        assert!(
            !a.verifies(&decode(MESSAGE_A), &decode(SIGNATURE_B)),
            "another signature"
        );
        assert!(
            !a.verifies(&decode(MESSAGE_B), &decode(SIGNATURE_A)),
            "another message"
        );
        assert!(
            !b.verifies(&decode(MESSAGE_A), &decode(SIGNATURE_A)),
            "another key"
        );
    }

    #[test]
    fn malformed_signatures_and_keys_are_refused() {
        let key = BlsKey::from_bytes(&decode(MAINNET)).unwrap();
        let mut off_curve = decode(SIGNATURE_A);
        *off_curve.last_mut().unwrap() ^= 1;
        assert!(!key.verifies(&decode(MESSAGE_A), &off_curve), "not a point");
        assert!(
            !key.verifies(&decode(MESSAGE_A), &decode(SIGNATURE_A)[1..]),
            "short"
        );
        let mut bad_key = decode(MAINNET);
        *bad_key.last_mut().unwrap() ^= 1;
        assert_eq!(BlsKey::from_bytes(&bad_key), None, "not a point");
        assert_eq!(BlsKey::from_bytes(&decode(MAINNET)[1..]), None, "short");
        let identity = G2Affine::identity().to_compressed();
        assert_eq!(BlsKey::from_bytes(&identity), None, "the identity");
    }

    #[test]
    fn keys_read_back_from_der() {
        let key = BlsKey::from_bytes(&decode(MAINNET)).unwrap();
        let der = key.to_der();
        assert_eq!(der.len(), 133, "length");
        assert_eq!(BlsKey::from_der(&der), Some(key), "read back");
        assert_eq!(BlsKey::from_der(&der[1..]), None, "truncated prefix");
        assert_eq!(BlsKey::from_der(&decode(MAINNET)), None, "no prefix");
    }

    #[test]
    fn test_signers_sign_as_the_ciphersuite_says() {
        let signer = TestSigner::new(7);
        let signature = signer.sign(b"message");
        assert!(signer.key().verifies(b"message", &signature), "signed");
        assert!(
            !signer.key().verifies(b"massage", &signature),
            "another message"
        );
        assert!(
            !TestSigner::new(8).key().verifies(b"message", &signature),
            "another key"
        );
    }
}
