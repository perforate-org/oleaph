//! Keys known to stand against a quantum computer, and pairs of them for
//! keys that must hold for decades.

use std::fmt;
use std::io::{self, Write};
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader};
#[cfg(not(feature = "verify"))]
use verus_builtin_macros::verus;
#[cfg(feature = "verify")]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
use crate::key::attests;
use crate::{
    Algorithm, InvalidKey, InvalidSignature, Principal, Resistance, Signature, SigningKey,
    VerifyingKey,
};

/// A public key whose algorithm is [`Resistance::PostQuantum`].
///
/// Only such a key can be made, so a type that holds these, such as a
/// Byzantine fault tolerant committee, cannot hold a key a quantum
/// computer breaks. Its text form is that of a [`VerifyingKey`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ResistantKey(VerifyingKey);

impl ResistantKey {
    /// `key`, if its algorithm resists a quantum computer.
    ///
    /// # Errors
    ///
    /// [`Classical`] with the key's algorithm, when it does not.
    pub fn new(key: VerifyingKey) -> Result<Self, Classical> {
        match key.algorithm().resistance() {
            Resistance::PostQuantum => Ok(Self(key)),
            Resistance::Classical => Err(Classical(key.algorithm())),
        }
    }

    /// `key`, whose algorithm is known to resist a quantum computer.
    pub(crate) const fn known(key: VerifyingKey) -> Self {
        Self(key)
    }

    /// Reads what [`VerifyingKey::encode`] wrote.
    ///
    /// # Errors
    ///
    /// As [`VerifyingKey::decode`], and when the key's algorithm is
    /// classical.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Self::new(VerifyingKey::decode(reader)?).map_err(|_| DecodeError::Invalid)
    }

    /// The key.
    #[must_use]
    pub const fn key(&self) -> &VerifyingKey {
        &self.0
    }

    /// The key, taken out.
    #[must_use]
    pub fn into_key(self) -> VerifyingKey {
        self.0
    }
}

impl TryFrom<VerifyingKey> for ResistantKey {
    type Error = Classical;

    fn try_from(key: VerifyingKey) -> Result<Self, Self::Error> {
        Self::new(key)
    }
}

impl AsRef<VerifyingKey> for ResistantKey {
    fn as_ref(&self) -> &VerifyingKey {
        &self.0
    }
}

impl fmt::Display for ResistantKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl FromStr for ResistantKey {
    type Err = InvalidResistantKey;

    /// Reads a [`VerifyingKey`]'s text form, then refuses it if its
    /// algorithm is classical.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let key = text.parse().map_err(InvalidResistantKey::Key)?;
        Self::new(key).map_err(InvalidResistantKey::Classical)
    }
}

/// A key refused for being of an algorithm a quantum computer breaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{0} keys do not stand against a quantum computer")]
pub struct Classical(Algorithm);

impl Classical {
    /// The algorithm of the refused key.
    #[must_use]
    pub const fn algorithm(self) -> Algorithm {
        self.0
    }
}

/// Why text is not a [`ResistantKey`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum InvalidResistantKey {
    /// It is not a public key at all.
    #[error(transparent)]
    Key(InvalidKey),
    /// It is the key of a classical algorithm.
    #[error(transparent)]
    Classical(Classical),
}

/// The derivation contexts of a [`DualSecret`]'s two keys. Fixed forever.
const LATTICE_CONTEXT: &str = "oleaph 2026-12 dual key ml-dsa-87";
/// See [`LATTICE_CONTEXT`].
const HASHED_CONTEXT: &str = "oleaph 2026-12 dual key slh-dsa-sha2-128s";

/// A secret that makes two keys of unrelated hardness, which sign the
/// same messages.
///
/// The keys are ML-DSA-87, on lattices, and SLH-DSA-SHA2-128s, on hash
/// functions alone. What it signs stands until both are broken, so it
/// suits a key that must hold for decades, such as an operator's, kept
/// apart from any node.
#[derive(Clone, PartialEq, Eq)]
pub struct DualSecret([u8; 32]);

impl DualSecret {
    /// The secret `seed`. It must come from a cryptographically secure
    /// source and stay secret.
    #[must_use]
    pub const fn from_seed(seed: [u8; 32]) -> Self {
        Self(seed)
    }

    /// The secret bytes, to store them.
    #[must_use]
    pub const fn to_seed(&self) -> [u8; 32] {
        self.0
    }

    fn keys(&self) -> (SigningKey, SigningKey) {
        let seed = |context| blake3::derive_key(context, &self.0);
        (
            SigningKey::from_seed(Algorithm::MlDsa87, seed(LATTICE_CONTEXT)),
            SigningKey::from_seed(Algorithm::SlhDsaSha2_128s, seed(HASHED_CONTEXT)),
        )
    }

    /// The public pair.
    #[must_use]
    pub fn public(&self) -> DualKey {
        let (lattice, hashed) = self.keys();
        DualKey {
            lattice: lattice.verifying_key(),
            hashed: hashed.verifying_key(),
        }
    }

    /// Both keys' signatures of `message`. SLH-DSA-SHA2-128s takes about
    /// a fifth of a second.
    #[must_use]
    pub fn sign(&self, message: &[u8]) -> DualSignature {
        let (lattice, hashed) = self.keys();
        DualSignature {
            lattice: lattice.sign(message),
            hashed: hashed.sign(message),
        }
    }
}

impl fmt::Debug for DualSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DualSecret(..)")
    }
}

verus! {

/// The public half of a [`DualSecret`]: an ML-DSA-87 key and an
/// SLH-DSA-SHA2-128s key. Its text form is theirs, joined by a comma.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[verifier::external_derive]
pub struct DualKey {
    lattice: VerifyingKey,
    hashed: VerifyingKey,
}

impl DualKey {
    /// The pair of `lattice` and `hashed`, if they are of ML-DSA-87 and
    /// SLH-DSA-SHA2-128s.
    #[must_use]
    #[verifier::external]
    pub fn new(lattice: VerifyingKey, hashed: VerifyingKey) -> Option<Self> {
        let right = (lattice.algorithm(), hashed.algorithm())
            == (Algorithm::MlDsa87, Algorithm::SlhDsaSha2_128s);
        right.then_some(Self { lattice, hashed })
    }

    /// Whether `signature` is both keys' signature of `message`, in proofs.
    pub closed spec fn attests(self, message: Seq<u8>, signature: DualSignature) -> bool {
        &&& attests(self.lattice, message, signature.lattice)
        &&& attests(self.hashed, message, signature.hashed)
    }

    /// Whether `signature` is both keys' signature of `message`.
    #[must_use]
    pub fn verify(&self, message: &[u8], signature: &DualSignature) -> (valid: bool)
        ensures
            valid == self.attests(message@, *signature),
    {
        self.lattice.verify(message, &signature.lattice)
            && self.hashed.verify(message, &signature.hashed)
    }

    /// The principal the pair authenticates: the self-authenticating one
    /// of both keys' DER, the lattice key's first, so that neither key
    /// alone is it.
    #[must_use]
    #[verifier::external]
    pub fn principal(&self) -> Principal {
        Principal::self_authenticating(&[self.lattice.to_spki(), self.hashed.to_spki()].concat())
    }

    /// Writes both keys.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    #[verifier::external]
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.lattice.encode(out)?;
        self.hashed.encode(out)
    }

    /// Reads what [`DualKey::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode, or its keys are of other algorithms.
    #[verifier::external]
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let lattice = VerifyingKey::decode(reader)?;
        let hashed = VerifyingKey::decode(reader)?;
        Self::new(lattice, hashed).ok_or(DecodeError::Invalid)
    }
}

/// Both signatures of a [`DualSecret`]. Its text form is theirs, joined
/// by a comma.
#[derive(Debug, Clone, PartialEq, Eq)]
#[verifier::external_derive]
pub struct DualSignature {
    lattice: Signature,
    hashed: Signature,
}

} // verus!

impl fmt::Display for DualKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{},{}", self.lattice, self.hashed)
    }
}

impl FromStr for DualKey {
    type Err = InvalidKey;

    /// Reads the text form that `Display` writes.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (lattice, hashed) = text.split_once(',').ok_or(InvalidKey::Algorithm)?;
        let lattice: VerifyingKey = lattice.parse()?;
        let hashed: VerifyingKey = hashed.parse()?;
        let algorithm = lattice.algorithm();
        Self::new(lattice, hashed).ok_or(InvalidKey::Key(algorithm))
    }
}

impl DualSignature {
    /// Writes both signatures.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.lattice.encode(out)?;
        self.hashed.encode(out)
    }

    /// Reads what [`DualSignature::encode`] wrote off the front of
    /// `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let lattice = Signature::decode(reader)?;
        let hashed = Signature::decode(reader)?;
        Ok(Self { lattice, hashed })
    }
}

impl fmt::Display for DualSignature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{},{}", self.lattice, self.hashed)
    }
}

impl FromStr for DualSignature {
    type Err = InvalidSignature;

    /// Reads the text form that `Display` writes.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (lattice, hashed) = text.split_once(',').ok_or(InvalidSignature::Algorithm)?;
        Ok(Self {
            lattice: lattice.parse()?,
            hashed: hashed.parse()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};

    use super::{Classical, DualKey, DualSecret, DualSignature, InvalidResistantKey, ResistantKey};
    use crate::{
        Algorithm, InvalidKey, InvalidSignature, Principal, Resistance, SigningKey, VerifyingKey,
    };

    fn key(algorithm: Algorithm) -> VerifyingKey {
        SigningKey::from_seed(algorithm, [3; 32]).verifying_key()
    }

    #[test]
    fn only_post_quantum_keys_are_resistant() {
        for algorithm in Algorithm::ALL {
            let made = ResistantKey::new(key(algorithm));
            match algorithm.resistance() {
                Resistance::PostQuantum => {
                    assert_eq!(made.map(ResistantKey::into_key), Ok(key(algorithm)));
                }
                Resistance::Classical => {
                    assert_eq!(made, Err(Classical(algorithm)), "{algorithm}");
                }
            }
        }
    }

    #[test]
    fn the_text_form_is_a_verifying_keys() {
        let resistant = ResistantKey::new(key(Algorithm::MlDsa65Ed25519)).unwrap();
        let text = resistant.to_string();
        assert_eq!(
            text,
            key(Algorithm::MlDsa65Ed25519).to_string(),
            "same text"
        );
        assert_eq!(
            text.parse::<ResistantKey>(),
            Ok(resistant.clone()),
            "round trip"
        );
        assert_eq!(resistant.key(), resistant.as_ref(), "the key");
        assert_eq!(
            resistant.into_key(),
            key(Algorithm::MlDsa65Ed25519),
            "taken out"
        );
    }

    #[test]
    fn classical_or_broken_text_is_refused() {
        let classical = key(Algorithm::Ed25519).to_string();
        let refused = classical.parse::<ResistantKey>();
        assert_eq!(
            refused,
            Err(InvalidResistantKey::Classical(Classical(
                Algorithm::Ed25519
            ))),
            "classical"
        );
        assert_eq!(
            refused.map_err(|error| error.to_string()),
            Err("ed25519 keys do not stand against a quantum computer".to_owned()),
            "message"
        );
        assert_eq!(
            Classical(Algorithm::EcdsaP256).algorithm(),
            Algorithm::EcdsaP256,
            "algorithm"
        );
        assert_eq!(
            "rsa:00".parse::<ResistantKey>(),
            Err(InvalidResistantKey::Key(InvalidKey::Algorithm)),
            "not a key"
        );
        assert_eq!(
            ResistantKey::try_from(key(Algorithm::EcdsaSecp256k1)),
            Err(Classical(Algorithm::EcdsaSecp256k1)),
            "try_from"
        );
    }

    #[test]
    fn a_resistant_key_reads_back_and_a_classical_one_does_not() {
        for (algorithm, read) in [(Algorithm::MlDsa65, true), (Algorithm::Ed25519, false)] {
            let key = key(algorithm);
            let mut bytes = Vec::new();
            key.encode(&mut bytes).unwrap();
            let made = ResistantKey::decode(&mut Reader::new(&bytes));
            if read {
                assert_eq!(made.map(ResistantKey::into_key), Ok(key), "{algorithm}");
            } else {
                assert_eq!(made, Err(DecodeError::Invalid), "{algorithm}");
            }
        }
    }

    #[test]
    fn a_dual_key_checks_only_both_signatures() {
        let secret = DualSecret::from_seed([5; 32]);
        assert_eq!(DualSecret::from_seed(secret.to_seed()), secret, "seed");
        assert_eq!(format!("{secret:?}"), "DualSecret(..)", "hidden");
        let public = secret.public();
        let signature = secret.sign(b"admit");
        assert!(public.verify(b"admit", &signature), "both");
        assert!(!public.verify(b"other", &signature), "another message");
        let other = DualSecret::from_seed([6; 32]).sign(b"admit");
        let mixed = |lattice: &DualSignature, hashed: &DualSignature| DualSignature {
            lattice: lattice.lattice.clone(),
            hashed: hashed.hashed.clone(),
        };
        assert!(
            !public.verify(b"admit", &mixed(&signature, &other)),
            "not the hashed key's"
        );
        assert!(
            !public.verify(b"admit", &mixed(&other, &signature)),
            "not the lattice key's"
        );
        assert_ne!(
            public.principal(),
            Principal::of(&public.lattice),
            "neither key alone"
        );
        assert_ne!(
            public.principal(),
            DualSecret::from_seed([6; 32]).public().principal(),
            "another pair"
        );
    }

    #[test]
    fn dual_keys_and_signatures_read_back() {
        let secret = DualSecret::from_seed([5; 32]);
        let public = secret.public();
        let signature = secret.sign(b"admit");
        assert_eq!(public.to_string().parse(), Ok(public.clone()), "key text");
        assert_eq!(
            signature.to_string().parse(),
            Ok(signature.clone()),
            "signature text"
        );
        let mut bytes = Vec::new();
        public.encode(&mut bytes).unwrap();
        signature.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        assert_eq!(DualKey::decode(&mut reader), Ok(public.clone()), "key");
        assert_eq!(
            DualSignature::decode(&mut reader),
            Ok(signature),
            "signature"
        );
        assert_eq!(reader.finish(), Ok(()), "all");
        let swapped = DualKey {
            lattice: public.hashed.clone(),
            hashed: public.lattice.clone(),
        };
        let mut wrong = Vec::new();
        swapped.encode(&mut wrong).unwrap();
        assert_eq!(
            DualKey::decode(&mut Reader::new(&wrong)),
            Err(DecodeError::Invalid),
            "swapped"
        );
        assert_eq!(
            swapped.to_string().parse::<DualKey>(),
            Err(InvalidKey::Key(Algorithm::SlhDsaSha2_128s)),
            "swapped text"
        );
        assert_eq!(
            public.lattice.to_string().parse::<DualKey>(),
            Err(InvalidKey::Algorithm),
            "one key"
        );
        assert_eq!(
            "x".parse::<DualSignature>(),
            Err(InvalidSignature::Algorithm),
            "one signature"
        );
        assert_eq!(
            DualKey::new(public.lattice.clone(), public.hashed.clone()),
            Some(public),
            "new"
        );
    }
}
