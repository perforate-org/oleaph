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

use std::borrow::Cow;
use std::collections::VecDeque;
use std::io::{self, Write};
use std::sync::{Mutex, PoisonError};

#[cfg(feature = "ic")]
use oleaph_codec::put_bytes;
use oleaph_codec::{DecodeError, Reader};

use sha2::{Digest as _, Sha256};
#[cfg(not(feature = "verify"))]
use verus_builtin_macros::verus;
#[cfg(feature = "verify")]
use vstd::prelude::*;

#[cfg(all(verus_keep_ghost, feature = "ic"))]
use crate::ic::certified;
#[cfg(feature = "ic")]
use crate::ic::{CanisterKey, Rejection, RootKey};
#[cfg(verus_keep_ghost)]
use crate::key::{attests, is_classical};
use crate::{Algorithm, Principal, Resistance, Signature, SigningKey, VerifyingKey};

pub use passkey::{Assertion, PasskeyRoot};
pub use word::{Ending, Said, Word};

mod word;

/// What a delegation's signature covers before its hash.
const DOMAIN: &[u8] = b"\x1Aic-request-auth-delegation";

verus! {

/// One key letting another speak for it until a time.
#[derive(Debug, Clone, PartialEq, Eq)]
#[verifier::external_derive]
pub struct Delegation {
    key: VerifyingKey,
    expiration: u64,
}

impl Delegation {
    /// `key` may speak for the delegating key until `expiration`, in
    /// nanoseconds since the Unix epoch, that instant included.
    #[must_use]
    #[verifier::external]
    pub const fn new(key: VerifyingKey, expiration: u64) -> Self {
        Self { key, expiration }
    }

    /// The key it lets speak.
    #[must_use]
    #[verifier::external]
    pub const fn key(&self) -> &VerifyingKey {
        &self.key
    }

    /// When it ends, in nanoseconds since the Unix epoch.
    #[must_use]
    #[verifier::external]
    pub const fn expiration(&self) -> u64 {
        self.expiration
    }

    /// What the delegating key signs, in proofs: the bytes
    /// [`signed`](Self::signed) writes, of which nothing is known.
    uninterp spec fn message(self) -> Seq<u8>;

    /// What the delegating key signs: [`DOMAIN`], then the hash of the
    /// map `{pubkey: <the key's DER>, expiration: <nanoseconds>}`.
    #[verifier::external_body]
    fn signed(&self) -> (message: Vec<u8>)
        ensures
            message@ == self.message(),
    {
        let spki = self.key.to_spki();
        let hash = map_hash(&[
            ("pubkey", Value::Blob(&spki)),
            ("expiration", Value::Nat(self.expiration)),
        ]);
        [DOMAIN, hash.as_slice()].concat()
    }

    /// Whether it lets its key speak at `now` under `trust`, in proofs:
    /// the key is one `trust` admits, and the time is not past.
    spec fn lets_speak(self, now: u64, trust: Trust) -> bool {
        trust.takes(self.key) && now <= self.expiration
    }

    /// The key it lets speak, if it has not ended by `now`; it is the
    /// delegation at `place` in its chain.
    const fn live(&self, now: u64, place: usize) -> (key: Result<&VerifyingKey, Broken>)
        ensures
            match key {
                Ok(key) => now <= self.expiration && *key == self.key,
                Err(_) => now > self.expiration,
            },
    {
        if self.expiration < now {
            Err(Broken::Expired(place))
        } else {
            Ok(&self.key)
        }
    }
}

/// A [`Delegation`] and the delegating key's signature over it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[verifier::external_derive]
pub struct SignedDelegation {
    delegation: Delegation,
    signature: Signature,
}

impl SignedDelegation {
    /// `delegation`, signed by `delegating`.
    #[must_use]
    #[verifier::external]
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
    #[verifier::external]
    pub const fn new(delegation: Delegation, signature: Signature) -> Self {
        Self {
            delegation,
            signature,
        }
    }

    /// The delegation.
    #[must_use]
    #[verifier::external]
    pub const fn delegation(&self) -> &Delegation {
        &self.delegation
    }

    /// The delegating key's signature over it.
    #[must_use]
    #[verifier::external]
    pub const fn signature(&self) -> &Signature {
        &self.signature
    }
}

/// The keys that speak for a caller: the caller's own, then each that a
/// delegation lets speak.
#[derive(Debug, Clone, PartialEq, Eq)]
#[verifier::external_derive]
pub struct Chain {
    root: Root,
    delegations: Vec<SignedDelegation>,
}

/// Whose key a [`Chain`] starts at: the caller's principal is the one
/// this key authenticates.
#[derive(Debug, Clone, PartialEq, Eq)]
#[verifier::external_derive]
#[non_exhaustive]
pub enum Root {
    /// A key that signs as an [`Algorithm`](crate::Algorithm) does.
    Key(VerifyingKey),
    /// A canister's key, as Internet Identity names its users by, with
    /// the canister's signature on the first delegation.
    #[cfg(feature = "ic")]
    Canister(CanisterRoot),
    /// A passkey's key, with the assertion its authenticator made over the
    /// first delegation; boxed, as it is larger than the other roots.
    Passkey(Box<PasskeyRoot>),
    /// An app's word that a key speaks for someone whom it signed in, which
    /// no one signed: who checks the chain has to have heard it.
    Word(Box<Word>),
}

/// A canister's key and the first delegation from it, which the canister
/// signs with a canister signature.
#[cfg(feature = "ic")]
#[derive(Debug, Clone, PartialEq, Eq)]
#[verifier::external_derive]
pub struct CanisterRoot {
    key: CanisterKey,
    delegation: Delegation,
    signature: Vec<u8>,
}

#[cfg(feature = "ic")]
impl CanisterRoot {
    /// `delegation` from `key`, with the canister's `signature` over it,
    /// as Internet Identity's `get_delegation` gives them; [`Chain`]
    /// checks the signature.
    #[must_use]
    #[verifier::external]
    pub const fn new(key: CanisterKey, delegation: Delegation, signature: Vec<u8>) -> Self {
        Self {
            key,
            delegation,
            signature,
        }
    }

    /// The canister's key.
    #[must_use]
    #[verifier::external]
    pub const fn key(&self) -> &CanisterKey {
        &self.key
    }

    /// The first delegation.
    #[must_use]
    #[verifier::external]
    pub const fn delegation(&self) -> &Delegation {
        &self.delegation
    }

    /// The canister's signature over it.
    #[must_use]
    #[verifier::external]
    pub fn signature(&self) -> &[u8] {
        &self.signature
    }

    /// Whether the canister lets a key speak at `now` under `trust`, in
    /// proofs: `trust` takes the word of an Internet Computer whose root
    /// key vouches for the canister's signature, and the time is not past.
    spec fn vouches(self, now: u64, trust: Trust) -> bool {
        &&& trust.callers is AnyAlgorithm
        &&& trust.internet_computer matches Some(ic)
            && certified(self.key, self.delegation.message(), self.signature@, ic)
        &&& self.delegation.lets_speak(now, trust)
    }

    /// The key the first delegation lets speak at `now`, when the canister
    /// signed it and `trust` takes the Internet Computer's word.
    fn speaking(&self, now: u64, trust: &Trust) -> (speaking: Result<&VerifyingKey, Broken>)
        ensures
            match speaking {
                Ok(key) => self.vouches(now, *trust) && *key == self.delegation.key,
                Err(_) => !self.vouches(now, *trust),
            },
    {
        let (Callers::AnyAlgorithm, Some(ic)) = (trust.callers, &trust.internet_computer) else {
            return Err(Broken::Untrusted);
        };
        match vouched(&self.key, self.delegation.signed().as_slice(), self.signature.as_slice(), ic) {
            Ok(()) => self.delegation.live(now, 0),
            Err(rejection) => Err(Broken::Canister(rejection)),
        }
    }
}

/// What a node trusts to check chains with: which algorithms a caller's
/// keys may be of, and the Internet Computer's root key, for chains that
/// start at a canister's key.
#[derive(Debug, Clone, PartialEq, Eq)]
#[verifier::external_derive]
#[non_exhaustive]
pub struct Trust {
    callers: Callers,
    #[cfg(feature = "ic")]
    internet_computer: Option<RootKey>,
    /// The digest of the one [`Word`] whoever made the trust saw given.
    heard: Option<[u8; 32]>,
}

/// Which algorithms the keys of a caller's chain may be of.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[verifier::external_derive]
#[non_exhaustive]
pub enum Callers {
    /// Only algorithms that stand against a quantum computer
    /// ([`Resistance::PostQuantum`]), for every key of the chain.
    #[default]
    PostQuantum,
    /// Any algorithm, classical ones too: what a chain from the Internet
    /// Computer needs, whose canisters and sessions sign classically.
    AnyAlgorithm,
}

impl Trust {
    /// No more than the keys themselves, each of an algorithm that stands
    /// against a quantum computer: a chain that starts at a canister's
    /// key does not check out.
    #[must_use]
    #[verifier::external]
    pub const fn keys_only() -> Self {
        Self {
            callers: Callers::PostQuantum,
            #[cfg(feature = "ic")]
            internet_computer: None,
            heard: None,
        }
    }

    /// The same trust, with callers' keys of the algorithms `callers`
    /// allows.
    #[must_use]
    #[verifier::external]
    pub const fn with(self, callers: Callers) -> Self {
        Self { callers, ..self }
    }

    /// Keys of any algorithm, and the Internet Computer whose root key is
    /// `root`.
    #[cfg(feature = "ic")]
    #[must_use]
    #[verifier::external]
    pub const fn internet_computer(root: RootKey) -> Self {
        Self {
            callers: Callers::AnyAlgorithm,
            internet_computer: Some(root),
            heard: None,
        }
    }

    /// The same trust, in `word` too, if there is one, and in no other: whoever
    /// asks for it saw that the app gave that word, and takes the app's, or only
    /// checks the signature that is under it yet.
    #[must_use]
    #[verifier::external]
    pub fn hearing(&self, word: Option<&Word>) -> Cow<'_, Self> {
        word.map_or(Cow::Borrowed(self), |word| {
            Cow::Owned(Self {
                heard: Some(word.digest()),
                ..self.clone()
            })
        })
    }

    /// Whether the word of `digest` is the one heard. Trusted: that it compares
    /// the bytes.
    #[verifier::external_body]
    fn heard_of(&self, digest: [u8; 32]) -> (heard: bool)
        ensures
            heard == (self.heard == Some(digest)),
    {
        self.heard == Some(digest)
    }

    /// Which algorithms callers' keys may be of.
    #[must_use]
    #[verifier::external]
    pub const fn callers(&self) -> Callers {
        self.callers
    }

    /// The Internet Computer's root key, if it is trusted.
    #[cfg(feature = "ic")]
    #[must_use]
    #[verifier::external]
    pub const fn root_key(&self) -> Option<&RootKey> {
        self.internet_computer.as_ref()
    }

    /// Whether a caller's chain may hold `key`, in proofs.
    spec fn takes(self, key: VerifyingKey) -> bool {
        self.callers is AnyAlgorithm || !is_classical(key)
    }

    /// Whether a caller's chain may hold `key`.
    const fn admits(&self, key: &VerifyingKey) -> (admitted: Result<(), Broken>)
        ensures
            admitted is Ok <==> self.takes(*key),
    {
        match (self.callers, key.algorithm().resistance()) {
            (Callers::PostQuantum, Resistance::Classical) => {
                Err(Broken::Classical(key.algorithm()))
            }
            _ => Ok(()),
        }
    }
}

/// Why a [`Chain`] lets no key speak for its caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[verifier::external_derive]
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
    /// A key of the chain is of this algorithm, which a quantum computer
    /// could forge, and the node trusts only [`Callers::PostQuantum`].
    #[error("a key of the chain is {0}, and only post-quantum callers are trusted")]
    Classical(Algorithm),
    /// The chain starts at a canister's key, and the node does not trust
    /// the Internet Computer, or trusts only [`Callers::PostQuantum`].
    #[cfg(feature = "ic")]
    #[error("the chain starts at a canister, and no Internet Computer is trusted")]
    Untrusted,
    /// The canister's signature on the first delegation does not verify.
    #[cfg(feature = "ic")]
    #[error("the canister's signature does not verify: {0}")]
    Canister(Rejection),
    /// The passkey's assertion over the first delegation does not check
    /// out.
    #[error("the passkey did not sign in to the first delegation")]
    Passkey,
    /// The chain starts at an app's word, which whoever checks it has not
    /// heard the app give.
    #[error("the app's word that the chain starts at was not shown here")]
    Unheard,
}

impl Chain {
    /// The most delegations a chain holds, as on the Internet Computer.
    pub const MAX_DELEGATIONS: usize = 20;

    /// The caller `root`, speaking itself.
    #[must_use]
    #[verifier::external]
    pub const fn direct(root: VerifyingKey) -> Self {
        Self::new(root, Vec::new())
    }

    /// The caller `root`, speaking through `delegations` in turn.
    #[must_use]
    #[verifier::external]
    pub const fn new(root: VerifyingKey, delegations: Vec<SignedDelegation>) -> Self {
        Self::from_root(Root::Key(root), delegations)
    }

    /// The caller whose key is a canister's, speaking through the key
    /// `root` delegates to, then through `delegations` in turn.
    #[cfg(feature = "ic")]
    #[must_use]
    #[verifier::external]
    pub const fn from_canister(root: CanisterRoot, delegations: Vec<SignedDelegation>) -> Self {
        Self::from_root(Root::Canister(root), delegations)
    }

    /// The caller at `root`, speaking through `delegations` after it.
    #[must_use]
    #[verifier::external]
    pub const fn from_root(root: Root, delegations: Vec<SignedDelegation>) -> Self {
        Self { root, delegations }
    }

    /// Where it starts.
    #[must_use]
    #[verifier::external]
    pub const fn root(&self) -> &Root {
        &self.root
    }

    /// The delegations after the root, from the root's key on.
    #[must_use]
    #[verifier::external]
    pub fn delegations(&self) -> &[SignedDelegation] {
        &self.delegations
    }

    /// The caller: the principal its key authenticates.
    #[must_use]
    #[verifier::external]
    pub fn sender(&self) -> Principal {
        match &self.root {
            Root::Key(key) => Principal::of(key),
            #[cfg(feature = "ic")]
            Root::Canister(root) => Principal::self_authenticating(&root.key.to_der()),
            Root::Passkey(root) => root.principal(),
            Root::Word(word) => word.principal(),
        }
    }

    /// Whether the chain may start at its root at `now` under `trust`, in
    /// proofs: a key that `trust` admits, or a first delegation that lets
    /// its key speak, which the root signed in its own way.
    spec fn starts(self, now: u64, trust: Trust) -> bool {
        match self.root {
            Root::Key(key) => trust.takes(key),
            #[cfg(feature = "ic")]
            Root::Canister(root) => root.vouches(now, trust),
            Root::Passkey(root) => root.signed_in(now, trust),
            Root::Word(word) => word.holds(now, trust),
        }
    }

    /// The key that speaks after the first `after` of the delegations, in
    /// proofs.
    spec fn key_after(self, after: int) -> VerifyingKey {
        if after > 0 {
            self.delegations@[after - 1].delegation.key
        } else {
            match self.root {
                Root::Key(key) => key,
                #[cfg(feature = "ic")]
                Root::Canister(root) => root.delegation.key,
                Root::Passkey(root) => root.first().key,
                Root::Word(word) => word.key(),
            }
        }
    }

    /// Whether the delegation at `place` holds at `now` under `trust`, in
    /// proofs: the key before it signed it, and it lets its own speak.
    spec fn links(self, place: int, now: u64, trust: Trust) -> bool {
        let link = self.delegations@[place];
        &&& attests(self.key_after(place), link.delegation.message(), link.signature)
        &&& link.delegation.lets_speak(now, trust)
    }

    /// How many delegations it holds, the root's own counted, in proofs.
    spec fn length(self) -> int {
        self.delegations@.len() + if self.root is Key { 0int } else { 1 }
    }

    /// Whether `key` speaks for the caller at `now` under `trust`, in
    /// proofs: it is the last key of a chain with no gap, nothing ended
    /// and nothing distrusted.
    pub closed spec fn speaks(self, key: VerifyingKey, now: u64, trust: Trust) -> bool {
        &&& self.starts(now, trust)
        &&& self.length() <= Self::MAX_DELEGATIONS
        &&& forall|place: int| 0 <= place < self.delegations@.len() ==> #[trigger] self.links(place, now, trust)
        &&& key == self.key_after(self.delegations@.len() as int)
    }

    /// The key that speaks for the caller at `now`, in nanoseconds since
    /// the Unix epoch: the last one the chain names, when each delegation
    /// is signed by the key before it, as `trust` checks, and none has
    /// ended.
    ///
    /// # Errors
    ///
    /// How the chain is [`Broken`].
    #[expect(
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing,
        reason = "Verus proves the index in range, and the places at most MAX_DELEGATIONS"
    )]
    pub fn session(&self, now: u64, trust: &Trust) -> (speaking: Result<&VerifyingKey, Broken>)
        ensures
            match speaking {
                Ok(key) => self.speaks(*key, now, *trust),
                Err(_) => forall|key: VerifyingKey| !self.speaks(key, now, *trust),
            },
    {
        let (first, before): (&VerifyingKey, usize) = match &self.root {
            Root::Key(key) => {
                trust.admits(key)?;
                (key, 0)
            },
            #[cfg(feature = "ic")]
            Root::Canister(root) => (root.speaking(now, trust)?, 1),
            Root::Passkey(root) => (root.speaking(now, trust)?, 1),
            Root::Word(word) => (word.speaking(now, trust)?, 1),
        };
        if self.delegations.len() > Self::MAX_DELEGATIONS - before {
            return Err(Broken::TooLong);
        }
        let mut speaking = first;
        let mut next: usize = 0;
        while next < self.delegations.len()
            invariant
                next <= self.delegations@.len(),
                self.length() <= Self::MAX_DELEGATIONS,
                before <= 1,
                self.length() == self.delegations@.len() + before,
                self.starts(now, *trust),
                *speaking == self.key_after(next as int),
                forall|place: int| 0 <= place < next ==> #[trigger] self.links(place, now, *trust),
            decreases self.delegations.len() - next,
        {
            let link = &self.delegations[next];
            let place = before + next;
            assert(link == self.delegations@[next as int]);
            assert(!self.links(next as int, now, *trust) ==> forall|key: VerifyingKey| !self.speaks(key, now, *trust));
            if !checked(speaking, link.delegation.signed().as_slice(), &link.signature) {
                return Err(Broken::Signature(place));
            }
            trust.admits(&link.delegation.key)?;
            speaking = link.delegation.live(now, place)?;
            next += 1;
        }
        Ok(speaking)
    }

    /// The last key the chain names: the one that speaks for the caller, at
    /// any time at which one does ([`Chain::session`]).
    #[must_use]
    #[expect(
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing,
        reason = "Verus proves the index in range"
    )]
    pub fn last(&self) -> (last: &VerifyingKey)
        ensures
            forall|key: VerifyingKey, now: u64, trust: Trust| self.speaks(key, now, trust) ==> key == *last,
    {
        if !self.delegations.is_empty() {
            return &self.delegations[self.delegations.len() - 1].delegation.key;
        }
        match &self.root {
            Root::Key(key) => key,
            #[cfg(feature = "ic")]
            Root::Canister(root) => &root.delegation.key,
            Root::Passkey(root) => root.last(),
            Root::Word(word) => word.last(),
        }
    }

    /// Appends it: a tag, then the root (`0 | key`, `1 |` a canister's
    /// key in DER, its delegation and the canister's signature, `2 |` a
    /// passkey's key, its delegation and the authenticator's assertion, or
    /// `3 |` an app's word: its issuer, its audience, the person's number and
    /// its delegation), then the
    /// count of the other delegations as a `u32` and each one, its key,
    /// its end as a `u64` and its signature.
    ///
    /// # Errors
    ///
    /// When `out` fails, a list is too long for its count, or the root is
    /// of a kind this build does not encode.
    #[verifier::external]
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        match &self.root {
            Root::Key(key) => {
                out.write_all(&[ROOT_KEY])?;
                key.encode(out)?;
            }
            #[cfg(feature = "ic")]
            Root::Canister(root) => {
                out.write_all(&[ROOT_CANISTER])?;
                put_bytes(out, &root.key.to_der())?;
                put_delegation(out, &root.delegation)?;
                put_bytes(out, &root.signature)?;
            }
            Root::Passkey(root) => {
                out.write_all(&[ROOT_PASSKEY])?;
                root.put(out)?;
            }
            Root::Word(word) => {
                out.write_all(&[ROOT_WORD])?;
                word.encode(out)?;
            }
        }
        let count =
            u32::try_from(self.delegations.len()).map_err(|_| io::Error::other(Broken::TooLong))?;
        out.write_all(&count.to_le_bytes())?;
        self.delegations.iter().try_for_each(|signed| {
            put_delegation(out, &signed.delegation)?;
            signed.signature.encode(out)
        })
    }

    /// Reads a chain [`Chain::encode`] wrote, of at most
    /// [`Chain::MAX_DELEGATIONS`] delegations.
    ///
    /// # Errors
    ///
    /// When the bytes do not spell one.
    #[verifier::external]
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let tag = reader.read::<u8>()?;
        let root = match tag {
            ROOT_KEY => Root::Key(VerifyingKey::decode(reader)?),
            #[cfg(feature = "ic")]
            ROOT_CANISTER => {
                let key = CanisterKey::from_der(reader.bytes()?).ok_or(DecodeError::Invalid)?;
                let delegation = read_delegation(reader)?;
                let signature = reader.bytes()?.to_vec();
                Root::Canister(CanisterRoot::new(key, delegation, signature))
            }
            ROOT_PASSKEY => Root::Passkey(Box::new(PasskeyRoot::read(reader)?)),
            ROOT_WORD => Root::Word(Box::new(Word::decode(reader)?)),
            _ => return Err(DecodeError::Tag(tag)),
        };
        let count = usize::try_from(reader.read::<u32>()?).map_err(|_| DecodeError::Invalid)?;
        if count > Self::MAX_DELEGATIONS {
            return Err(DecodeError::Invalid);
        }
        let mut delegations = Vec::with_capacity(count);
        for _ in 0..count {
            let delegation = read_delegation(reader)?;
            delegations.push(SignedDelegation::new(
                delegation,
                Signature::decode(reader)?,
            ));
        }
        Ok(Self::from_root(root, delegations))
    }
}

} // verus!

/// The tag of a chain that starts at a key.
const ROOT_KEY: u8 = 0;

/// The tag of a chain that starts at a canister's key.
#[cfg(feature = "ic")]
const ROOT_CANISTER: u8 = 1;

/// The tag of a chain that starts at a passkey's key.
const ROOT_PASSKEY: u8 = 2;

/// The tag of a chain that starts at an app's word.
const ROOT_WORD: u8 = 3;

/// Appends `delegation`: its key, then its end as a `u64`.
fn put_delegation(out: &mut dyn Write, delegation: &Delegation) -> io::Result<()> {
    delegation.key.encode(out)?;
    out.write_all(&delegation.expiration.to_le_bytes())
}

/// Reads a delegation written by [`put_delegation`].
fn read_delegation(reader: &mut Reader<'_>) -> Result<Delegation, DecodeError> {
    let key = VerifyingKey::decode(reader)?;
    Ok(Delegation::new(key, reader.read()?))
}

/// How many delegations [`checked`] and [`vouched`] remember checking.
const REMEMBERED: usize = 256;

/// The delegations whose signatures checked out lately.
static CHECKED: Mutex<Recent> = Mutex::new(Recent::new());

/// What `check` answers of `parts`, or that they check out, if they did
/// lately: `parts` are all that `check` depends on, its kind first.
fn remembered<Error>(
    parts: &[&[u8]],
    check: impl FnOnce() -> Result<(), Error>,
) -> Result<(), Error> {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(u64::try_from(part.len()).unwrap_or(u64::MAX).to_le_bytes());
        hasher.update(part);
    }
    let digest: [u8; 32] = hasher.finalize().into();
    let lately = CHECKED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .seen(digest);
    if lately {
        return Ok(());
    }
    check()?;
    CHECKED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .keep(digest);
    Ok(())
}

verus! {

/// Whether `signature` over `message` is `key`'s: remembered for the
/// delegations checked lately. A client's chain comes with each of its
/// ingresses, and each replica checks it for each, though it changes
/// once a session; the Internet Computer remembers so too.
///
/// Trusted: that it answers as [`VerifyingKey::verify`] does, which takes
/// two checks with one SHA-256 for the same check.
#[verifier::external_body]
fn checked(key: &VerifyingKey, message: &[u8], signature: &Signature) -> (valid: bool)
    ensures
        valid == attests(*key, message@, *signature),
{
    let kinds = [key.algorithm().id(), signature.algorithm().id()];
    let parts = [b"key", kinds.as_slice(), key.as_bytes(), message, signature.as_bytes()];
    remembered(&parts, || key.verify(message, signature).then_some(()).ok_or(())).is_ok()
}

/// Whether `signature` over `payload` is the canister's of `key`, in a
/// certificate that leads to `root`: remembered as [`checked`] remembers,
/// since each check takes pairings, a few milliseconds of them.
///
/// Trusted: that it answers as [`CanisterKey::verify`] does, on the same
/// ground.
#[cfg(feature = "ic")]
#[verifier::external_body]
fn vouched(key: &CanisterKey, payload: &[u8], signature: &[u8], root: &RootKey) -> (valid: Result<(), Rejection>)
    ensures
        valid is Ok <==> certified(*key, payload@, signature@, *root),
{
    let (signer, vouching) = (key.to_der(), root.to_der());
    let parts = [b"canister", signer.as_slice(), payload, signature, vouching.as_slice()];
    remembered(&parts, || key.verify(payload, signature, root))
}

} // verus!

/// The digests of what checked out lately, the latest first.
#[derive(Debug)]
struct Recent {
    digests: VecDeque<[u8; 32]>,
}

impl Recent {
    const fn new() -> Self {
        Self {
            digests: VecDeque::new(),
        }
    }

    /// Whether `digest` checked out lately: if so, it is the latest now.
    fn seen(&mut self, digest: [u8; 32]) -> bool {
        let Some(place) = self.digests.iter().position(|seen| *seen == digest) else {
            return false;
        };
        if let Some(seen) = self.digests.remove(place) {
            self.digests.push_front(seen);
        }
        true
    }

    /// Keeps `digest` as the latest, forgetting the earliest past
    /// [`REMEMBERED`].
    fn keep(&mut self, digest: [u8; 32]) {
        self.digests.push_front(digest);
        self.digests.truncate(REMEMBERED);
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

mod passkey {
    //! A passkey at the root of a [`Chain`](super::Chain): the caller is the
    //! principal of the passkey's key, which lets a session key speak for it
    //! by signing the first delegation through Web Authentication.
    //!
    //! A passkey signs only through an authenticator, which signs its own
    //! data and the browser's client data, not the delegation itself. So the
    //! browser asks it (`navigator.credentials.get`) to sign with
    //! [`Assertion::challenge`] of the delegation as the challenge, and the
    //! chain carries what the authenticator gave back. The assertion checks
    //! out when the client data is of a `webauthn.get` with that challenge,
    //! the authenticator says the user was present, and the key signed the
    //! authenticator data followed by the SHA-256 of the client data, as
    //! Web Authentication verifies an assertion.
    //!
    //! The relying party and origin are not checked: a passkey's key is bound
    //! to its relying party already, and a site that is not it holds no
    //! passkey of this key.

    use std::io::{self, Write};

    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use oleaph_codec::{DecodeError, Reader, put_bytes};
    use sha2::{Digest as _, Sha256};

    #[cfg(not(feature = "verify"))]
    use verus_builtin_macros::verus;
    #[cfg(feature = "verify")]
    use vstd::prelude::*;

    use super::{Broken, Delegation, Trust, put_delegation, read_delegation};
    #[cfg(verus_keep_ghost)]
    use crate::key::attests;
    use crate::{Principal, Signature, VerifyingKey};

    /// The type of client data a sign-in makes.
    const GET: &str = "webauthn.get";

    verus! {

    /// A passkey's key and the first delegation from it, with the assertion
    /// the passkey's authenticator made over it.
    #[derive(Debug, Clone, PartialEq, Eq)]
    #[verifier::external_derive]
    pub struct PasskeyRoot {
        passkey: VerifyingKey,
        first: Delegation,
        assertion: Assertion,
    }

    /// What an authenticator gives back when asked to sign: its data, the
    /// browser's client data it signed, and the signature.
    ///
    /// A P-256 signature is the two numbers `r | s`, 32 bytes each, not Web
    /// Authentication's DER; either of the two `s` that verify checks out, as
    /// authenticators give either.
    #[derive(Debug, Clone, PartialEq, Eq)]
    #[verifier::external_derive]
    pub struct Assertion {
        authenticator_data: Vec<u8>,
        client_data: Vec<u8>,
        signature: Signature,
    }

    impl PasskeyRoot {
        /// `delegation` from the passkey whose key is `key`, with the
        /// `assertion` its authenticator made over it; [`Chain`](super::Chain)
        /// checks it.
        #[must_use]
        #[verifier::external]
        pub const fn new(key: VerifyingKey, delegation: Delegation, assertion: Assertion) -> Self {
            Self {
                passkey: key,
                first: delegation,
                assertion,
            }
        }

        /// The caller: the principal of the passkey's key.
        #[verifier::external]
        pub(super) fn principal(&self) -> Principal {
            Principal::of(&self.passkey)
        }

        /// The delegation from the passkey, in proofs.
        pub(super) closed spec fn first(self) -> Delegation {
            self.first
        }

        /// Whether the passkey lets a key speak at `now` under `trust`, in
        /// proofs: the passkey signed in to the delegation, `trust` admits
        /// both keys, and the time is not past.
        pub(super) closed spec fn signed_in(self, now: u64, trust: Trust) -> bool {
            &&& trust.takes(self.passkey)
            &&& self.assertion.shows(self.passkey, self.first)
            &&& self.first.lets_speak(now, trust)
        }

        /// The key the first delegation lets speak at `now`, in nanoseconds
        /// since the Unix epoch, when the passkey signed in to it and `trust`
        /// admits both keys.
        pub(super) fn speaking(&self, now: u64, trust: &Trust) -> (speaking: Result<&VerifyingKey, Broken>)
            ensures
                match speaking {
                    Ok(key) => self.signed_in(now, *trust) && *key == self.first().key,
                    Err(_) => !self.signed_in(now, *trust),
                },
        {
            trust.admits(&self.passkey)?;
            if !self.assertion.is_of(&self.passkey, &self.first) {
                return Err(Broken::Passkey);
            }
            trust.admits(&self.first.key)?;
            self.first.live(now, 0)
        }

        /// The key the first delegation names, whether it lets it speak or not.
        pub(super) const fn last(&self) -> (last: &VerifyingKey)
            ensures
                *last == self.first().key,
        {
            &self.first.key
        }

        /// Appends the key, the delegation, the authenticator data and the
        /// client data, each length prefixed, and the signature.
        #[verifier::external]
        pub(super) fn put(&self, out: &mut dyn Write) -> io::Result<()> {
            self.passkey.encode(out)?;
            put_delegation(out, &self.first)?;
            put_bytes(out, &self.assertion.authenticator_data)?;
            put_bytes(out, &self.assertion.client_data)?;
            self.assertion.signature.encode(out)
        }

        /// Reads what [`PasskeyRoot::put`] wrote.
        #[verifier::external]
        pub(super) fn read(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
            let key = VerifyingKey::decode(reader)?;
            let delegation = read_delegation(reader)?;
            let authenticator_data = reader.bytes()?.to_vec();
            let client_data = reader.bytes()?.to_vec();
            let signature = Signature::decode(reader)?;
            Ok(Self::new(
                key,
                delegation,
                Assertion::new(authenticator_data, client_data, signature),
            ))
        }
    }

    /// The flag of authenticator data that says the user was present.
    const USER_PRESENT: u8 = 0x01;

    /// Where the flags lie in authenticator data: after the 32 bytes of the
    /// relying party's hash.
    const FLAGS: usize = 32;

    /// The SHA-256 of `bytes`, in proofs, of which nothing is known.
    uninterp spec fn sha256(bytes: Seq<u8>) -> Seq<u8>;

    /// Whether `client_data` is of a sign-in that was asked to sign
    /// `delegation`, in proofs, as [`Assertion::asks_for`] reads it.
    uninterp spec fn asking(client_data: Seq<u8>, delegation: Delegation) -> bool;

    impl Assertion {
        /// What the authenticator gave back: `authenticator_data`, the
        /// `client_data` JSON it signed, and its `signature`.
        #[must_use]
        #[verifier::external]
        pub const fn new(
            authenticator_data: Vec<u8>,
            client_data: Vec<u8>,
            signature: Signature,
        ) -> Self {
            Self {
                authenticator_data,
                client_data,
                signature,
            }
        }

        /// The challenge to ask the authenticator to sign so that its
        /// assertion lets `delegation` speak: the SHA-256 of what a
        /// delegating key signs.
        #[must_use]
        #[verifier::external]
        pub fn challenge(delegation: &Delegation) -> [u8; 32] {
            Sha256::digest(delegation.signed()).into()
        }

        /// Whether it is `key`'s assertion of a sign-in that let `delegation`
        /// speak, made while the user was present, in proofs.
        spec fn shows(self, key: VerifyingKey, delegation: Delegation) -> bool {
            &&& self.authenticator_data@.len() > FLAGS
            &&& self.authenticator_data@[FLAGS as int] & USER_PRESENT != 0
            &&& asking(self.client_data@, delegation)
            &&& attests(key, self.authenticator_data@ + sha256(self.client_data@), self.signature)
        }

        /// Whether it is `key`'s assertion of a sign-in that let `delegation`
        /// speak, made while the user was present.
        #[expect(
            clippy::indexing_slicing,
            reason = "Verus proves the flags in range"
        )]
        fn is_of(&self, key: &VerifyingKey, delegation: &Delegation) -> (shown: bool)
            ensures
                shown == self.shows(*key, *delegation),
        {
            self.authenticator_data.len() > FLAGS
                && self.authenticator_data[FLAGS] & USER_PRESENT != 0
                && self.asks_for(delegation)
                && key.verify(self.signed().as_slice(), &self.signature)
        }

        /// Whether the client data is of a sign-in with the challenge of
        /// `delegation`. Trusted: it reads JSON.
        #[verifier::external_body]
        fn asks_for(&self, delegation: &Delegation) -> (asked: bool)
            ensures
                asked == asking(self.client_data@, *delegation),
        {
            let challenge = URL_SAFE_NO_PAD.encode(Self::challenge(delegation));
            serde_json::from_slice::<serde_json::Value>(&self.client_data)
                .ok()
                .is_some_and(|client| {
                    client.get("type").and_then(serde_json::Value::as_str) == Some(GET)
                        && client.get("challenge").and_then(serde_json::Value::as_str)
                            == Some(challenge.as_str())
                })
        }

        /// What the authenticator signed: its data, then the SHA-256 of the
        /// client data. Trusted: it hashes.
        #[verifier::external_body]
        fn signed(&self) -> (message: Vec<u8>)
            ensures
                message@ == self.authenticator_data@ + sha256(self.client_data@),
        {
            let mut signed = self.authenticator_data.clone();
            signed.extend_from_slice(&Sha256::digest(&self.client_data));
            signed
        }
    }

    } // verus!
}

#[cfg(test)]
mod tests {
    use super::{
        Broken, Callers, Chain, Delegation, REMEMBERED, Recent, SignedDelegation, Trust, Value,
        checked, leb128, map_hash,
    };
    use crate::key::from_hex;
    use crate::{Algorithm, Principal, SigningKey};
    use proptest::prelude::*;

    /// Trust in keys of any algorithm.
    const ANY: Trust = Trust::keys_only().with(Callers::AnyAlgorithm);

    fn key(algorithm: Algorithm, seed: u8) -> SigningKey {
        SigningKey::from_seed(algorithm, [seed; 32])
    }

    /// What an authenticator of `passkey` gives back when asked to sign
    /// `challenge` for a sign-in of `kind`, the user present as `flags`
    /// says.
    fn asserted(passkey: &SigningKey, challenge: &[u8], sign_in: (&str, u8)) -> super::Assertion {
        let (authenticator_data, client_data, signature) = assertion(passkey, challenge, sign_in);
        super::Assertion::new(authenticator_data, client_data, signature)
    }

    /// The parts of what [`asserted`] gives back.
    fn assertion(
        passkey: &SigningKey,
        challenge: &[u8],
        (kind, flags): (&str, u8),
    ) -> (Vec<u8>, Vec<u8>, crate::Signature) {
        use base64::Engine as _;
        use sha2::Digest as _;
        let mut authenticator_data = vec![7; 32];
        authenticator_data.extend_from_slice(&[flags, 0, 0, 0, 1]);
        let client_data = format!(
            r#"{{"type":"{kind}","challenge":"{}","origin":"https://notes.example"}}"#,
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(challenge)
        )
        .into_bytes();
        let mut signed = authenticator_data.clone();
        signed.extend_from_slice(&sha2::Sha256::digest(&client_data));
        let signature = passkey.sign(&signed);
        (authenticator_data, client_data, signature)
    }

    #[test]
    fn a_passkey_lets_a_session_key_speak_by_signing_in_to_its_delegation() {
        use super::{Assertion, PasskeyRoot, Root};
        let passkey = key(Algorithm::EcdsaP256, 3);
        let session = key(Algorithm::MlDsa65, 4);
        let delegation = Delegation::new(session.verifying_key(), 99);
        let challenge = Assertion::challenge(&delegation);
        let chain_of = |assertion| {
            Chain::from_root(
                Root::Passkey(Box::new(PasskeyRoot::new(
                    passkey.verifying_key(),
                    delegation.clone(),
                    assertion,
                ))),
                Vec::new(),
            )
        };
        let chain = chain_of(asserted(&passkey, &challenge, ("webauthn.get", 0x05)));
        assert_eq!(chain.session(50, &ANY), Ok(&session.verifying_key()));
        assert_eq!(chain.sender(), Principal::of(&passkey.verifying_key()));
        assert_eq!(chain.session(100, &ANY), Err(Broken::Expired(0)));
        assert_eq!(
            chain.session(50, &Trust::keys_only()),
            Err(Broken::Classical(Algorithm::EcdsaP256))
        );
        let mut out = Vec::new();
        chain.encode(&mut out).unwrap();
        assert_eq!(
            Chain::decode(&mut oleaph_codec::Reader::new(&out)).unwrap(),
            chain
        );
        for unsigned in [
            asserted(&passkey, b"another delegation", ("webauthn.get", 0x05)),
            asserted(&passkey, &challenge, ("webauthn.create", 0x05)),
            asserted(&passkey, &challenge, ("webauthn.get", 0x04)),
            asserted(
                &key(Algorithm::EcdsaP256, 5),
                &challenge,
                ("webauthn.get", 0x05),
            ),
        ] {
            assert_eq!(chain_of(unsigned).session(50, &ANY), Err(Broken::Passkey));
        }
    }

    #[test]
    fn a_passkey_signs_in_to_the_hash_of_what_a_delegating_key_signs() {
        let delegation = Delegation::new(key(Algorithm::Ed25519, 6).verifying_key(), 99);
        // SHA-256 of the domain separator and the Internet Computer's
        // hash of {pubkey, expiration}, worked out apart from this crate.
        assert_eq!(
            super::Assertion::challenge(&delegation).to_vec(),
            from_hex("5e79907632c15bb6c24b15ec33689808b8de7af6076818348621a6e3edb0c99f").unwrap()
        );
    }

    #[test]
    fn a_passkey_signature_with_the_high_s_checks_out_too() {
        use super::{Assertion, PasskeyRoot, Root};
        let passkey = key(Algorithm::EcdsaP256, 3);
        let delegation = Delegation::new(key(Algorithm::MlDsa65, 4).verifying_key(), 99);
        let (authenticator_data, client_data, low) = assertion(
            &passkey,
            &Assertion::challenge(&delegation),
            ("webauthn.get", 1),
        );
        // The same signature with s replaced by n - s.
        let ecdsa = p256::ecdsa::Signature::from_slice(low.as_bytes()).unwrap();
        let (r, s) = ecdsa.split_scalars();
        let high = p256::ecdsa::Signature::from_scalars(r, -*s).unwrap();
        let high = crate::Signature::from_parts(Algorithm::EcdsaP256, &high.to_bytes()).unwrap();
        assert_ne!(high, low);
        let asserted = Assertion::new(authenticator_data, client_data, high);
        let chain = Chain::from_root(
            Root::Passkey(Box::new(PasskeyRoot::new(
                passkey.verifying_key(),
                delegation,
                asserted,
            ))),
            Vec::new(),
        );
        assert!(chain.session(50, &ANY).is_ok());
    }

    #[test]
    fn a_chain_round_trips_and_holds_at_most_its_delegations() {
        let root = key(Algorithm::MlDsa65, 1);
        let session = key(Algorithm::Ed25519, 2);
        let delegation = Delegation::new(session.verifying_key(), 99);
        let delegated = Chain::new(
            root.verifying_key(),
            vec![SignedDelegation::sign(&root, delegation)],
        );
        for chain in [Chain::direct(root.verifying_key()), delegated] {
            let mut out = Vec::new();
            chain.encode(&mut out).unwrap();
            let mut reader = oleaph_codec::Reader::new(&out);
            assert_eq!(Chain::decode(&mut reader).unwrap(), chain);
            assert!(reader.finish().is_ok());
            assert!(
                Chain::decode(&mut oleaph_codec::Reader::new(&out[..out.len() - 1])).is_err(),
                "cut short"
            );
        }
        let mut long = vec![0];
        root.verifying_key().encode(&mut long).unwrap();
        let too_many = u32::try_from(Chain::MAX_DELEGATIONS + 1).unwrap();
        long.extend_from_slice(&too_many.to_le_bytes());
        assert_eq!(
            Chain::decode(&mut oleaph_codec::Reader::new(&long)),
            Err(oleaph_codec::DecodeError::Invalid)
        );
        assert_eq!(
            Chain::decode(&mut oleaph_codec::Reader::new(&[9])),
            Err(oleaph_codec::DecodeError::Tag(9))
        );
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn a_chain_changed_or_cut_anywhere_lets_no_key_speak(
            at in any::<prop::sample::Index>(),
            change in 1_u8..,
        ) {
            let root = key(Algorithm::MlDsa65, 1);
            let session = key(Algorithm::MlDsa65, 2);
            let delegation = Delegation::new(session.verifying_key(), 99);
            let chain = Chain::new(
                root.verifying_key(),
                vec![SignedDelegation::sign(&root, delegation)],
            );
            let speaks = |bytes: &[u8]| {
                let mut reader = oleaph_codec::Reader::new(bytes);
                Chain::decode(&mut reader).is_ok_and(|decoded| {
                    reader.finish().is_ok() && decoded.session(50, &ANY).is_ok()
                })
            };
            let mut bytes = Vec::new();
            chain.encode(&mut bytes).unwrap();
            prop_assert!(speaks(&bytes), "as it was made");
            let at = at.index(bytes.len());
            prop_assert!(!speaks(&bytes[..at]), "cut at {}", at);
            bytes[at] ^= change;
            prop_assert!(!speaks(&bytes), "changed at {}", at);
        }
    }

    #[test]
    fn what_checked_out_lately_is_remembered_until_others_push_it_out() {
        let mut recent = Recent::new();
        let digest = |n: usize| {
            let mut bytes = [0; 32];
            bytes[..8].copy_from_slice(&u64::try_from(n).unwrap().to_le_bytes());
            bytes
        };
        assert!(!recent.seen(digest(0)), "not yet");
        for n in 0..REMEMBERED {
            recent.keep(digest(n));
        }
        assert!(recent.seen(digest(0)), "remembered");
        // Seen again, the first is the latest: the second goes first.
        recent.keep(digest(REMEMBERED));
        assert!(recent.seen(digest(0)), "kept");
        assert!(!recent.seen(digest(1)), "pushed out");
        assert!(recent.seen(digest(2)), "the rest stay");
    }

    #[test]
    fn a_remembered_signature_vouches_for_nothing_else() {
        let signer = key(Algorithm::Ed25519, 31);
        let message = b"remembered delegation";
        let signature = signer.sign(message);
        let verifying = signer.verifying_key();
        assert!(checked(&verifying, message, &signature), "checks out");
        assert!(checked(&verifying, message, &signature), "remembered");
        let other = key(Algorithm::Ed25519, 32);
        assert!(
            !checked(&other.verifying_key(), message, &signature),
            "another key"
        );
        assert!(
            !checked(&verifying, b"another message", &signature),
            "another message"
        );
        assert!(
            !checked(&verifying, message, &signer.sign(b"other")),
            "another signature"
        );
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
        assert_eq!(
            chain.session(50, &ANY),
            Ok(&session.verifying_key()),
            "the last"
        );
        assert_eq!(chain.session(51, &ANY), Err(Broken::Expired(1)), "ended");
        assert_eq!(
            chain.session(101, &ANY),
            Err(Broken::Expired(0)),
            "the first ended"
        );
        let direct = Chain::direct(root.verifying_key());
        assert_eq!(
            direct.session(u64::MAX, &ANY),
            Ok(&root.verifying_key()),
            "itself"
        );
        let skipped = Chain::new(root.verifying_key(), vec![second.clone()]);
        assert_eq!(
            skipped.session(0, &ANY),
            Err(Broken::Signature(0)),
            "not the root's"
        );
        let reordered = Chain::new(root.verifying_key(), vec![second, first]);
        assert_eq!(
            reordered.session(0, &ANY),
            Err(Broken::Signature(0)),
            "out of order"
        );
        let stretched = SignedDelegation::new(
            Delegation::new(middle.verifying_key(), 1000),
            chain.delegations().first().unwrap().signature().clone(),
        );
        let forged = Chain::new(root.verifying_key(), vec![stretched]);
        assert_eq!(
            forged.session(0, &ANY),
            Err(Broken::Signature(0)),
            "a later end"
        );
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
                // The Internet Computer's agents know no post-quantum keys.
                Algorithm::MlDsa65
                | Algorithm::MlDsa65Ed25519
                | Algorithm::SlhDsaSha2_128f
                | Algorithm::MlDsa87
                | Algorithm::SlhDsaSha2_128s => continue,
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
    fn only_post_quantum_keys_speak_unless_any_algorithm_is_trusted() {
        let root = key(Algorithm::MlDsa65Ed25519, 1);
        let session = key(Algorithm::MlDsa65, 2);
        let classical = key(Algorithm::Ed25519, 3);
        let resistant = Chain::new(
            root.verifying_key(),
            vec![SignedDelegation::sign(
                &root,
                Delegation::new(session.verifying_key(), 10),
            )],
        );
        assert_eq!(
            Trust::keys_only().callers(),
            Callers::PostQuantum,
            "the default"
        );
        assert_eq!(
            resistant.session(0, &Trust::keys_only()),
            Ok(&session.verifying_key()),
            "post-quantum throughout"
        );
        let to_classical = Chain::new(
            root.verifying_key(),
            vec![SignedDelegation::sign(
                &root,
                Delegation::new(classical.verifying_key(), 10),
            )],
        );
        assert_eq!(
            to_classical.session(0, &Trust::keys_only()),
            Err(Broken::Classical(Algorithm::Ed25519)),
            "a classical session"
        );
        assert_eq!(
            to_classical.session(0, &ANY),
            Ok(&classical.verifying_key()),
            "allowed"
        );
        let from_classical = Chain::direct(classical.verifying_key());
        assert_eq!(
            from_classical.session(0, &Trust::keys_only()),
            Err(Broken::Classical(Algorithm::Ed25519)),
            "a classical root"
        );
        assert_eq!(
            ANY.with(Callers::PostQuantum),
            Trust::keys_only(),
            "back again"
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
            longest(Chain::MAX_DELEGATIONS).session(0, &ANY),
            Ok(&root.verifying_key()),
            "twenty"
        );
        assert_eq!(
            longest(Chain::MAX_DELEGATIONS.checked_add(1).unwrap()).session(0, &ANY),
            Err(Broken::TooLong),
            "twenty-one"
        );
    }

    #[cfg(feature = "ic")]
    mod canister {
        use super::key;
        use crate::delegation::{
            Broken, Callers, CanisterRoot, Chain, Delegation, Root, SignedDelegation, Trust,
            vouched,
        };
        use crate::ic::testing::{TestSigner, sign};
        use crate::ic::{CanisterKey, Rejection};
        use crate::{Algorithm, Principal, VerifyingKey};

        fn identity() -> CanisterKey {
            CanisterKey::new("rdmx6-jaaaa-aaaaa-aaadq-cai".parse().unwrap(), vec![9; 32]).unwrap()
        }

        #[test]
        fn a_canister_may_start_a_chain() {
            let ic = TestSigner::new(31);
            let trust = Trust::internet_computer(ic.root());
            let session = key(Algorithm::Ed25519, 4);
            let later = key(Algorithm::EcdsaP256, 5);
            let first = Delegation::new(session.verifying_key(), 100);
            let signature = sign(&identity(), &first.signed(), &ic);
            let root = CanisterRoot::new(identity(), first.clone(), signature.clone());
            let chain = Chain::from_canister(root.clone(), Vec::new());
            assert_eq!(
                chain.sender(),
                Principal::self_authenticating(&identity().to_der()),
                "the canister key's"
            );
            assert!(
                matches!(chain.root(), Root::Canister(found) if *found == root),
                "root"
            );
            assert_eq!(root.key(), &identity(), "key");
            assert_eq!(root.delegation(), &first, "delegation");
            assert_eq!(root.signature(), signature, "signature");
            assert_eq!(
                chain.session(100, &trust),
                Ok(&session.verifying_key()),
                "the session key"
            );
            assert_eq!(chain.session(101, &trust), Err(Broken::Expired(0)), "ended");
            assert_eq!(
                chain.session(0, &Trust::keys_only()),
                Err(Broken::Untrusted),
                "untrusted"
            );
            assert_eq!(
                chain.session(0, &trust.clone().with(Callers::PostQuantum)),
                Err(Broken::Untrusted),
                "trusted, but only for post-quantum callers"
            );
            assert_eq!(
                chain.session(0, &Trust::internet_computer(TestSigner::new(32).root())),
                Err(Broken::Canister(Rejection::Forged)),
                "another Internet Computer"
            );

            let onward =
                SignedDelegation::sign(&session, Delegation::new(later.verifying_key(), 50));
            let longer = Chain::from_canister(root.clone(), vec![onward.clone()]);
            assert_eq!(
                longer.session(50, &trust),
                Ok(&later.verifying_key()),
                "onward"
            );
            assert_eq!(
                longer.session(51, &trust),
                Err(Broken::Expired(1)),
                "the second ended"
            );
            let skipped =
                SignedDelegation::sign(&session, Delegation::new(later.verifying_key(), 50));
            let broken = Chain::from_canister(root, vec![onward, skipped]);
            assert_eq!(
                broken.session(0, &trust),
                Err(Broken::Signature(2)),
                "counted from the root"
            );

            let stretched = CanisterRoot::new(
                identity(),
                Delegation::new(session.verifying_key(), 1000),
                signature,
            );
            assert_eq!(
                Chain::from_canister(stretched, Vec::new()).session(0, &trust),
                Err(Broken::Canister(Rejection::NotSigned)),
                "a later end"
            );
        }

        #[test]
        fn internet_identity_lets_an_ml_dsa_key_speak() {
            // What Internet Identity itself answered to a page's ICRC-34
            // request for an ML-DSA-65 key: the release of December 2026 in
            // DFINITY's local network, whose root key this is.
            let root = "308182301d060d2b0601040182dc7c0503010201060c2b0601040182dc7c0503\
                 0201036100a587ac27884f235a91ddd86927eec11e09872417231b41ab8fb956\
                 05c633af9702849c0ad6929613392b39c715fc232c0a0d8eb00a1ea91985b3e4\
                 40bc9d0b78a5872f96dae753f395cd6602516ad58748d698958976c6c25b86c5\
                 5aa30a3af9";
            let seed = [
                0x7e, 0x4a, 0x23, 0xb8, 0x57, 0x83, 0xd2, 0x9c, 0xdd, 0x4b, 0xb0, 0xc7, 0xc5, 0x1f,
                0x0a, 0x42, 0xd2, 0x91, 0x1f, 0x34, 0xd6, 0xad, 0x75, 0xea, 0x47, 0x33, 0x45, 0x33,
                0x65, 0xce, 0x94, 0x14,
            ];
            let session = include_bytes!("../testdata/internet-identity-session.der");
            let signature = include_bytes!("../testdata/internet-identity-signature.cbor");
            let ends = 1_798_227_242_032_685_705;

            let trust = Trust::internet_computer(root.parse().unwrap());
            let session = VerifyingKey::from_spki(session).unwrap();
            let user = CanisterKey::new(
                "rdmx6-jaaaa-aaaaa-aaadq-cai".parse().unwrap(),
                seed.to_vec(),
            );
            let delegation = Delegation::new(session.clone(), ends);
            let answered = CanisterRoot::new(user.unwrap(), delegation, signature.to_vec());
            let chain = Chain::from_canister(answered, Vec::new());
            assert_eq!(session.algorithm(), Algorithm::MlDsa65);
            assert_eq!(chain.session(ends, &trust), Ok(&session));
            assert_eq!(
                chain.sender().to_string(),
                "a2f6z-vn2w5-eyym5-6qkpt-lkjie-quoxy-rkcri-4a6xv-uqexo-c6ay3-aqe"
            );
        }

        #[test]
        fn a_remembered_canister_s_signature_vouches_for_nothing_else() {
            let (ic, payload) = (TestSigner::new(33), b"remembered delegation");
            let (key, root) = (identity(), ic.root());
            let signature = sign(&key, payload, &ic);
            assert_eq!(vouched(&key, payload, &signature, &root), Ok(()), "vouched");
            assert_eq!(vouched(&key, payload, &signature, &root), Ok(()), "again");
            let other = CanisterKey::new(key.canister(), vec![8; 32]).unwrap();
            let elsewhere = TestSigner::new(34);
            let theirs = sign(&key, payload, &elsewhere);
            for (vouched, expected, why) in [
                (
                    vouched(&other, payload, &signature, &root),
                    Rejection::NotSigned,
                    "another key",
                ),
                (
                    vouched(&key, b"another payload", &signature, &root),
                    Rejection::NotSigned,
                    "another payload",
                ),
                (
                    vouched(&key, payload, &theirs, &root),
                    Rejection::Forged,
                    "another signature",
                ),
                (
                    vouched(&key, payload, &signature, &elsewhere.root()),
                    Rejection::Forged,
                    "another Internet Computer",
                ),
            ] {
                assert_eq!(vouched, Err(expected), "{why}");
            }
        }

        #[test]
        fn a_canister_s_delegation_counts_toward_the_limit() {
            let ic = TestSigner::new(31);
            let trust = Trust::internet_computer(ic.root());
            let session = key(Algorithm::Ed25519, 4);
            let first = Delegation::new(session.verifying_key(), 100);
            let signature = sign(&identity(), &first.signed(), &ic);
            let root = CanisterRoot::new(identity(), first, signature);
            let link =
                SignedDelegation::sign(&session, Delegation::new(session.verifying_key(), 100));
            let longest =
                Chain::from_canister(root.clone(), vec![link.clone(); Chain::MAX_DELEGATIONS - 1]);
            assert_eq!(
                longest.session(0, &trust),
                Ok(&session.verifying_key()),
                "as long as allowed"
            );
            let longer = Chain::from_canister(root, vec![link; Chain::MAX_DELEGATIONS]);
            assert_eq!(longer.session(0, &trust), Err(Broken::TooLong), "longer");
        }
    }
}
