//! The signature algorithms OleaphDB knows, and their fixed parameters.

use std::fmt;

/// The length of an uncompressed SEC1 point on a 256-bit curve: `0x04`,
/// then `x` and `y`.
const ECDSA_POINT_LEN: usize = 65;

/// The length of an ECDSA signature on a 256-bit curve: `r`, then `s`.
const ECDSA_SIGNATURE_LEN: usize = 64;

/// The length of an ML-DSA-65 public key (FIPS 204, table 2).
const ML_DSA_65_PUBLIC_LEN: usize = 1952;

/// The length of an ML-DSA-65 signature (FIPS 204, table 2).
const ML_DSA_65_SIGNATURE_LEN: usize = 3309;

/// The length of an SLH-DSA-SHA2-128f public key (FIPS 205, table 2).
const SLH_DSA_128_PUBLIC_LEN: usize = 32;

/// The length of an SLH-DSA-SHA2-128f signature (FIPS 205, table 2).
const SLH_DSA_128F_SIGNATURE_LEN: usize = 17088;

/// The length of an ML-DSA-87 public key (FIPS 204, table 2).
const ML_DSA_87_PUBLIC_LEN: usize = 2592;

/// The length of an ML-DSA-87 signature (FIPS 204, table 2).
const ML_DSA_87_SIGNATURE_LEN: usize = 4627;

/// The length of an SLH-DSA-SHA2-128s signature (FIPS 205, table 2).
const SLH_DSA_128S_SIGNATURE_LEN: usize = 7856;

/// The length of a composite ML-DSA-65 and Ed25519 public key.
const ML_DSA_65_ED25519_PUBLIC_LEN: usize = ML_DSA_65_PUBLIC_LEN + ed25519_dalek::PUBLIC_KEY_LENGTH;

/// The length of a composite ML-DSA-65 and Ed25519 signature.
const ML_DSA_65_ED25519_SIGNATURE_LEN: usize =
    ML_DSA_65_SIGNATURE_LEN + ed25519_dalek::SIGNATURE_LENGTH;

/// A signature algorithm.
///
/// Its [`id`](Self::id) names it in every binary encoding of a key or a
/// signature, and its [`name`](Self::name) in the text form of a key. Both
/// are fixed forever: changing one makes stored keys and logs unreadable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Algorithm {
    /// Ed25519 (RFC 8032), checked strictly: no malleable signatures, no
    /// weak keys.
    Ed25519,
    /// ECDSA on NIST P-256 over SHA-256 (FIPS 186-5), as browsers' Web
    /// Crypto signs: keys as uncompressed SEC1 points, signatures as `r`
    /// then `s`.
    EcdsaP256,
    /// ECDSA on secp256k1 over SHA-256 (SEC 2), as Bitcoin's and many
    /// wallets' keys sign: keys and signatures as for P-256, and only
    /// signatures with the lower `s` check out.
    EcdsaSecp256k1,
    /// ML-DSA-65 (FIPS 204), the module-lattice signature that stays
    /// secure against a quantum computer, at NIST's category 3. Keys come
    /// from a 32-byte seed (`KeyGen_internal`), signatures are the
    /// deterministic variant with an empty context string, and both are
    /// encoded as FIPS 204 encodes them.
    MlDsa65,
    /// ML-DSA-65 and Ed25519 together, as RFC 10073's
    /// `id-MLDSA65-Ed25519-SHA512`: a signature is both algorithms'
    /// signatures over one message representative, and checks out only
    /// when both do, so it holds while either algorithm does. For moving
    /// a purpose off Ed25519 before ML-DSA has earned trust alone.
    MlDsa65Ed25519,
    /// SLH-DSA-SHA2-128f (FIPS 205), the stateless hash-based signature,
    /// secure as long as SHA-256 is. The fallback should ML-DSA's
    /// lattices fail: 17 KiB signatures that take milliseconds to make.
    /// Keys come from a 32-byte seed, signatures are deterministic with
    /// an empty context string.
    SlhDsaSha2_128f,
    /// ML-DSA-87 (FIPS 204), at NIST's category 5, encoded and signing as
    /// ML-DSA-65 does. For keys that live for years and sign rarely, such
    /// as an operator's, beside SLH-DSA-SHA2-128s.
    MlDsa87,
    /// SLH-DSA-SHA2-128s (FIPS 205), the small parameter set: 7.7 KiB
    /// signatures that take a few hundred milliseconds to make. For keys
    /// that sign rarely and must outlive a flaw in ML-DSA.
    SlhDsaSha2_128s,
}

impl Algorithm {
    /// Every algorithm this build knows.
    pub const ALL: [Self; 8] = [
        Self::Ed25519,
        Self::EcdsaP256,
        Self::EcdsaSecp256k1,
        Self::MlDsa65,
        Self::MlDsa65Ed25519,
        Self::SlhDsaSha2_128f,
        Self::MlDsa87,
        Self::SlhDsaSha2_128s,
    ];

    /// The longest signature of any algorithm this build knows. A test
    /// checks it against [`ALL`](Self::ALL).
    pub const MAX_SIGNATURE_LEN: usize = SLH_DSA_128F_SIGNATURE_LEN;

    /// The byte that names this algorithm in binary encodings.
    #[must_use]
    pub const fn id(self) -> u8 {
        // @ael-label algorithm-id
        match self {
            Self::Ed25519 => 1,
            Self::EcdsaP256 => 2,
            Self::EcdsaSecp256k1 => 3,
            Self::MlDsa65 => 4,
            Self::MlDsa65Ed25519 => 5,
            Self::SlhDsaSha2_128f => 6,
            Self::MlDsa87 => 7,
            Self::SlhDsaSha2_128s => 8,
        }
    }

    /// The algorithm `id` names, if this build knows it.
    #[must_use]
    pub const fn from_id(id: u8) -> Option<Self> {
        // @ael-label algorithm-from-id
        match id {
            1 => Some(Self::Ed25519),
            2 => Some(Self::EcdsaP256),
            3 => Some(Self::EcdsaSecp256k1),
            4 => Some(Self::MlDsa65),
            5 => Some(Self::MlDsa65Ed25519),
            6 => Some(Self::SlhDsaSha2_128f),
            7 => Some(Self::MlDsa87),
            8 => Some(Self::SlhDsaSha2_128s),
            _ => None,
        }
    }

    /// The name that starts the text form of a key.
    #[must_use]
    pub const fn name(self) -> &'static str {
        // @ael-label algorithm-name
        match self {
            Self::Ed25519 => "ed25519",
            Self::EcdsaP256 => "ecdsa-p256",
            Self::EcdsaSecp256k1 => "ecdsa-secp256k1",
            Self::MlDsa65 => "ml-dsa-65",
            Self::MlDsa65Ed25519 => "ml-dsa-65-ed25519",
            Self::SlhDsaSha2_128f => "slh-dsa-sha2-128f",
            Self::MlDsa87 => "ml-dsa-87",
            Self::SlhDsaSha2_128s => "slh-dsa-sha2-128s",
        }
    }

    /// The length of a public key.
    #[must_use]
    pub const fn public_len(self) -> usize {
        match self {
            Self::Ed25519 => ed25519_dalek::PUBLIC_KEY_LENGTH,
            Self::EcdsaP256 | Self::EcdsaSecp256k1 => ECDSA_POINT_LEN,
            Self::MlDsa65 => ML_DSA_65_PUBLIC_LEN,
            Self::MlDsa65Ed25519 => ML_DSA_65_ED25519_PUBLIC_LEN,
            Self::SlhDsaSha2_128f | Self::SlhDsaSha2_128s => SLH_DSA_128_PUBLIC_LEN,
            Self::MlDsa87 => ML_DSA_87_PUBLIC_LEN,
        }
    }

    /// The length of a signature.
    #[must_use]
    pub const fn signature_len(self) -> usize {
        match self {
            Self::Ed25519 => ed25519_dalek::SIGNATURE_LENGTH,
            Self::EcdsaP256 | Self::EcdsaSecp256k1 => ECDSA_SIGNATURE_LEN,
            Self::MlDsa65 => ML_DSA_65_SIGNATURE_LEN,
            Self::MlDsa65Ed25519 => ML_DSA_65_ED25519_SIGNATURE_LEN,
            Self::SlhDsaSha2_128f => SLH_DSA_128F_SIGNATURE_LEN,
            Self::MlDsa87 => ML_DSA_87_SIGNATURE_LEN,
            Self::SlhDsaSha2_128s => SLH_DSA_128S_SIGNATURE_LEN,
        }
    }

    /// The TLS 1.3 `SignatureScheme` code point (RFC 8446, section 4.2.3)
    /// for handshakes signed with this algorithm, or `None` when TLS 1.3
    /// names none: secp256k1, the composite and SLH-DSA have none.
    /// ML-DSA-65's is the one draft-ietf-tls-mldsa assigns, which
    /// rustls's aws-lc-rs provider signs and checks. ML-DSA-87 has one
    /// too, but no transport key uses it, so a replica offers none.
    #[must_use]
    pub const fn tls_scheme(self) -> Option<u16> {
        match self {
            Self::Ed25519 => Some(0x0807),
            Self::EcdsaP256 => Some(0x0403),
            Self::EcdsaSecp256k1
            | Self::MlDsa65Ed25519
            | Self::SlhDsaSha2_128f
            | Self::MlDsa87
            | Self::SlhDsaSha2_128s => None,
            Self::MlDsa65 => Some(0x0905),
        }
    }

    /// Whether a quantum computer breaks this algorithm's signatures.
    ///
    /// The composite counts as post-quantum: forging it means forging
    /// its ML-DSA half too.
    #[must_use]
    pub const fn resistance(self) -> Resistance {
        match self {
            Self::Ed25519 | Self::EcdsaP256 | Self::EcdsaSecp256k1 => Resistance::Classical,
            Self::MlDsa65
            | Self::MlDsa65Ed25519
            | Self::SlhDsaSha2_128f
            | Self::MlDsa87
            | Self::SlhDsaSha2_128s => Resistance::PostQuantum,
        }
    }

    /// The algorithm whose [`name`](Self::name) is `name`.
    pub(crate) fn named(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|algorithm| algorithm.name() == name)
    }
}

/// Whether an algorithm's signatures stand against a quantum computer.
///
/// A Byzantine fault tolerant shard takes only [`PostQuantum`] keys for
/// its members and, unless its charter says otherwise, for its callers:
/// see [`ResistantKey`](crate::ResistantKey).
///
/// [`PostQuantum`]: Resistance::PostQuantum
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Resistance {
    /// Shor's algorithm breaks it: Ed25519 and ECDSA.
    Classical,
    /// No known quantum algorithm breaks it: ML-DSA, SLH-DSA, and any
    /// composite with one of them.
    PostQuantum,
}

impl fmt::Display for Algorithm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[cfg(test)]
mod tests {
    use super::{Algorithm, Resistance};

    #[test]
    fn only_lattices_and_hashes_resist_a_quantum_computer() {
        let resistance = [
            (Algorithm::Ed25519, Resistance::Classical),
            (Algorithm::EcdsaP256, Resistance::Classical),
            (Algorithm::EcdsaSecp256k1, Resistance::Classical),
            (Algorithm::MlDsa65, Resistance::PostQuantum),
            (Algorithm::MlDsa65Ed25519, Resistance::PostQuantum),
            (Algorithm::SlhDsaSha2_128f, Resistance::PostQuantum),
            (Algorithm::MlDsa87, Resistance::PostQuantum),
            (Algorithm::SlhDsaSha2_128s, Resistance::PostQuantum),
        ];
        assert_eq!(
            resistance.map(|(algorithm, _)| algorithm),
            Algorithm::ALL,
            "every algorithm"
        );
        for (algorithm, expected) in resistance {
            assert_eq!(algorithm.resistance(), expected, "{algorithm}");
        }
    }

    #[test]
    fn identifiers_are_fixed_and_round_trip() {
        // Changing either one makes stored keys and logs unreadable.
        let fixed = [
            (Algorithm::Ed25519, 1, "ed25519"),
            (Algorithm::EcdsaP256, 2, "ecdsa-p256"),
            (Algorithm::EcdsaSecp256k1, 3, "ecdsa-secp256k1"),
            (Algorithm::MlDsa65, 4, "ml-dsa-65"),
            (Algorithm::MlDsa65Ed25519, 5, "ml-dsa-65-ed25519"),
            (Algorithm::SlhDsaSha2_128f, 6, "slh-dsa-sha2-128f"),
            (Algorithm::MlDsa87, 7, "ml-dsa-87"),
            (Algorithm::SlhDsaSha2_128s, 8, "slh-dsa-sha2-128s"),
        ];
        for (algorithm, id, name) in fixed {
            assert_eq!(algorithm.id(), id, "{algorithm:?}'s id");
            assert_eq!(algorithm.name(), name, "{algorithm:?}'s name");
        }
        for algorithm in Algorithm::ALL {
            assert_eq!(Algorithm::from_id(algorithm.id()), Some(algorithm), "id");
            assert_eq!(
                Algorithm::named(&algorithm.to_string()),
                Some(algorithm),
                "name"
            );
        }
        assert_eq!(Algorithm::from_id(0), None, "unknown id");
        assert_eq!(Algorithm::named("rsa"), None, "unknown name");
    }

    #[test]
    fn parameters_are_those_of_the_standards() {
        let standard = [
            (Algorithm::Ed25519, 32, 64, Some(0x0807)),
            (Algorithm::EcdsaP256, 65, 64, Some(0x0403)),
            (Algorithm::EcdsaSecp256k1, 65, 64, None),
            (Algorithm::MlDsa65, 1952, 3309, Some(0x0905)),
            (Algorithm::MlDsa65Ed25519, 1984, 3373, None),
            (Algorithm::SlhDsaSha2_128f, 32, 17088, None),
            (Algorithm::MlDsa87, 2592, 4627, None),
            (Algorithm::SlhDsaSha2_128s, 32, 7856, None),
        ];
        for (algorithm, public, signature, tls) in standard {
            assert_eq!(algorithm.public_len(), public, "{algorithm}'s public key");
            assert_eq!(
                algorithm.signature_len(),
                signature,
                "{algorithm}'s signature"
            );
            assert_eq!(algorithm.tls_scheme(), tls, "{algorithm}'s TLS scheme");
        }
        assert_eq!(
            Algorithm::ALL
                .map(Algorithm::signature_len)
                .into_iter()
                .max(),
            Some(Algorithm::MAX_SIGNATURE_LEN),
            "longest"
        );
    }
}

#[cfg(kani)]
mod proofs {
    use super::Algorithm;

    /// Every id either names nothing or names the algorithm that has it.
    #[kani::proof]
    fn ids_are_exact() {
        let id: u8 = kani::any();
        if let Some(algorithm) = Algorithm::from_id(id) {
            assert!(algorithm.id() == id, "round trip");
        }
    }
}
