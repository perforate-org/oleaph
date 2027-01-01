//! ML-DSA keys (FIPS 204): ML-DSA-65 alone and as the post-quantum half
//! of the composite with Ed25519 (RFC 10073, `id-MLDSA65-Ed25519-SHA512`),
//! and ML-DSA-87 alone, for keys that sign rarely and live for years.
//!
//! A composite signature is two signatures over one message
//! representative, and checks out only when both do: it stays
//! unforgeable while either ML-DSA or Ed25519 does, which is what a
//! cluster wants while ML-DSA is young. The representative binds the
//! composite's label, which ML-DSA also signs as its context string, so
//! neither half can be cut out and passed off as a signature of its own
//! algorithm:
//!
//! ```text
//! M' = "CompositeAlgorithmSignatures2025" | "COMPSIG-MLDSA65-Ed25519-SHA512" | 0 | SHA-512(M)
//! signature = ML-DSA.Sign(M', ctx = label) [3309] | Ed25519.Sign(M') [64]
//! public key = ML-DSA key [1952] | Ed25519 key [32]
//! ```
//!
//! Two crates implement ML-DSA here. `libcrux_ml_dsa` signs and checks;
//! `ml_dsa` makes the keys, and signs where a signature of the first did
//! not check. Every signature is checked by the one, whatever the key or
//! the processor: members that judged a signature differently would fork.
//! `tests/lattices` holds it against others.
//!
//! `ml_dsa` signs through its `ML-DSA.Sign_internal`, given the message as
//! FIPS 204's `ML-DSA.Sign` frames it, so that a context string costs no
//! fallible call; checking goes through the other crate's `ML-DSA.Verify`,
//! so a mistake in that frame would fail every check.

use std::collections::{BTreeSet, VecDeque};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use libcrux_ml_dsa::{MLDSASignature, MLDSAVerificationKey};
use ml_dsa::{MlDsa65, MlDsaParams};
use sha2::Digest as _;
#[cfg(not(feature = "verify"))]
use verus_builtin_macros::verus;
#[cfg(feature = "verify")]
use vstd::prelude::*;
use zeroize::{Zeroize, Zeroizing};

use crate::Algorithm;
use crate::derived::Derived;
use crate::key::scheme::attempt::{Attempt, Maker};

use self::recent::{Name, Recent};

mod recent;

/// The length of an ML-DSA-65 signature.
const LATTICE_SIGNATURE_LEN: usize = Algorithm::MlDsa65.signature_len();

/// The length of a composite public key.
const HYBRID_PUBLIC_LEN: usize = Algorithm::MlDsa65Ed25519.public_len();

/// Every composite signature's representative starts with this.
const PREFIX: &[u8] = b"CompositeAlgorithmSignatures2025";

/// The label of `id-MLDSA65-Ed25519-SHA512`.
const LABEL: &[u8] = b"COMPSIG-MLDSA65-Ed25519-SHA512";

/// The length of [`LABEL`], as FIPS 204 encodes it. A test checks it.
const LABEL_LEN: u8 = 30;

/// The context string an ML-DSA signature is made under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Context {
    /// A plain ML-DSA signature: the empty string.
    Bare,
    /// The ML-DSA half of a composite: its label.
    Composite,
}

impl Context {
    const fn bytes(self) -> &'static [u8] {
        match self {
            Self::Bare => &[],
            Self::Composite => LABEL,
        }
    }

    /// The length of [`bytes`](Self::bytes), which FIPS 204 encodes in
    /// one byte.
    const fn len(self) -> u8 {
        match self {
            Self::Bare => 0,
            Self::Composite => LABEL_LEN,
        }
    }
}

/// A parameter set of `libcrux_ml_dsa`, which signs faster and checks every
/// signature. Its signatures are those of `ml_dsa`, byte for byte, given the
/// same randomness.
pub(crate) trait Swift: MlDsaParams + 'static {
    /// The signing key as FIPS 204 encodes it, which that signer reads.
    type Key: Clone + Zeroize;

    /// A public key with all that a check derives from it alone.
    type Expanded: Send + Sync;

    /// The key whose seed is `seed`.
    fn key(seed: [u8; 32]) -> Self::Key;

    /// The signature of `key` over `message` under `context`, with
    /// `noise` as FIPS 204's `rnd`, unless the signer gave up.
    fn sign(key: &Self::Key, context: &[u8], message: &[u8], noise: [u8; 32]) -> Option<Box<[u8]>>;

    /// The public key `encoded`, expanded, if it has the set's length.
    fn expand(encoded: &[u8]) -> Option<Self::Expanded>;

    /// `ML-DSA.Verify` of `signature` over `message` under `context`.
    /// `sigDecode` refuses a hint not in its one encoding, so a signature
    /// cannot be altered and still check.
    fn check(key: &Self::Expanded, context: &[u8], message: &[u8], signature: &[u8]) -> bool;

    /// The expanded public keys of the set lately used.
    fn recent() -> &'static Mutex<Recent<Self::Expanded>>;
}

/// Makes `$params` [`Swift`] with the functions of `$module`, and `$key`
/// the key they read.
macro_rules! swift {
    ($params:ty, $key:ident, $module:ident, $encoded:ident) => {
        /// An encoded signing key of its parameter set.
        #[derive(Clone)]
        pub(crate) struct $key(libcrux_ml_dsa::$module::$encoded);

        impl Zeroize for $key {
            fn zeroize(&mut self) {
                self.0.as_mut_slice().zeroize();
            }
        }

        #[cfg(test)]
        impl AsMut<[u8]> for $key {
            fn as_mut(&mut self) -> &mut [u8] {
                self.0.as_mut_slice()
            }
        }

        impl Swift for $params {
            type Key = $key;
            type Expanded = libcrux_ml_dsa::$module::ExpandedVerificationKey;

            fn key(seed: [u8; 32]) -> $key {
                $key(libcrux_ml_dsa::$module::generate_key_pair(seed).signing_key)
            }

            fn sign(
                key: &$key,
                context: &[u8],
                message: &[u8],
                noise: [u8; 32],
            ) -> Option<Box<[u8]>> {
                libcrux_ml_dsa::$module::sign(&key.0, message, context, noise)
                    .ok()
                    .map(|signature| Box::from(signature.as_slice()))
            }

            fn expand(encoded: &[u8]) -> Option<Self::Expanded> {
                let key = MLDSAVerificationKey::new(encoded.try_into().ok()?);
                Some(Self::Expanded::new(&key))
            }

            fn check(
                key: &Self::Expanded,
                context: &[u8],
                message: &[u8],
                signature: &[u8],
            ) -> bool {
                signature.try_into().is_ok_and(|bytes| {
                    key.verify(message, context, &MLDSASignature::new(bytes))
                        .is_ok()
                })
            }

            fn recent() -> &'static Mutex<Recent<Self::Expanded>> {
                static KEYS: Mutex<Recent<<$params as Swift>::Expanded>> =
                    Mutex::new(Recent::new());
                &KEYS
            }
        }
    };
}

swift!(MlDsa65, Key65, ml_dsa_65, MLDSA65SigningKey);
swift!(ml_dsa::MlDsa87, Key87, ml_dsa_87, MLDSA87SigningKey);

/// An ML-DSA secret key of parameter set `P`, ML-DSA-65 unless named,
/// alone or as a composite's half. It does not hold its public key:
/// whoever holds the secret keeps that, so that a composite does not hold
/// the 36 KiB expanded key twice.
///
/// It signs with either of two implementations, the one that checks
/// signatures ([`LatticePublic`]), which is faster, or the other, each with
/// its own copy of the key.
#[derive(Clone)]
pub(crate) struct LatticeSecret<P: Swift = MlDsa65> {
    seed: Zeroizing<[u8; 32]>,
    expanded: ml_dsa::ExpandedSigningKey<P>,
    /// The same key, as the faster signer reads it.
    swift: Zeroizing<P::Key>,
}

impl<P: Swift> LatticeSecret<P> {
    /// The key whose seed, FIPS 204's `ξ`, is `seed`, and its public key.
    pub(crate) fn from_seed(seed: [u8; 32]) -> (Self, LatticePublic<P>) {
        let expanded = ml_dsa::ExpandedSigningKey::<P>::from_seed(&seed.into());
        let public = LatticePublic {
            encoded: expanded.verifying_key().encode(),
        };
        let lattice = Self {
            seed: Zeroizing::new(seed),
            expanded,
            swift: Zeroizing::new(P::key(seed)),
        };
        (lattice, public)
    }

    /// Damages the faster signer's copy of the key, in FIPS 204's `tr`, so
    /// that every signature it makes is wrong.
    #[cfg(test)]
    pub(crate) fn damage(&mut self)
    where
        P::Key: AsMut<[u8]>,
    {
        if let Some(byte) = self.swift.as_mut().get_mut(64) {
            *byte ^= 1;
        }
    }

    /// The seed, as PKCS #8 stores the key.
    pub(crate) fn seed(&self) -> &[u8; 32] {
        &self.seed
    }

    /// `attempt`'s plain ML-DSA signature over `message`, unless its maker
    /// gave up.
    pub(crate) fn sign(&self, attempt: &Attempt, message: &[u8]) -> Option<Box<[u8]>> {
        self.sign_in(Context::Bare, attempt, message)
    }

    /// `ML-DSA.Sign` of `message` under `context`, as `attempt` has it.
    fn sign_in(&self, context: Context, attempt: &Attempt, message: &[u8]) -> Option<Box<[u8]>> {
        // All zeroes for the randomness is FIPS 204's deterministic
        // variant.
        let noise = attempt.noise().copied().unwrap_or_default();
        match attempt.maker() {
            Maker::Swift => P::sign(&self.swift, context.bytes(), message, noise),
            Maker::Steady => {
                let framed: [&[u8]; 3] = [&[0, context.len()], context.bytes(), message];
                let signature = self.expanded.sign_internal(&framed, &noise.into());
                Some(Box::from(signature.encode().as_slice()))
            }
        }
    }
}

impl<P: Swift> PartialEq for LatticeSecret<P> {
    /// `ml_dsa` compares expanded keys in constant time.
    fn eq(&self, other: &Self) -> bool {
        self.expanded == other.expanded
    }
}

impl<P: Swift> Eq for LatticeSecret<P> {}

/// An ML-DSA public key of parameter set `P`, ML-DSA-65 unless named, as
/// FIPS 204 encodes it. Checking a signature takes its expanded matrix,
/// about 36 KiB for ML-DSA-65, which takes longer to make than a signature
/// to check: [`Recent`] keeps those lately used, so that a key that is only
/// passed on, or whose signature was checked before, does without.
#[derive(Clone)]
pub(crate) struct LatticePublic<P: MlDsaParams = MlDsa65> {
    encoded: ml_dsa::EncodedVerifyingKey<P>,
}

impl<P: Swift> LatticePublic<P> {
    /// The key encoded as `bytes`: any string of the right length is one,
    /// since `pkDecode` takes any.
    pub(crate) fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let encoded = ml_dsa::EncodedVerifyingKey::<P>::try_from(bytes).ok()?;
        Some(Self { encoded })
    }

    /// The key with its matrix, as [`Recent`] keeps it.
    fn expanded(&self) -> Option<Arc<P::Expanded>> {
        let recent = P::recent();
        // A thread that panicked holding the keys left them usable: at
        // worst it lost some.
        let known = recent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&self.encoded);
        known.or_else(|| {
            let key = Arc::new(P::expand(&self.encoded)?);
            let _gone = recent
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .keep(&self.encoded, Arc::clone(&key));
            Some(key)
        })
    }

    /// What names the key among all others: the hash of its encoding, which
    /// [`Recent`] has for those lately used.
    pub(crate) fn name(&self) -> Name {
        P::recent()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .name(&self.encoded)
            .unwrap_or_else(|| recent::name(&self.encoded))
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.encoded
    }

    /// Whether `signature` is a plain ML-DSA signature over `message`.
    pub(crate) fn verify(&self, message: &[u8], signature: &[u8]) -> bool {
        self.verify_in(Context::Bare, message, signature)
    }

    /// [`Swift::check`] of `signature` over `message` under `context`.
    fn verify_in(&self, context: Context, message: &[u8], signature: &[u8]) -> bool {
        self.expanded()
            .is_some_and(|key| P::check(&key, context.bytes(), message, signature))
    }
}

/// How many good signatures [`remembered`] keeps.
const REMEMBERED: usize = 1 << 12;

/// The good signatures checked lately, by [`Checked::digest`].
static CHECKED: Mutex<Checked> = Mutex::new(Checked {
    order: VecDeque::new(),
    held: BTreeSet::new(),
});

/// What the digests of [`Checked`] are derived in.
const CHECKED_CONTEXT: &str = "oleaph 2026-12 checked signature";
static CHECKED_KEY: LazyLock<Derived> = LazyLock::new(|| Derived::from_context(CHECKED_CONTEXT));

/// Good signatures, by the digest of what each signed with which key,
/// oldest first in `order`.
struct Checked {
    order: VecDeque<[u8; 32]>,
    held: BTreeSet<[u8; 32]>,
}

impl Checked {
    /// What names `signature` by the key of `algorithm` called `key`, over
    /// `message`: each length-prefixed, so that no two triples run together
    /// alike.
    fn digest(algorithm: Algorithm, key: &[u8], message: &[u8], signature: &[u8]) -> [u8; 32] {
        // BLAKE3: a signature is kilobytes, and the digest is taken for
        // every one checked, remembered or not.
        let [of_key, of_message, of_signature] = [key, message, signature]
            .map(|part| u64::try_from(part.len()).unwrap_or(u64::MAX).to_le_bytes());
        CHECKED_KEY.hash([
            &[algorithm.id()],
            &of_key,
            key,
            &of_message,
            message,
            &of_signature,
            signature,
        ])
    }

    /// Keeps `digest`, and lets the oldest go once it keeps more than
    /// [`REMEMBERED`]: one comes in at a time, so one goes.
    fn keep(&mut self, digest: [u8; 32]) {
        if !self.held.insert(digest) {
            return;
        }
        self.order.push_back(digest);
        if self.order.len() > REMEMBERED
            && let Some(oldest) = self.order.pop_front()
        {
            let _gone = self.held.remove(&oldest);
        }
    }
}

/// Whether `signature` over `message` is good by the key of `algorithm`
/// called `key`, as no other is, as `check` says, or as it said lately: a
/// signature that checked out is not checked again,
/// so that whoever checks one first, off a hold that others wait for,
/// spares the holder. Only a good signature is kept, so a forgery is
/// checked each time it comes.
pub(crate) fn remembered(
    algorithm: Algorithm,
    key: &[u8],
    message: &[u8],
    signature: &[u8],
    check: impl FnOnce() -> bool,
) -> bool {
    let digest = Checked::digest(algorithm, key, message, signature);
    // A thread that panicked holding the set left it whole: each change
    // keeps `order` and `held` alike before it can.
    if CHECKED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .held
        .contains(&digest)
    {
        return true;
    }
    let good = check();
    if good {
        CHECKED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .keep(digest);
    }
    good
}

impl<P: MlDsaParams> PartialEq for LatticePublic<P> {
    fn eq(&self, other: &Self) -> bool {
        self.encoded == other.encoded
    }
}

impl<P: MlDsaParams> Eq for LatticePublic<P> {}

impl<P: MlDsaParams> std::hash::Hash for LatticePublic<P> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.encoded.as_slice().hash(state);
    }
}

/// A composite ML-DSA-65 and Ed25519 secret key.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct HybridSecret {
    lattice: LatticeSecret,
    classic: ed25519_dalek::SigningKey,
    public: Arc<HybridPublic>,
}

impl HybridSecret {
    /// The key whose secret is `seed`: each half's seed is derived from
    /// it, so that the halves are unrelated.
    pub(crate) fn from_seed(seed: [u8; 32]) -> Self {
        let (lattice, lattice_public) = LatticeSecret::from_seed(blake3::derive_key(
            "oleaph 2026-12 composite ml-dsa-65 seed",
            &seed,
        ));
        let classic = ed25519_dalek::SigningKey::from_bytes(&blake3::derive_key(
            "oleaph 2026-12 composite ed25519 seed",
            &seed,
        ));
        let public = HybridPublic::new(lattice_public, classic.verifying_key());
        Self {
            lattice,
            classic,
            public: Arc::new(public),
        }
    }

    pub(crate) const fn public(&self) -> &Arc<HybridPublic> {
        &self.public
    }

    /// The private key as RFC 10073 serializes it: the ML-DSA seed, then
    /// the Ed25519 seed. The bytes are as secret as the key.
    pub(crate) fn private_key(&self) -> Zeroizing<Vec<u8>> {
        Zeroizing::new([self.lattice.seed().as_slice(), self.classic.as_bytes()].concat())
    }

    /// Both halves' signatures over `message`'s representative, as
    /// `attempt` has them, unless its maker gave up.
    pub(crate) fn sign(&self, attempt: &Attempt, message: &[u8]) -> Option<Box<[u8]>> {
        use ed25519_dalek::Signer as _;
        let represented = representative(message);
        let lattice = self
            .lattice
            .sign_in(Context::Composite, attempt, &represented)?;
        let classic = self.classic.sign(&represented).to_bytes();
        Some([&*lattice, classic.as_slice()].concat().into_boxed_slice())
    }
}

verus! {

/// A composite ML-DSA-65 and Ed25519 public key, with its encoding.
#[derive(Clone)]
#[verifier::external_derive]
#[verifier::external_body]
pub(crate) struct HybridPublic {
    lattice: LatticePublic,
    classic: ed25519_dalek::VerifyingKey,
    encoded: [u8; HYBRID_PUBLIC_LEN],
}

/// The two halves of a composite `signature`, ML-DSA's then Ed25519's, if
/// it is just as long as both. Trusted: it splits a slice.
#[verifier::external_body]
fn halves(signature: &[u8]) -> (halves: Option<(&[u8], &[u8])>)
    ensures
        match halves {
            Some((lattice, classic)) => {
                &&& signature@ == lattice@ + classic@
                &&& lattice@.len() == 3309
                &&& classic@.len() == 64
            },
            None => signature@.len() != 3309 + 64,
        },
{
    signature
        .split_at_checked(LATTICE_SIGNATURE_LEN)
        .filter(|(_, classic)| classic.len() == ed25519_dalek::SIGNATURE_LENGTH)
}

/// The message both halves sign, in proofs: the bytes [`representative`]
/// writes, of which nothing is known.
uninterp spec fn represented(message: Seq<u8>) -> Seq<u8>;

/// Whether `signature` is the ML-DSA half of `key` over `message` under
/// the composite's label, in proofs, of which nothing is known.
uninterp spec fn lattice_attests(key: HybridPublic, message: Seq<u8>, signature: Seq<u8>) -> bool;

/// Whether `signature` is the Ed25519 half of `key` over `message`, in
/// proofs, of which nothing is known.
uninterp spec fn classic_attests(key: HybridPublic, message: Seq<u8>, signature: Seq<u8>) -> bool;

/// The message both halves of a composite sign for `message`: `M'`.
/// Trusted: it hashes.
#[verifier::external_body]
fn representative(message: &[u8]) -> (written: Vec<u8>)
    ensures
        written@ == represented(message@),
{
    [
        PREFIX,
        LABEL,
        &[0],
        sha2::Sha512::digest(message).as_slice(),
    ]
    .concat()
}

impl HybridPublic {
    #[verifier::external]
    fn new(lattice: LatticePublic, classic: ed25519_dalek::VerifyingKey) -> Self {
        let mut encoded = [0; HYBRID_PUBLIC_LEN];
        encoded
            .iter_mut()
            .zip(lattice.as_bytes().iter().chain(classic.as_bytes()))
            .for_each(|(to, from)| *to = *from);
        Self {
            lattice,
            classic,
            encoded,
        }
    }

    /// The key encoded as `bytes`, if they are the right length and their
    /// Ed25519 half is a valid key.
    #[verifier::external]
    pub(crate) fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let (lattice, classic) = bytes.split_at_checked(Algorithm::MlDsa65.public_len())?;
        let classic = ed25519_dalek::VerifyingKey::from_bytes(classic.try_into().ok()?).ok()?;
        Some(Self::new(LatticePublic::from_bytes(lattice)?, classic))
    }

    /// What names the key among all others: the name of its ML-DSA half,
    /// then the other.
    #[verifier::external]
    pub(crate) fn name(&self) -> [u8; 64] {
        let mut name = [0; 64];
        let lattice = self.lattice.name();
        let halves = lattice.iter().chain(self.classic.as_bytes());
        name.iter_mut().zip(halves).for_each(|(to, from)| *to = *from);
        name
    }

    #[verifier::external]
    pub(crate) const fn as_bytes(&self) -> &[u8] {
        &self.encoded
    }

    /// Whether `signature` is the key's over `message`, in proofs: it is as
    /// long as the two halves, and each half signs the one representative
    /// of the message.
    pub(crate) closed spec fn attests(self, message: Seq<u8>, signature: Seq<u8>) -> bool {
        &&& signature.len() == 3309 + 64
        &&& lattice_attests(self, represented(message), signature.take(3309))
        &&& classic_attests(self, represented(message), signature.skip(3309))
    }

    /// Whether both halves of `signature` are this key's over `message`'s
    /// representative.
    pub(crate) fn verify(&self, message: &[u8], signature: &[u8]) -> (valid: bool)
        ensures
            valid == self.attests(message@, signature@),
    {
        let Some((lattice, classic)) = halves(signature) else {
            return false;
        };
        assert(signature@.take(3309) =~= lattice@);
        assert(signature@.skip(3309) =~= classic@);
        let represented = representative(message);
        self.lattice_verifies(represented.as_slice(), lattice)
            && self.classic_verifies(represented.as_slice(), classic)
    }

    /// Whether `signature` is the ML-DSA half's over `represented`, under
    /// the composite's label. Trusted: another crate checks it.
    #[verifier::external_body]
    fn lattice_verifies(&self, represented: &[u8], signature: &[u8]) -> (valid: bool)
        ensures
            valid == lattice_attests(*self, represented@, signature@),
    {
        self.lattice
            .verify_in(Context::Composite, represented, signature)
    }

    /// Whether `signature` is the Ed25519 half's over `represented`.
    /// Trusted: another crate checks it.
    #[verifier::external_body]
    fn classic_verifies(&self, represented: &[u8], signature: &[u8]) -> (valid: bool)
        ensures
            valid == classic_attests(*self, represented@, signature@),
    {
        ed25519_dalek::Signature::from_slice(signature)
            .is_ok_and(|signature| self.classic.verify_strict(represented, &signature).is_ok())
    }
}

} // verus!

impl PartialEq for HybridPublic {
    fn eq(&self, other: &Self) -> bool {
        self.encoded == other.encoded
    }
}

impl Eq for HybridPublic {}

impl std::hash::Hash for HybridPublic {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.encoded.hash(state);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use ml_dsa::MlDsa65;

    use super::{
        Checked, Context, HybridPublic, HybridSecret, LABEL, LatticePublic, LatticeSecret,
        REMEMBERED, Swift, remembered, representative,
    };
    use crate::Algorithm;
    use crate::key::scheme::attempt::{Attempt, Hedge};
    use zeroize::Zeroize as _;

    #[test]
    fn a_key_is_expanded_once_while_it_is_used() {
        let key = |seed: usize| {
            let mut bytes = vec![0; Algorithm::MlDsa65.public_len()];
            bytes[..8].copy_from_slice(&seed.to_le_bytes());
            LatticePublic::<MlDsa65>::from_bytes(&bytes).unwrap()
        };
        let one = key(0).expanded().unwrap();
        assert!(Arc::ptr_eq(&one, &key(0).expanded().unwrap()), "shared");
        assert!(!Arc::ptr_eq(&one, &key(1).expanded().unwrap()), "another");
    }

    #[test]
    fn a_key_is_called_the_same_whether_it_was_used_or_not() {
        let mut encoded = [0xB7; Algorithm::MlDsa65.public_len()];
        let key = LatticePublic::<MlDsa65>::from_bytes(&encoded).unwrap();
        let name = key.name();
        assert_eq!(name, *blake3::hash(&encoded).as_bytes(), "not used yet");
        assert!(key.expanded().is_some());
        assert_eq!(name, key.name(), "used");
        encoded[1951] ^= 1;
        let other = LatticePublic::<MlDsa65>::from_bytes(&encoded).unwrap();
        assert_ne!(name, other.name(), "another");
    }

    #[test]
    fn a_composite_is_called_by_both_its_halves() {
        let key = |lattice, classic| {
            let lattice = LatticeSecret::from_seed([lattice; 32]).1;
            let classic = ed25519_dalek::SigningKey::from_bytes(&[classic; 32]);
            HybridPublic::new(lattice, classic.verifying_key())
        };
        let one = key(1, 1);
        let name = one.name();
        assert_eq!(name[..32], one.lattice.name());
        assert_eq!(&name[32..], one.classic.as_bytes());
        assert_ne!(name, key(2, 1).name(), "another first half");
        assert_ne!(name, key(1, 2).name(), "another second half");
    }

    #[test]
    fn contexts_know_their_length() {
        for context in [Context::Bare, Context::Composite] {
            assert_eq!(
                usize::from(context.len()),
                context.bytes().len(),
                "{context:?}"
            );
        }
    }

    #[test]
    fn the_representative_is_rfc_10073_s() {
        let represented = representative(b"message");
        assert_eq!(represented.len(), 32 + 30 + 1 + 64, "length");
        assert_eq!(
            represented.get(..32),
            Some(b"CompositeAlgorithmSignatures2025".as_slice()),
            "prefix"
        );
        assert_eq!(represented.get(32..62), Some(LABEL), "label");
        assert_eq!(represented.get(62), Some(&0), "empty context");
    }

    #[test]
    fn secret_keys_are_equal_when_their_seeds_are() {
        let (one, _) = LatticeSecret::<MlDsa65>::from_seed([1; 32]);
        let (again, _) = LatticeSecret::<MlDsa65>::from_seed([1; 32]);
        let (two, _) = LatticeSecret::<MlDsa65>::from_seed([2; 32]);
        assert!(one == again, "the same seed");
        assert!(one != two, "two seeds");
    }

    #[test]
    fn public_keys_are_equal_when_their_encodings_are() {
        let (_, one) = LatticeSecret::<MlDsa65>::from_seed([1; 32]);
        let (_, two) = LatticeSecret::<MlDsa65>::from_seed([2; 32]);
        assert!(
            LatticePublic::from_bytes(one.as_bytes()) == Some(one.clone()),
            "an ML-DSA key and its encoding"
        );
        assert!(one != two, "two ML-DSA keys");
        let first = HybridSecret::from_seed([1; 32]);
        let second = HybridSecret::from_seed([2; 32]);
        assert!(
            HybridPublic::from_bytes(first.public().as_bytes()).as_ref() == Some(&**first.public()),
            "a composite key and its encoding"
        );
        assert!(first.public() != second.public(), "two composite keys");
    }

    #[test]
    fn a_bare_signature_is_the_crate_s_own() {
        // The message framed here gives the signature `ml_dsa` makes when
        // it signs with an empty context itself.
        let (secret, _) = LatticeSecret::<MlDsa65>::from_seed([3; 32]);
        let theirs = ml_dsa::SigningKey::<MlDsa65>::from_seed(&[3; 32].into());
        let signature: ml_dsa::Signature<MlDsa65> =
            ml_dsa::signature::Signer::sign(&theirs, b"message");
        assert_eq!(
            attempts(Hedge::Repeatable).map(|attempt| secret.sign(&attempt, b"message")),
            [(); 2].map(|()| Some(Box::from(signature.encode().as_slice()))),
            "the same bytes"
        );
    }

    /// The two attempts a key has, of one randomness when `hedge` is
    /// repeatable.
    fn attempts(hedge: Hedge) -> [Attempt; 2] {
        Attempt::all(hedge).collect::<Vec<_>>().try_into().unwrap()
    }

    /// Checks that the two signers of `P` make the same signatures under
    /// both contexts, and that the public key checks them.
    fn agree<P: Swift>() {
        let (secret, public) = LatticeSecret::<P>::from_seed([5; 32]);
        for context in [Context::Bare, Context::Composite] {
            for message in 0_u8..16 {
                let [swift, steady] = attempts(Hedge::Repeatable)
                    .map(|attempt| secret.sign_in(context, &attempt, &[message; 40]).unwrap());
                assert_eq!(swift, steady, "{context:?} {message}");
                assert!(public.verify_in(context, &[message; 40], &steady), "checks");
                let [first, second] = attempts(Hedge::Fresh);
                let hedged = secret.sign_in(context, &first, &[message; 40]).unwrap();
                assert_ne!(hedged, steady, "the randomness counts");
                assert_eq!(
                    secret.sign_in(context, &first.by(second.maker()), &[message; 40]),
                    Some(hedged),
                    "both take it alike"
                );
            }
        }
    }

    #[test]
    fn both_signers_make_the_same_signatures() {
        agree::<MlDsa65>();
        agree::<ml_dsa::MlDsa87>();
    }

    #[test]
    fn the_faster_signer_s_key_is_wiped() {
        let mut key = MlDsa65::key([6; 32]);
        assert!(key.0.as_slice().iter().any(|byte| *byte != 0), "a key");
        key.zeroize();
        assert!(key.0.as_slice().iter().all(|byte| *byte == 0), "wiped");
        let mut longer = ml_dsa::MlDsa87::key([6; 32]);
        longer.zeroize();
        assert!(longer.0.as_slice().iter().all(|byte| *byte == 0), "wiped");
    }

    #[test]
    fn a_composite_private_key_is_its_halves_seeds() {
        let hybrid = HybridSecret::from_seed([4; 32]);
        let private = hybrid.private_key();
        let (lattice, classic) = private.split_at(32);
        let (_, lattice) = LatticeSecret::<MlDsa65>::from_seed(lattice.try_into().unwrap());
        let classic = ed25519_dalek::SigningKey::from_bytes(classic.try_into().unwrap());
        assert_eq!(
            [lattice.as_bytes(), classic.verifying_key().as_bytes()].concat(),
            hybrid.public().as_bytes(),
            "the seeds give the public key"
        );
    }

    #[test]
    fn a_good_signature_is_checked_once_and_a_bad_one_each_time() {
        let checks = std::cell::Cell::new(0_u32);
        let check = |good| {
            checks.set(checks.get().saturating_add(1));
            good
        };
        let alg = Algorithm::MlDsa65Ed25519;
        let seen = |message: &[u8], good| remembered(alg, b"key", message, b"sig", || check(good));
        let fresh = [0xA5; 9];
        assert!(seen(&fresh, true), "good");
        assert!(seen(&fresh, false), "remembered as good");
        assert_eq!(checks.get(), 1, "checked once");
        assert!(!seen(b"bad", false) && !seen(b"bad", false), "bad");
        assert_eq!(checks.get(), 3, "a bad one each time");
        let other =
            |key: &[u8], signature: &[u8]| remembered(alg, key, &fresh, signature, || check(false));
        assert!(!other(b"kez", b"sig"), "another key");
        assert!(!other(b"key", b"sih"), "another signature");
        assert!(
            !remembered(Algorithm::MlDsa65, b"key", &fresh, b"sig", || check(false)),
            "another algorithm"
        );
        assert_eq!(
            Checked::digest(alg, b"ke", b"ymessage", b"sig"),
            Checked::digest(alg, b"ke", b"ymessage", b"sig"),
        );
        assert_ne!(
            Checked::digest(alg, b"key", b"message", b"sig"),
            Checked::digest(alg, b"ke", b"ymessage", b"sig"),
            "the parts do not run together"
        );
    }

    #[test]
    fn the_good_signatures_kept_are_the_latest_few() {
        let mut checked = Checked {
            order: std::collections::VecDeque::new(),
            held: std::collections::BTreeSet::new(),
        };
        let digest = |at: usize| {
            let mut digest = [0; 32];
            digest[..8].copy_from_slice(&u64::try_from(at).unwrap().to_le_bytes());
            digest
        };
        for at in 0..=REMEMBERED {
            checked.keep(digest(at));
        }
        checked.keep(digest(REMEMBERED));
        assert_eq!(checked.order.len(), REMEMBERED, "the oldest let go");
        assert_eq!(checked.held.len(), REMEMBERED);
        assert!(!checked.held.contains(&digest(0)));
        assert!(checked.held.contains(&digest(1)));
    }

    #[test]
    fn neither_half_of_a_composite_stands_alone() {
        let hybrid = HybridSecret::from_seed([4; 32]);
        let [first, _] = attempts(Hedge::Fresh);
        let signature = hybrid.sign(&first, b"message").unwrap();
        assert_eq!(signature.len(), 3309 + 64, "length");
        assert!(hybrid.public().verify(b"message", &signature), "both");
        assert!(
            !hybrid.public().verify(b"other", &signature),
            "another message"
        );
        let (lattice, classic) = signature.split_at(3309);
        let represented = representative(b"message");
        assert!(
            hybrid
                .public()
                .lattice
                .verify_in(Context::Composite, &represented, lattice),
            "the ML-DSA half, under the label"
        );
        assert!(
            !hybrid.public().lattice.verify(&represented, lattice),
            "not as a plain ML-DSA signature"
        );
        assert!(
            !hybrid.public().lattice.verify(b"message", lattice),
            "nor over the message itself"
        );
        for half in [0, 3309] {
            let mut damaged = signature.to_vec();
            if let Some(byte) = damaged.get_mut(half) {
                *byte ^= 1;
            }
            assert!(
                !hybrid.public().verify(b"message", &damaged),
                "a damaged half at {half}"
            );
        }
        let theirs = HybridSecret::from_seed([5; 32])
            .sign(&first, b"message")
            .unwrap();
        let (_, their_classic) = theirs.split_at(3309);
        let swapped = [lattice, their_classic].concat();
        assert!(
            !hybrid.public().verify(b"message", &swapped),
            "another key's Ed25519 half"
        );
        assert!(
            !hybrid.public().verify(b"message", classic),
            "the Ed25519 half alone"
        );
    }
}
