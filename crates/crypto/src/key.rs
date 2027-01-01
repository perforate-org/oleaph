//! Signing keys, verifying keys and signatures, each tagged with its
//! algorithm.

use std::fmt;
use std::hash::{Hash, Hasher};
use std::io::{self, Write};
use std::str::FromStr;
use std::sync::Arc;

use p256::elliptic_curve::ops::ReduceNonZero as _;
#[cfg(not(feature = "verify"))]
use verus_builtin_macros::verus;
#[cfg(feature = "verify")]
use vstd::prelude::*;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::Algorithm;
use crate::key::scheme::attempt::{Attempt, Hedge};
use crate::key::scheme::hashed::{HashedPublic, HashedSecret};
use crate::key::scheme::lattice::{
    HybridPublic, HybridSecret, LatticePublic, LatticeSecret, remembered,
};
use ml_dsa::MlDsa87;
use slh_dsa::{Sha2_128f, Sha2_128s};

mod der;
mod scheme;

verus! {

/// What proofs take of the keys, whose algorithms are other crates'.
#[cfg(verus_keep_ghost)]
mod trusted {
    use super::{Algorithm, Signature, VerifyingKey};
    use crate::Resistance;

    #[verifier::external_type_specification]
    #[verifier::external_body]
    pub struct ExVerifyingKey(VerifyingKey);

    #[verifier::external_type_specification]
    #[verifier::external_body]
    pub struct ExSignature(Signature);

    #[verifier::external_type_specification]
    pub struct ExAlgorithm(Algorithm);

    #[verifier::external_type_specification]
    pub struct ExResistance(Resistance);
}

/// Whether `signature` is `key`'s over `message`, in proofs: what
/// [`VerifyingKey::verify`] answers, of which nothing is known.
pub uninterp spec fn attests(key: VerifyingKey, message: Seq<u8>, signature: Signature) -> bool;

/// The algorithm of `key`, in proofs.
pub uninterp spec fn algorithm_of(key: VerifyingKey) -> Algorithm;

/// Whether a quantum computer breaks `algorithm`, in proofs.
pub uninterp spec fn breaks(algorithm: Algorithm) -> bool;

/// Whether a quantum computer breaks the algorithm of `key`, in proofs.
pub open spec fn is_classical(key: VerifyingKey) -> bool {
    breaks(algorithm_of(key))
}

pub assume_specification[ VerifyingKey::verify ](
    key: &VerifyingKey,
    message: &[u8],
    signature: &Signature,
) -> (valid: bool)
    ensures
        valid == attests(*key, message@, *signature),
;

pub assume_specification[ VerifyingKey::algorithm ](key: &VerifyingKey) -> (algorithm: Algorithm)
    ensures
        algorithm == algorithm_of(*key),
;

pub assume_specification[ Algorithm::resistance ](algorithm: Algorithm) -> (resistance: crate::Resistance)
    ensures
        resistance is Classical <==> breaks(algorithm),
;

} // verus!

/// A secret key that signs.
///
/// `Debug` shows only the public half. The secret is zeroed when the key is
/// dropped. Two are equal when their secrets are.
#[derive(Clone)]
pub struct SigningKey {
    secret: Secret,
    hedge: Hedge,
}

impl PartialEq for SigningKey {
    fn eq(&self, other: &Self) -> bool {
        self.secret == other.secret
    }
}

impl Eq for SigningKey {}

#[derive(Clone, PartialEq, Eq)]
enum Secret {
    Ed25519(Box<ed25519_dalek::SigningKey>),
    EcdsaP256(Box<p256::ecdsa::SigningKey>),
    EcdsaSecp256k1(Box<k256::ecdsa::SigningKey>),
    /// The public key beside the secret, which does not hold it. Lattice
    /// secrets are shared, since each holds its expanded key twice, tens
    /// of kilobytes that a clone would copy and then zero; they are zeroed
    /// as the last clone goes.
    MlDsa65(Arc<LatticeSecret>, Arc<LatticePublic>),
    MlDsa65Ed25519(Arc<HybridSecret>),
    SlhDsaSha2_128f(Box<HashedSecret<Sha2_128f>>),
    MlDsa87(Arc<LatticeSecret<MlDsa87>>, Arc<LatticePublic<MlDsa87>>),
    SlhDsaSha2_128s(Box<HashedSecret<Sha2_128s>>),
}

impl SigningKey {
    const fn holding(secret: Secret) -> Self {
        Self {
            secret,
            hedge: Hedge::Fresh,
        }
    }

    /// The same key, which signs one message always alike instead of with
    /// fresh randomness, as a deterministic simulation needs. For no key
    /// that guards anything: an error of the computer it signs on can then
    /// give it away.
    #[must_use]
    pub fn repeatable(self) -> Self {
        Self {
            hedge: Hedge::Repeatable,
            ..self
        }
    }

    /// The `algorithm` key whose secret is `seed`. The seed must come from
    /// a cryptographically secure source and stay secret.
    #[must_use]
    pub fn from_seed(algorithm: Algorithm, seed: [u8; 32]) -> Self {
        match algorithm {
            Algorithm::Ed25519 => Self::holding(Secret::Ed25519(Box::new(
                ed25519_dalek::SigningKey::from_bytes(&seed),
            ))),
            // The scalar is the seed, big-endian, reduced to one of the
            // curve's nonzero scalars: modulo the order less one, plus one.
            Algorithm::EcdsaP256 => {
                Self::holding(Secret::EcdsaP256(Box::new(p256::ecdsa::SigningKey::from(
                    p256::NonZeroScalar::reduce_nonzero(&p256::FieldBytes::from(seed)),
                ))))
            }
            Algorithm::EcdsaSecp256k1 => Self::holding(Secret::EcdsaSecp256k1(Box::new(
                k256::ecdsa::SigningKey::from(k256::NonZeroScalar::reduce_nonzero(
                    &k256::FieldBytes::from(seed),
                )),
            ))),
            // The seed is FIPS 204's `ξ`, as PKCS #8 stores it.
            Algorithm::MlDsa65 => {
                let (secret, public) = LatticeSecret::from_seed(seed);
                Self::holding(Secret::MlDsa65(Arc::new(secret), Arc::new(public)))
            }
            Algorithm::MlDsa65Ed25519 => Self::holding(Secret::MlDsa65Ed25519(Arc::new(
                HybridSecret::from_seed(seed),
            ))),
            Algorithm::SlhDsaSha2_128f => Self::holding(Secret::SlhDsaSha2_128f(Box::new(
                HashedSecret::from_seed(seed),
            ))),
            Algorithm::MlDsa87 => {
                let (secret, public) = LatticeSecret::from_seed(seed);
                Self::holding(Secret::MlDsa87(Arc::new(secret), Arc::new(public)))
            }
            Algorithm::SlhDsaSha2_128s => Self::holding(Secret::SlhDsaSha2_128s(Box::new(
                HashedSecret::from_seed(seed),
            ))),
        }
    }

    /// The algorithm the key signs with.
    #[must_use]
    pub const fn algorithm(&self) -> Algorithm {
        match self.secret {
            Secret::Ed25519(_) => Algorithm::Ed25519,
            Secret::EcdsaP256(_) => Algorithm::EcdsaP256,
            Secret::EcdsaSecp256k1(_) => Algorithm::EcdsaSecp256k1,
            Secret::MlDsa65(..) => Algorithm::MlDsa65,
            Secret::MlDsa65Ed25519(_) => Algorithm::MlDsa65Ed25519,
            Secret::SlhDsaSha2_128f(_) => Algorithm::SlhDsaSha2_128f,
            Secret::MlDsa87(..) => Algorithm::MlDsa87,
            Secret::SlhDsaSha2_128s(_) => Algorithm::SlhDsaSha2_128s,
        }
    }

    /// The public half, which checks this key's signatures.
    #[must_use]
    pub fn verifying_key(&self) -> VerifyingKey {
        match &self.secret {
            Secret::Ed25519(key) => VerifyingKey(Public::Ed25519(Box::new(key.verifying_key()))),
            Secret::EcdsaP256(key) => VerifyingKey(Public::EcdsaP256(Box::new(Point::p256(
                *key.verifying_key(),
            )))),
            Secret::EcdsaSecp256k1(key) => VerifyingKey(Public::EcdsaSecp256k1(Box::new(
                Point::secp256k1(*key.verifying_key()),
            ))),
            Secret::MlDsa65(_, public) => VerifyingKey(Public::MlDsa65(Arc::clone(public))),
            Secret::MlDsa65Ed25519(key) => {
                VerifyingKey(Public::MlDsa65Ed25519(Arc::clone(key.public())))
            }
            Secret::SlhDsaSha2_128f(key) => {
                VerifyingKey(Public::SlhDsaSha2_128f(Box::new(key.public())))
            }
            Secret::MlDsa87(_, public) => VerifyingKey(Public::MlDsa87(Arc::clone(public))),
            Secret::SlhDsaSha2_128s(key) => {
                VerifyingKey(Public::SlhDsaSha2_128s(Box::new(key.public())))
            }
        }
    }

    /// Signs `message`, and checks the signature before giving it out: one
    /// that a computer's error made wrong could give the key away.
    ///
    /// ML-DSA and SLH-DSA sign with an empty context string, and the
    /// composite as RFC 10073 says, all three with fresh randomness, so
    /// two signatures of one message differ. Ed25519 and ECDSA sign one
    /// message always alike; ECDSA signs its SHA-256 (RFC 6979), with the
    /// lower `s`.
    ///
    /// Where no attempt checks out, the computer cannot sign, and the
    /// signature is all zeroes, which no key takes: to everyone else the
    /// signer is one that did not sign.
    #[must_use]
    pub fn sign(&self, message: &[u8]) -> Signature {
        let public = self.verifying_key();
        Attempt::all(self.hedge)
            .filter_map(|attempt| self.attempt(&attempt, message))
            .find(|signature| public.verify(message, signature))
            .unwrap_or_else(|| Signature::void(self.algorithm()))
    }

    /// The signature `attempt` makes of `message`, unchecked, unless it
    /// gave up.
    fn attempt(&self, attempt: &Attempt, message: &[u8]) -> Option<Signature> {
        use ed25519_dalek::Signer as _;
        let bytes: Box<[u8]> = match &self.secret {
            Secret::Ed25519(key) => Box::new(key.sign(message).to_bytes()),
            Secret::EcdsaP256(key) => {
                let signature: p256::ecdsa::Signature = key.sign(message);
                Box::from(signature.normalize_s().to_bytes().as_slice())
            }
            Secret::EcdsaSecp256k1(key) => {
                let signature: k256::ecdsa::Signature = key.sign(message);
                Box::from(signature.normalize_s().to_bytes().as_slice())
            }
            Secret::MlDsa65(key, _) => key.sign(attempt, message)?,
            Secret::MlDsa65Ed25519(key) => key.sign(attempt, message)?,
            Secret::SlhDsaSha2_128f(key) => key.sign(attempt, message)?,
            Secret::MlDsa87(key, _) => key.sign(attempt, message)?,
            Secret::SlhDsaSha2_128s(key) => key.sign(attempt, message)?,
        };
        Some(Signature {
            algorithm: self.algorithm(),
            bytes,
        })
    }

    /// The secret as a PKCS #8 private key, as TLS stacks load one. The
    /// bytes are as secret as the key.
    #[must_use]
    pub fn to_pkcs8(&self) -> Vec<u8> {
        let public = self.verifying_key();
        let secret: Vec<u8> = match &self.secret {
            Secret::Ed25519(key) => key.to_bytes().to_vec(),
            Secret::EcdsaP256(key) => key.to_bytes().to_vec(),
            Secret::EcdsaSecp256k1(key) => key.to_bytes().to_vec(),
            Secret::MlDsa65(key, _) => key.seed().to_vec(),
            Secret::MlDsa65Ed25519(key) => key.private_key().to_vec(),
            Secret::SlhDsaSha2_128f(key) => key.to_bytes().to_vec(),
            Secret::MlDsa87(key, _) => key.seed().to_vec(),
            Secret::SlhDsaSha2_128s(key) => key.to_bytes().to_vec(),
        };
        der::pkcs8(self.algorithm(), &secret, public.as_bytes())
    }
}

impl fmt::Debug for SigningKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("SigningKey")
            .field(&self.verifying_key())
            .finish()
    }
}

/// A public key that checks signatures.
///
/// Its text form is the algorithm's name, a colon and the key in lowercase
/// hex: `ed25519:1143…8940`.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct VerifyingKey(Public);

#[derive(Clone, PartialEq, Eq, Hash)]
enum Public {
    Ed25519(Box<ed25519_dalek::VerifyingKey>),
    EcdsaP256(Box<Point<p256::ecdsa::VerifyingKey>>),
    EcdsaSecp256k1(Box<Point<k256::ecdsa::VerifyingKey>>),
    /// Shared, since the key holds its expanded matrix (about 36 KiB).
    MlDsa65(Arc<LatticePublic>),
    MlDsa65Ed25519(Arc<HybridPublic>),
    SlhDsaSha2_128f(Box<HashedPublic<Sha2_128f>>),
    /// Shared, since the key holds its expanded matrix (about 64 KiB).
    MlDsa87(Arc<LatticePublic<MlDsa87>>),
    SlhDsaSha2_128s(Box<HashedPublic<Sha2_128s>>),
}

/// An ECDSA public key with its uncompressed SEC1 encoding, which is what
/// [`VerifyingKey::as_bytes`] lends and what two keys compare by.
#[derive(Clone)]
struct Point<K> {
    key: K,
    encoded: [u8; 65],
}

impl Point<p256::ecdsa::VerifyingKey> {
    fn p256(key: p256::ecdsa::VerifyingKey) -> Self {
        let encoded = key.to_sec1_point(false);
        Self::holding(key, encoded.as_bytes())
    }
}

impl Point<k256::ecdsa::VerifyingKey> {
    fn secp256k1(key: k256::ecdsa::VerifyingKey) -> Self {
        let encoded = key.to_sec1_point(false);
        Self::holding(key, encoded.as_bytes())
    }
}

impl<K> Point<K> {
    /// `key`, encoded as `bytes`: an uncompressed point always fills them.
    fn holding(key: K, bytes: &[u8]) -> Self {
        let mut encoded = [0; 65];
        encoded
            .iter_mut()
            .zip(bytes)
            .for_each(|(to, from)| *to = *from);
        Self { key, encoded }
    }
}

impl<K> PartialEq for Point<K> {
    fn eq(&self, other: &Self) -> bool {
        self.encoded == other.encoded
    }
}

impl<K> Eq for Point<K> {}

impl<K> Hash for Point<K> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.encoded.hash(state);
    }
}

/// The ECDSA key whose uncompressed SEC1 encoding is `bytes`: compressed
/// points are refused, so that a key has one encoding. SEC1 gives 65
/// bytes to the uncompressed form alone, so their length tells it.
fn uncompressed<K>(bytes: &[u8], key: impl FnOnce(&[u8]) -> Option<K>) -> Option<Point<K>> {
    if bytes.len() != 65 {
        return None;
    }
    key(bytes).map(|key| Point::holding(key, bytes))
}

impl VerifyingKey {
    /// The `algorithm` key encoded as `bytes`, or `None` when they are not
    /// a valid key of that algorithm.
    #[must_use]
    pub fn from_parts(algorithm: Algorithm, bytes: &[u8]) -> Option<Self> {
        match algorithm {
            Algorithm::Ed25519 => ed25519_dalek::VerifyingKey::from_bytes(bytes.try_into().ok()?)
                .ok()
                .map(|key| Self(Public::Ed25519(Box::new(key)))),
            Algorithm::EcdsaP256 => uncompressed(bytes, |bytes| {
                p256::ecdsa::VerifyingKey::from_sec1_bytes(bytes).ok()
            })
            .map(|point| Self(Public::EcdsaP256(Box::new(point)))),
            Algorithm::EcdsaSecp256k1 => uncompressed(bytes, |bytes| {
                k256::ecdsa::VerifyingKey::from_sec1_bytes(bytes).ok()
            })
            .map(|point| Self(Public::EcdsaSecp256k1(Box::new(point)))),
            Algorithm::MlDsa65 => {
                LatticePublic::from_bytes(bytes).map(|key| Self(Public::MlDsa65(Arc::new(key))))
            }
            Algorithm::MlDsa65Ed25519 => HybridPublic::from_bytes(bytes)
                .map(|key| Self(Public::MlDsa65Ed25519(Arc::new(key)))),
            Algorithm::SlhDsaSha2_128f => HashedPublic::from_bytes(bytes)
                .map(|key| Self(Public::SlhDsaSha2_128f(Box::new(key)))),
            Algorithm::MlDsa87 => {
                LatticePublic::from_bytes(bytes).map(|key| Self(Public::MlDsa87(Arc::new(key))))
            }
            Algorithm::SlhDsaSha2_128s => HashedPublic::from_bytes(bytes)
                .map(|key| Self(Public::SlhDsaSha2_128s(Box::new(key)))),
        }
    }

    /// The algorithm whose signatures the key checks.
    #[must_use]
    pub const fn algorithm(&self) -> Algorithm {
        match self.0 {
            Public::Ed25519(_) => Algorithm::Ed25519,
            Public::EcdsaP256(_) => Algorithm::EcdsaP256,
            Public::EcdsaSecp256k1(_) => Algorithm::EcdsaSecp256k1,
            Public::MlDsa65(_) => Algorithm::MlDsa65,
            Public::MlDsa65Ed25519(_) => Algorithm::MlDsa65Ed25519,
            Public::SlhDsaSha2_128f(_) => Algorithm::SlhDsaSha2_128f,
            Public::MlDsa87(_) => Algorithm::MlDsa87,
            Public::SlhDsaSha2_128s(_) => Algorithm::SlhDsaSha2_128s,
        }
    }

    /// The encoded key, [`Algorithm::public_len`] bytes long.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        match &self.0 {
            Public::Ed25519(key) => key.as_bytes(),
            Public::EcdsaP256(point) => &point.encoded,
            Public::EcdsaSecp256k1(point) => &point.encoded,
            Public::MlDsa65(key) => key.as_bytes(),
            Public::MlDsa65Ed25519(key) => key.as_bytes(),
            Public::SlhDsaSha2_128f(key) => key.as_bytes(),
            Public::MlDsa87(key) => key.as_bytes(),
            Public::SlhDsaSha2_128s(key) => key.as_bytes(),
        }
    }

    /// Writes the algorithm, `u8`, then the key with its length, `u32`.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&[self.algorithm().id()])?;
        put_bytes(out, self.as_bytes())
    }

    /// Reads what [`VerifyingKey::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early, name no algorithm, or are no key of it.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let id = reader.read::<u8>()?;
        let algorithm = Algorithm::from_id(id).ok_or(DecodeError::Tag(id))?;
        Self::from_parts(algorithm, reader.bytes()?).ok_or(DecodeError::Invalid)
    }

    /// Whether `signature` is this key's signature over `message`. A
    /// signature of another algorithm never is.
    #[must_use]
    pub fn verify(&self, message: &[u8], signature: &Signature) -> bool {
        use p256::ecdsa::signature::Verifier as _;
        if signature.algorithm != self.algorithm() {
            return false;
        }
        let bytes = signature.as_bytes();
        match &self.0 {
            Public::Ed25519(key) => <&[u8; ed25519_dalek::SIGNATURE_LENGTH]>::try_from(bytes)
                .is_ok_and(|bytes| {
                    key.verify_strict(message, &ed25519_dalek::Signature::from_bytes(bytes))
                        .is_ok()
                }),
            Public::EcdsaP256(point) => p256::ecdsa::Signature::from_slice(bytes)
                .is_ok_and(|ecdsa| point.key.verify(message, &ecdsa).is_ok()),
            Public::EcdsaSecp256k1(point) => k256::ecdsa::Signature::from_slice(bytes)
                .is_ok_and(|ecdsa| point.key.verify(message, &ecdsa).is_ok()),
            Public::MlDsa65(key) => {
                remembered(self.algorithm(), &key.name(), message, bytes, || {
                    key.verify(message, bytes)
                })
            }
            Public::MlDsa65Ed25519(key) => {
                remembered(self.algorithm(), &key.name(), message, bytes, || {
                    key.verify(message, bytes)
                })
            }
            Public::SlhDsaSha2_128f(key) => key.verify(message, bytes),
            Public::MlDsa87(key) => {
                remembered(self.algorithm(), &key.name(), message, bytes, || {
                    key.verify(message, bytes)
                })
            }
            Public::SlhDsaSha2_128s(key) => key.verify(message, bytes),
        }
    }

    /// The key as a DER `SubjectPublicKeyInfo`: what a raw public key
    /// "certificate" holds in TLS (RFC 7250).
    #[must_use]
    pub fn to_spki(&self) -> Vec<u8> {
        der::spki(self.algorithm(), self.as_bytes())
    }

    /// The key in `spki`, or `None` when it is anything but what
    /// [`to_spki`](Self::to_spki) writes for a valid key.
    #[must_use]
    pub fn from_spki(spki: &[u8]) -> Option<Self> {
        let (algorithm, bytes) = der::spki_key(spki)?;
        Self::from_parts(algorithm, bytes)
    }
}

impl fmt::Debug for VerifyingKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "VerifyingKey({self})")
    }
}

impl fmt::Display for VerifyingKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_tagged(f, self.algorithm(), self.as_bytes())
    }
}

impl FromStr for VerifyingKey {
    type Err = InvalidKey;

    /// Reads the text form that `Display` writes.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (algorithm, bytes) = read_tagged(text).map_err(|untagged| match untagged {
            Untagged::Algorithm => InvalidKey::Algorithm,
            Untagged::Hex => InvalidKey::Hex,
        })?;
        Self::from_parts(algorithm, &bytes).ok_or(InvalidKey::Key(algorithm))
    }
}

/// Writes the text form of keys and signatures: `<algorithm>:<hex>`.
fn write_tagged(f: &mut fmt::Formatter<'_>, algorithm: Algorithm, bytes: &[u8]) -> fmt::Result {
    write!(f, "{algorithm}:")?;
    bytes.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
}

/// Why text is not `<algorithm>:<hex>`.
enum Untagged {
    Algorithm,
    Hex,
}

/// Reads what [`write_tagged`] writes.
fn read_tagged(text: &str) -> Result<(Algorithm, Vec<u8>), Untagged> {
    let (name, hex) = text.split_once(':').ok_or(Untagged::Algorithm)?;
    let algorithm = Algorithm::named(name).ok_or(Untagged::Algorithm)?;
    let bytes = from_hex(hex).ok_or(Untagged::Hex)?;
    Ok((algorithm, bytes))
}

/// `bytes` as lowercase hexadecimal digits, which [`from_hex`] reads.
#[must_use]
pub fn to_hex(bytes: &[u8]) -> String {
    let digit = |nibble: u8| char::from_digit(nibble.into(), 16);
    let digits = bytes.iter().flat_map(|byte| [byte >> 4, byte & 15]);
    digits.filter_map(digit).collect()
}

/// The bytes `hex` spells, in lowercase or uppercase hex, two digits per
/// byte, if it is hex.
#[must_use]
pub fn from_hex(hex: &str) -> Option<Vec<u8>> {
    let mut digits = hex.chars();
    let mut bytes = Vec::with_capacity(hex.len().checked_div(2)?);
    while let Some(high) = digits.next() {
        let high = high.to_digit(16)?;
        let low = digits.next()?.to_digit(16)?;
        bytes.push(u8::try_from(high.checked_mul(16)?.checked_add(low)?).ok()?);
    }
    Some(bytes)
}

/// Why text is not a public key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum InvalidKey {
    /// It does not start with the name of an algorithm this build knows,
    /// followed by a colon.
    #[error("not `<algorithm>:<hex>` with a known algorithm")]
    Algorithm,
    /// The key is not an even number of hex digits.
    #[error("the key is not hex")]
    Hex,
    /// The bytes are not a valid key of the algorithm.
    #[error("not a valid {0} public key")]
    Key(Algorithm),
}

/// A signature, tagged with the algorithm that made it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    algorithm: Algorithm,
    /// Exactly [`Algorithm::signature_len`] bytes.
    bytes: Box<[u8]>,
}

impl Signature {
    /// The `algorithm` signature encoded as `bytes`, or `None` when they
    /// are not as long as that algorithm's signatures.
    #[must_use]
    pub fn from_parts(algorithm: Algorithm, bytes: &[u8]) -> Option<Self> {
        (bytes.len() == algorithm.signature_len()).then(|| Self {
            algorithm,
            bytes: bytes.into(),
        })
    }

    /// The `algorithm` signature that no key takes.
    fn void(algorithm: Algorithm) -> Self {
        Self {
            algorithm,
            bytes: std::iter::repeat_n(0, algorithm.signature_len()).collect(),
        }
    }

    /// The algorithm that made the signature.
    #[must_use]
    pub const fn algorithm(&self) -> Algorithm {
        self.algorithm
    }

    /// The encoded signature, [`Algorithm::signature_len`] bytes long.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Writes the algorithm, `u8`, then the signature with its length,
    /// `u32`.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&[self.algorithm.id()])?;
        put_bytes(out, &self.bytes)
    }

    /// Reads what [`Signature::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early, name no algorithm, or are not as long as
    /// its signatures.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let id = reader.read::<u8>()?;
        let algorithm = Algorithm::from_id(id).ok_or(DecodeError::Tag(id))?;
        Self::from_parts(algorithm, reader.bytes()?).ok_or(DecodeError::Invalid)
    }
}

impl fmt::Display for Signature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_tagged(f, self.algorithm, &self.bytes)
    }
}

impl FromStr for Signature {
    type Err = InvalidSignature;

    /// Reads the text form that `Display` writes.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (algorithm, bytes) = read_tagged(text).map_err(|untagged| match untagged {
            Untagged::Algorithm => InvalidSignature::Algorithm,
            Untagged::Hex => InvalidSignature::Hex,
        })?;
        Self::from_parts(algorithm, &bytes).ok_or(InvalidSignature::Length(algorithm))
    }
}

/// Why text is not a signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum InvalidSignature {
    /// It does not start with the name of an algorithm this build knows,
    /// followed by a colon.
    #[error("not `<algorithm>:<hex>` with a known algorithm")]
    Algorithm,
    /// The signature is not an even number of hex digits.
    #[error("the signature is not hex")]
    Hex,
    /// The bytes are not as long as the algorithm's signatures.
    #[error("not as long as a {0} signature")]
    Length(Algorithm),
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use oleaph_codec::Reader;
    use proptest::prelude::*;

    use super::{
        Attempt, Hedge, InvalidKey, InvalidSignature, LatticeSecret, Secret, Signature, SigningKey,
        VerifyingKey,
    };
    use crate::Algorithm;

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_seed(Algorithm::Ed25519, [seed; 32])
    }

    #[test]
    fn signatures_check_out_only_for_their_key_and_message() {
        let signature = key(1).sign(b"message");
        assert_eq!(signature.algorithm(), Algorithm::Ed25519, "tagged");
        assert_eq!(signature.as_bytes().len(), 64, "length");
        let public = key(1).verifying_key();
        assert!(public.verify(b"message", &signature), "own");
        assert!(!public.verify(b"other", &signature), "other message");
        assert!(
            !key(2).verifying_key().verify(b"message", &signature),
            "other key"
        );
        let mut bytes = signature.as_bytes().to_vec();
        if let Some(byte) = bytes.first_mut() {
            *byte ^= 1;
        }
        let damaged = Signature::from_parts(Algorithm::Ed25519, &bytes).unwrap();
        assert!(!public.verify(b"message", &damaged), "damaged");
        assert_eq!(
            Signature::from_parts(Algorithm::Ed25519, &[0; 63]),
            None,
            "short"
        );
    }

    #[test]
    fn keys_know_their_algorithm_and_hide_their_secret() {
        let secret = key(1);
        assert_eq!(secret.algorithm(), Algorithm::Ed25519, "secret");
        let public = secret.verifying_key();
        assert_eq!(public.algorithm(), Algorithm::Ed25519, "public");
        assert_eq!(public.as_bytes().len(), 32, "length");
        assert_eq!(
            format!("{secret:?}"),
            format!("SigningKey(VerifyingKey({public}))"),
            "debug shows the public half"
        );
        assert_eq!(secret.to_pkcs8().len(), 48, "PKCS #8");
    }

    #[test]
    fn text_forms_name_the_algorithm() {
        let public = key(0).verifying_key();
        let text = public.to_string();
        assert!(text.starts_with("ed25519:"), "{text}");
        assert_eq!(text.len(), 8 + 64, "hex");
        assert_eq!(text.parse::<VerifyingKey>(), Ok(public.clone()), "parses");
        assert_eq!(
            text.to_uppercase().replace("ED25519", "ed25519").parse(),
            Ok(public),
            "either case of hex"
        );
        let hex = text.trim_start_matches("ed25519:");
        assert_eq!(
            hex.parse::<VerifyingKey>(),
            Err(InvalidKey::Algorithm),
            "untagged"
        );
        assert_eq!(
            format!("rsa:{hex}").parse::<VerifyingKey>(),
            Err(InvalidKey::Algorithm),
            "unknown"
        );
        assert_eq!(
            format!("ed25519:{hex}0").parse::<VerifyingKey>(),
            Err(InvalidKey::Hex),
            "odd"
        );
        assert_eq!(
            "ed25519:zz".parse::<VerifyingKey>(),
            Err(InvalidKey::Hex),
            "not hex"
        );
        assert_eq!(
            format!("ed25519:{hex}00").parse::<VerifyingKey>(),
            Err(InvalidKey::Key(Algorithm::Ed25519)),
            "too long"
        );
    }

    /// Where `value` lands in a hash table.
    fn hashed(value: &impl std::hash::Hash) -> u64 {
        use std::hash::{BuildHasher as _, BuildHasherDefault, DefaultHasher};
        BuildHasherDefault::<DefaultHasher>::default().hash_one(value)
    }

    #[test]
    fn keys_hash_as_their_encoding() {
        for algorithm in Algorithm::ALL {
            let public = |seed| SigningKey::from_seed(algorithm, [seed; 32]).verifying_key();
            assert_eq!(
                hashed(&public(1)),
                hashed(&public(1)),
                "{algorithm:?}: same"
            );
            assert_ne!(
                hashed(&public(1)),
                hashed(&public(2)),
                "{algorithm:?}: others"
            );
        }
    }

    #[test]
    fn a_signature_reads_back_from_its_text() {
        let signature = key(1).sign(b"message");
        let text = signature.to_string();
        assert_eq!(text.len(), 8 + 128, "hex");
        assert_eq!(text.parse::<Signature>(), Ok(signature), "parses");
        let hex = text.trim_start_matches("ed25519:");
        assert_eq!(
            hex.parse::<Signature>(),
            Err(InvalidSignature::Algorithm),
            "untagged"
        );
        assert_eq!(
            "ed25519:zz".parse::<Signature>(),
            Err(InvalidSignature::Hex),
            "not hex"
        );
        assert_eq!(
            format!("ed25519:{hex}00").parse::<Signature>(),
            Err(InvalidSignature::Length(Algorithm::Ed25519)),
            "too long"
        );
    }

    #[test]
    fn bytes_are_spelled_in_lowercase_hex() {
        let bytes = [0x00, 0x1f, 0xa0, 0xff];
        assert_eq!(super::to_hex(&bytes), "001fa0ff");
        assert_eq!(super::from_hex("001fa0ff").as_deref(), Some(&bytes[..]));
    }

    /// Decodes hex in tests.
    fn hex(text: &str) -> Vec<u8> {
        super::from_hex(text).unwrap()
    }

    #[test]
    fn ecdsa_keys_sign_and_check_as_the_standards_say() {
        // RFC 6979, A.2.5: P-256, SHA-256, "sample".
        let point = hex(concat!(
            "04",
            "60fed4ba255a9d31c961eb74c6356d68c049b8923b61fa6ce669622e60f29fb6",
            "7903fe1008b8bc99a41ae9e95628bc64f2f1b20c2d7e9f5177a3c294d4462299",
        ));
        let vector = VerifyingKey::from_parts(Algorithm::EcdsaP256, &point).unwrap();
        let rfc = Signature::from_parts(
            Algorithm::EcdsaP256,
            &hex(concat!(
                "efd48b2aacb6a8fd1140dd9cd45e81d69d2c877b56aaf991c34d0ea84eaf3716",
                "f7cb1c942d657c41d436c7a1b6e29f65f3e900dbb9aff4064dc4ab2f843acda8",
            )),
        )
        .unwrap();
        assert!(vector.verify(b"sample", &rfc), "the RFC's");
        assert!(!vector.verify(b"test", &rfc), "another message");
        let mut compressed: Vec<u8> = point.iter().copied().take(33).collect();
        if let Some(tag) = compressed.first_mut() {
            *tag = 0x02;
        }
        assert_eq!(
            VerifyingKey::from_parts(Algorithm::EcdsaP256, &compressed),
            None,
            "compressed"
        );
        assert_eq!(
            VerifyingKey::from_parts(Algorithm::EcdsaP256, &[4; 65]),
            None,
            "off the curve"
        );
        for algorithm in [Algorithm::EcdsaP256, Algorithm::EcdsaSecp256k1] {
            let secret = SigningKey::from_seed(algorithm, [1; 32]);
            assert_eq!(secret.algorithm(), algorithm, "{algorithm}");
            let public = secret.verifying_key();
            assert_eq!(public.algorithm(), algorithm, "{algorithm}");
            assert_eq!(
                public.as_bytes().first(),
                Some(&0x04),
                "{algorithm}: uncompressed"
            );
            let signature = secret.sign(b"message");
            assert_eq!(signature.algorithm(), algorithm, "{algorithm}");
            assert!(public.verify(b"message", &signature), "{algorithm}: own");
            assert!(
                !public.verify(b"other", &signature),
                "{algorithm}: other message"
            );
            let other = SigningKey::from_seed(algorithm, [2; 32]).verifying_key();
            assert!(
                !other.verify(b"message", &signature),
                "{algorithm}: other key"
            );
            assert_ne!(other, public, "{algorithm}: keys differ");
        }
    }

    #[test]
    fn a_signature_of_one_algorithm_never_checks_out_for_another() {
        let p256 = SigningKey::from_seed(Algorithm::EcdsaP256, [1; 32]);
        let signature = p256.sign(b"message");
        let relabelled =
            Signature::from_parts(Algorithm::EcdsaSecp256k1, signature.as_bytes()).unwrap();
        assert!(
            !p256.verifying_key().verify(b"message", &relabelled),
            "relabelled"
        );
        let ed25519 = key(1).sign(b"message");
        assert!(
            !p256.verifying_key().verify(b"message", &ed25519),
            "Ed25519's"
        );
    }

    #[test]
    fn secp256k1_takes_only_the_lower_s() {
        use k256::elliptic_curve::ops::Neg as _;
        let secret = SigningKey::from_seed(Algorithm::EcdsaSecp256k1, [1; 32]);
        let signature = secret.sign(b"message");
        let low = k256::ecdsa::Signature::from_slice(signature.as_bytes()).unwrap();
        let (r, s) = low.split_scalars();
        let high = k256::ecdsa::Signature::from_scalars(r, s.neg()).unwrap();
        let high = Signature::from_parts(Algorithm::EcdsaSecp256k1, &high.to_bytes()).unwrap();
        assert!(
            !secret.verifying_key().verify(b"message", &high),
            "the higher s"
        );
    }

    #[test]
    fn ecdsa_keys_encode_as_other_tools_read_them() {
        use k256::pkcs8::{DecodePrivateKey as _, DecodePublicKey as _};
        let p256 = SigningKey::from_seed(Algorithm::EcdsaP256, [1; 32]);
        let read = p256::ecdsa::SigningKey::from_pkcs8_der(&p256.to_pkcs8()).unwrap();
        let spki = p256::ecdsa::VerifyingKey::from_public_key_der(&p256.verifying_key().to_spki());
        assert_eq!(spki.as_ref(), Ok(read.verifying_key()), "P-256");
        let k256 = SigningKey::from_seed(Algorithm::EcdsaSecp256k1, [1; 32]);
        let k256_read = k256::ecdsa::SigningKey::from_pkcs8_der(&k256.to_pkcs8()).unwrap();
        let k256_spki =
            k256::ecdsa::VerifyingKey::from_public_key_der(&k256.verifying_key().to_spki());
        assert_eq!(
            k256_spki.as_ref(),
            Ok(k256_read.verifying_key()),
            "secp256k1"
        );
    }

    #[test]
    fn ml_dsa_87_keys_sign_and_check_as_aws_lc_does() {
        use aws_lc_rs::signature::VerificationAlgorithm as _;
        use aws_lc_rs::signature::{KeyPair as _, ML_DSA_87, ML_DSA_87_SIGNING, PqdsaKeyPair};
        let secret = SigningKey::from_seed(Algorithm::MlDsa87, [1; 32]);
        let public = secret.verifying_key();
        let theirs = PqdsaKeyPair::from_seed(&ML_DSA_87_SIGNING, &[1; 32]).unwrap();
        assert_eq!(
            theirs.public_key().as_ref(),
            public.as_bytes(),
            "the same seed gives the same key"
        );
        let read = PqdsaKeyPair::from_pkcs8(&ML_DSA_87_SIGNING, &secret.to_pkcs8()).unwrap();
        assert_eq!(read.public_key().as_ref(), public.as_bytes(), "PKCS #8");
        assert_eq!(
            VerifyingKey::from_spki(&public.to_spki()),
            Some(public.clone()),
            "SPKI"
        );
        let ours = secret.sign(b"message");
        assert_eq!(ours.as_bytes().len(), 4627, "length");
        assert!(
            ML_DSA_87
                .verify_sig(public.as_bytes(), b"message", ours.as_bytes())
                .is_ok(),
            "theirs checks ours"
        );
        let mut bytes = vec![0; 4627];
        assert_eq!(
            theirs.sign(b"message", &mut bytes),
            Ok(4627),
            "theirs signs"
        );
        let signature = Signature::from_parts(Algorithm::MlDsa87, &bytes).unwrap();
        assert!(public.verify(b"message", &signature), "ours checks theirs");
        assert!(!public.verify(b"other", &signature), "another message");
        let sixty_five = SigningKey::from_seed(Algorithm::MlDsa65, [1; 32]);
        assert!(
            !sixty_five.verifying_key().verify(b"message", &signature),
            "an ML-DSA-65 key of the same seed"
        );
    }

    #[test]
    fn ml_dsa_keys_sign_and_check_as_aws_lc_does() {
        use aws_lc_rs::signature::{KeyPair as _, ML_DSA_65, ML_DSA_65_SIGNING, PqdsaKeyPair};
        use aws_lc_rs::signature::{UnparsedPublicKey, VerificationAlgorithm as _};
        let secret = SigningKey::from_seed(Algorithm::MlDsa65, [1; 32]);
        let public = secret.verifying_key();
        let theirs = PqdsaKeyPair::from_seed(&ML_DSA_65_SIGNING, &[1; 32]).unwrap();
        assert_eq!(
            theirs.public_key().as_ref(),
            public.as_bytes(),
            "the same seed gives the same key"
        );
        let read = PqdsaKeyPair::from_pkcs8(&ML_DSA_65_SIGNING, &secret.to_pkcs8()).unwrap();
        assert_eq!(read.public_key().as_ref(), public.as_bytes(), "PKCS #8");
        assert_eq!(secret.to_pkcs8().len(), 54, "PKCS #8 holds the seed alone");
        assert_eq!(
            secret,
            SigningKey::from_seed(Algorithm::MlDsa65, [1; 32]),
            "secrets compare by their seed"
        );
        assert_ne!(
            secret,
            SigningKey::from_seed(Algorithm::MlDsa65, [2; 32]),
            "another seed"
        );
        assert_eq!(public.to_spki().len(), 1974, "SPKI");
        let ours = secret.sign(b"message");
        assert_eq!(ours.as_bytes().len(), 3309, "length");
        assert_ne!(secret.sign(b"message"), ours, "never twice alike");
        assert!(
            ML_DSA_65
                .verify_sig(public.as_bytes(), b"message", ours.as_bytes())
                .is_ok(),
            "theirs checks ours"
        );
        let mut bytes = vec![0; 3309];
        assert_eq!(
            theirs.sign(b"message", &mut bytes),
            Ok(3309),
            "theirs signs"
        );
        let signature = Signature::from_parts(Algorithm::MlDsa65, &bytes).unwrap();
        assert!(public.verify(b"message", &signature), "ours checks theirs");
        assert!(!public.verify(b"other", &signature), "another message");
        let other = SigningKey::from_seed(Algorithm::MlDsa65, [2; 32]).verifying_key();
        assert!(!other.verify(b"message", &signature), "another key");
        assert!(
            UnparsedPublicKey::new(&ML_DSA_65, other.as_bytes())
                .verify(b"message", &bytes)
                .is_err(),
            "theirs refuses another key"
        );
        let mut damaged = bytes;
        if let Some(byte) = damaged.last_mut() {
            *byte ^= 1;
        }
        let damaged = Signature::from_parts(Algorithm::MlDsa65, &damaged).unwrap();
        assert!(!public.verify(b"message", &damaged), "damaged hint");
    }

    #[test]
    fn a_repeatable_key_signs_one_message_always_alike() {
        for algorithm in Algorithm::ALL {
            let fresh = SigningKey::from_seed(algorithm, [1; 32]);
            let secret = fresh.clone().repeatable();
            assert_eq!(secret, fresh, "{algorithm}: the same key");
            let signature = secret.sign(b"message");
            assert_eq!(secret.sign(b"message"), signature, "{algorithm}: alike");
            assert!(
                fresh.verifying_key().verify(b"message", &signature),
                "{algorithm}: checks out"
            );
        }
    }

    #[test]
    fn a_signature_made_wrong_never_leaves_the_key() {
        let (mut secret, public) = LatticeSecret::from_seed([1; 32]);
        secret.damage();
        let damaged = SigningKey::holding(Secret::MlDsa65(Arc::new(secret), Arc::new(public)));
        let attempts: Vec<Signature> = Attempt::all(Hedge::Fresh)
            .map(|attempt| damaged.attempt(&attempt, b"message").unwrap())
            .collect();
        let sound: Vec<bool> = attempts
            .iter()
            .map(|signature| damaged.verifying_key().verify(b"message", signature))
            .collect();
        assert_eq!(sound, [false, true], "the faster signer errs");
        let signature = damaged.sign(b"message");
        assert!(
            damaged.verifying_key().verify(b"message", &signature),
            "the other signs in its place"
        );
    }

    #[test]
    fn a_key_whose_every_signature_is_wrong_gives_out_none() {
        // Neither signer's key is the public key's.
        let (secret, _) = LatticeSecret::from_seed([1; 32]);
        let (_, public) = LatticeSecret::from_seed([2; 32]);
        let broken = SigningKey::holding(Secret::MlDsa65(Arc::new(secret), Arc::new(public)));
        assert_eq!(
            broken.sign(b"message"),
            Signature::void(Algorithm::MlDsa65),
            "nothing of the key"
        );
    }

    #[test]
    fn no_key_takes_a_void_signature() {
        for algorithm in Algorithm::ALL {
            let void = Signature::void(algorithm);
            assert_eq!(void.as_bytes().len(), algorithm.signature_len());
            let public = SigningKey::from_seed(algorithm, [1; 32]).verifying_key();
            assert!(!public.verify(b"message", &void), "{algorithm}");
        }
    }

    #[test]
    fn ml_dsa_keys_encode_as_other_tools_read_them() {
        use ml_dsa::pkcs8::{DecodePrivateKey as _, DecodePublicKey as _};
        let secret = SigningKey::from_seed(Algorithm::MlDsa65, [1; 32]);
        let read =
            ml_dsa::SigningKey::<ml_dsa::MlDsa65>::from_pkcs8_der(&secret.to_pkcs8()).unwrap();
        let spki = ml_dsa::VerifyingKey::<ml_dsa::MlDsa65>::from_public_key_der(
            &secret.verifying_key().to_spki(),
        )
        .unwrap();
        assert_eq!(read.to_seed().as_slice(), [1; 32].as_slice(), "PKCS #8");
        assert_eq!(
            spki.encode().as_slice(),
            secret.verifying_key().as_bytes(),
            "SPKI"
        );
    }

    fn algorithms() -> impl Strategy<Value = Algorithm> {
        proptest::sample::select(Algorithm::ALL.to_vec())
    }

    proptest! {
        #[test]
        fn signatures_round_trip(
            algorithm in algorithms(),
            seed in any::<[u8; 32]>(),
            message in any::<Vec<u8>>(),
        ) {
            let key = SigningKey::from_seed(algorithm, seed);
            let signature = key.sign(&message);
            prop_assert!(key.verifying_key().verify(&message, &signature));
            let mut bytes = Vec::new();
            signature.encode(&mut bytes).unwrap();
            let mut reader = Reader::new(&bytes);
            prop_assert_eq!(Signature::decode(&mut reader), Ok(signature.clone()));
            prop_assert_eq!(reader.finish(), Ok(()));
            prop_assert_eq!(signature.to_string().parse::<Signature>(), Ok(signature));
        }

        #[test]
        fn public_keys_round_trip(algorithm in algorithms(), seed in any::<[u8; 32]>()) {
            let public = SigningKey::from_seed(algorithm, seed).verifying_key();
            prop_assert_eq!(
                VerifyingKey::from_parts(public.algorithm(), public.as_bytes()),
                Some(public.clone())
            );
            prop_assert_eq!(VerifyingKey::from_spki(&public.to_spki()), Some(public.clone()));
            let mut bytes = Vec::new();
            public.encode(&mut bytes).unwrap();
            let mut reader = Reader::new(&bytes);
            prop_assert_eq!(VerifyingKey::decode(&mut reader), Ok(public.clone()));
            prop_assert_eq!(reader.finish(), Ok(()));
            prop_assert_eq!(public.to_string().parse::<VerifyingKey>(), Ok(public));
        }
    }
}
