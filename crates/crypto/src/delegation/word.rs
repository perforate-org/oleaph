//! An app's word on whom a session key speaks for.
//!
//! An app holds no secret key: every replica of its shard runs it, and would
//! hold the key too. So an app that signs people in does not sign. It writes
//! what it [says](Said) among its keys, as its [`Word`], where the committee of its shard attests it as
//! it does all the shard holds. Whoever checks that certificate, such as a
//! shard whose apps take the word of this one, keeps the word's
//! [digest](Word::digest), and lets the session key speak from then on
//! ([`Trust::hearing`](super::Trust::hearing)): the certificate, many times as
//! long as a key, comes once, and not with each request.

use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader, put_bytes};
use sha2::{Digest as _, Sha256};
#[cfg(not(feature = "verify"))]
use verus_builtin_macros::verus;
#[cfg(feature = "verify")]
use vstd::prelude::*;

use super::{Broken, Delegation, Trust, put_delegation, read_delegation};
use crate::{Principal, Signature, VerifyingKey};

/// What the digest of a [`Word`] covers before the word.
const DOMAIN: &[u8] = b"oleaph 2027-01 word of an app";

/// What the [name](Said::name) of what an app says covers before it.
const SAID: &[u8] = b"oleaph 2027-01 said by an app";

/// What a [farewell](Word::farewell) starts with.
const FAREWELL: &[u8] = b"oleaph 2027-01 farewell";

verus! {

/// What an app says of someone to the apps of one space: that a session key
/// speaks for them, until a time.
///
/// It names no app: an app need not know how others name it, as it says so
/// among its own keys.
#[derive(Debug, Clone, PartialEq, Eq)]
#[verifier::external_derive]
pub struct Said {
    audience: Vec<u8>,
    person: [u8; 32],
    delegation: Delegation,
}

/// What an app [said](Said), and which app.
#[derive(Debug, Clone, PartialEq, Eq)]
#[verifier::external_derive]
pub struct Word {
    issuer: Vec<u8>,
    said: Said,
}

impl Said {
    /// That `delegation` lets its key speak for `person` to the space that
    /// `audience` names: a number that the app gave someone for that space
    /// alone, so that no two spaces can tell that someone is the same.
    #[must_use]
    #[verifier::external]
    pub const fn new(audience: Vec<u8>, person: [u8; 32], delegation: Delegation) -> Self {
        Self { audience, person, delegation }
    }

    /// What the app names it by among its keys.
    #[must_use]
    #[verifier::external]
    pub fn name(&self) -> [u8; 32] {
        let mut said = Vec::new();
        // Writing to memory does not fail, and no name is too long to count.
        let _written = self.encode(&mut said);
        Sha256::new().chain_update(SAID).chain_update(said).finalize().into()
    }

    /// The word of the app that `issuer` names, which said so.
    #[must_use]
    #[verifier::external]
    pub const fn by(self, issuer: Vec<u8>) -> Word {
        Word { issuer, said: self }
    }

    /// Appends the audience, length prefixed, the person's number and the
    /// delegation.
    #[verifier::external]
    fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_bytes(out, &self.audience)?;
        out.write_all(&self.person)?;
        put_delegation(out, &self.delegation)
    }

    /// Reads what [`Said::encode`] wrote.
    #[verifier::external]
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let audience = reader.bytes()?.to_vec();
        let person = reader.read()?;
        Ok(Self::new(audience, person, read_delegation(reader)?))
    }
}

impl Word {
    /// Names the app whose word it is.
    #[must_use]
    #[verifier::external]
    pub fn issuer(&self) -> &[u8] {
        &self.issuer
    }

    /// What the app said.
    #[must_use]
    #[verifier::external]
    pub const fn said(&self) -> &Said {
        &self.said
    }

    /// Names the space it is for.
    #[must_use]
    #[verifier::external]
    pub fn audience(&self) -> &[u8] {
        &self.said.audience
    }

    /// The session key, and until when it speaks.
    #[must_use]
    #[verifier::external]
    pub const fn delegation(&self) -> &Delegation {
        &self.said.delegation
    }

    /// The principal of the person: of the app's name and the number it gave
    /// them, so that an app can speak for no other app's people.
    #[must_use]
    #[verifier::external]
    pub fn principal(&self) -> Principal {
        Principal::of_person(&self.issuer, &self.said.person)
    }

    /// What tells it from every other word, in proofs, of which nothing is
    /// known.
    uninterp spec fn told(self) -> [u8; 32];

    /// What tells it from every other word.
    #[must_use]
    #[verifier::external]
    pub fn digest(&self) -> [u8; 32] {
        self.hashed()
    }

    /// [`Word::digest`]. Trusted: it hashes.
    #[verifier::external_body]
    fn hashed(&self) -> (digest: [u8; 32])
        ensures
            digest == self.told(),
    {
        let mut word = Vec::new();
        // Writing to memory does not fail, and no name is too long to count.
        let _written = self.encode(&mut word);
        Sha256::new().chain_update(DOMAIN).chain_update(word).finalize().into()
    }

    /// What the session key signs to speak no more, for whoever heard the word
    /// to forget it before its end.
    #[must_use]
    #[verifier::external]
    pub fn farewell(&self) -> Vec<u8> {
        [FAREWELL, &self.digest()].concat()
    }

    /// Whether the session key signed with `signature` that it speaks no more.
    #[must_use]
    #[verifier::external]
    pub fn is_ended_by(&self, signature: &Signature) -> bool {
        self.said.delegation.key().verify(&self.farewell(), signature)
    }

    /// Whether it lets its key speak at `now` under `trust`, in proofs:
    /// whoever made that trust saw that the app gave it, and the time is not
    /// past.
    pub(super) closed spec fn holds(self, now: u64, trust: Trust) -> bool {
        &&& trust.heard == Some(self.told())
        &&& self.said.delegation.lets_speak(now, trust)
    }

    /// The key the word is on, in proofs.
    pub(super) closed spec fn key(self) -> VerifyingKey {
        self.said.delegation.key
    }

    /// The key it lets speak at `now`, in nanoseconds since the Unix epoch.
    pub(super) fn speaking(&self, now: u64, trust: &Trust) -> (speaking: Result<&VerifyingKey, Broken>)
        ensures
            match speaking {
                Ok(key) => self.holds(now, *trust) && *key == self.key(),
                Err(_) => !self.holds(now, *trust),
            },
    {
        if !trust.heard_of(self.hashed()) {
            return Err(Broken::Unheard);
        }
        trust.admits(&self.said.delegation.key)?;
        self.said.delegation.live(now, 0)
    }

    /// The key the word is on, whether it lets it speak or not.
    pub(super) const fn last(&self) -> (last: &VerifyingKey)
        ensures
            *last == self.key(),
    {
        &self.said.delegation.key
    }

    /// Appends the issuer, length prefixed, and what it said.
    ///
    /// # Errors
    ///
    /// When `out` fails, or a name is too long for its prefix.
    #[verifier::external]
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_bytes(out, &self.issuer)?;
        self.said.encode(out)
    }

    /// Reads what [`Word::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes do not spell a word.
    #[verifier::external]
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let issuer = reader.bytes()?.to_vec();
        Ok(Said::decode(reader)?.by(issuer))
    }
}

} // verus!

/// Who says that a word counts no more.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "nobody else can take a word back, and whoever carries that out handles both"
)]
pub enum Ending {
    /// The key that it lets speak, by this signature of its
    /// [farewell](Word::farewell).
    Key(Box<Signature>),
    /// The app that gave it, among its keys.
    App,
}

#[cfg(test)]
mod tests {
    use oleaph_codec::Reader;
    use proptest::prelude::*;

    use super::{Said, Word};
    use crate::delegation::Root;
    use crate::{
        Algorithm, Broken, Callers, Chain, Delegation, Principal, SignedDelegation, SigningKey,
        Trust,
    };

    const PERSON: [u8; 32] = [5; 32];

    fn session(algorithm: Algorithm) -> SigningKey {
        SigningKey::from_seed(algorithm, [3; 32])
    }

    /// The word of `issuer` to `shop` on the session key, until 100.
    fn word(issuer: &str, person: [u8; 32]) -> Word {
        let key = session(Algorithm::MlDsa65).verifying_key();
        let said = Said::new(b"shop".to_vec(), person, Delegation::new(key, 100));
        said.by(issuer.as_bytes().to_vec())
    }

    fn chain(word: Word, delegations: Vec<SignedDelegation>) -> Chain {
        Chain::from_root(Root::Word(Box::new(word)), delegations)
    }

    #[test]
    fn a_word_lets_its_key_speak_until_it_ends_once_heard() {
        let word = word("id", PERSON);
        let heard = Trust::keys_only().hearing(Some(&word)).into_owned();
        let key = session(Algorithm::MlDsa65).verifying_key();
        let chain = chain(word, Vec::new());
        assert_eq!(chain.session(100, &heard), Ok(&key));
        assert_eq!(chain.last(), &key);
        assert_eq!(chain.session(101, &heard), Err(Broken::Expired(0)));
        let unheard = chain.session(50, &Trust::keys_only());
        assert_eq!(unheard, Err(Broken::Unheard));
    }

    #[test]
    fn a_word_heard_is_that_one_alone() {
        let key = session(Algorithm::MlDsa65).verifying_key();
        let says =
            |to: &[u8], until| Said::new(to.to_vec(), PERSON, Delegation::new(key.clone(), until));
        let heard = word("id", PERSON);
        let others = [
            word("ie", PERSON),
            word("id", [6; 32]),
            says(b"bank", 100).by(b"id".to_vec()),
            says(b"shop", 101).by(b"id".to_vec()),
            // The names end where they say they do.
            says(b"hop", 100).by(b"ids".to_vec()),
        ];
        let trust = Trust::keys_only().hearing(Some(&heard)).into_owned();
        for other in others {
            let spoken = chain(other, Vec::new());
            assert_eq!(spoken.session(50, &trust), Err(Broken::Unheard));
        }
    }

    #[test]
    fn a_word_on_a_classical_key_speaks_only_where_those_do() {
        let key = session(Algorithm::EcdsaP256).verifying_key();
        let said = Said::new(b"shop".to_vec(), PERSON, Delegation::new(key, 100));
        let word = said.by(b"id".to_vec());
        let heard = Trust::keys_only().hearing(Some(&word)).into_owned();
        let chain = chain(word, Vec::new());
        assert_eq!(
            chain.session(50, &heard),
            Err(Broken::Classical(Algorithm::EcdsaP256))
        );
        let any = heard.with(Callers::AnyAlgorithm);
        assert!(chain.session(50, &any).is_ok());
    }

    #[test]
    fn the_key_of_a_word_lets_another_speak() {
        let word = word("id", PERSON);
        let trust = Trust::keys_only().hearing(Some(&word)).into_owned();
        let next = SigningKey::from_seed(Algorithm::MlDsa65, [4; 32]);
        let on = Delegation::new(next.verifying_key(), 60);
        let signed = SignedDelegation::sign(&session(Algorithm::MlDsa65), on.clone());
        let through = chain(word.clone(), vec![signed]);
        assert_eq!(through.session(60, &trust), Ok(&next.verifying_key()));
        let forged = chain(word, vec![SignedDelegation::sign(&next, on)]);
        assert_eq!(forged.session(60, &trust), Err(Broken::Signature(1)));
    }

    #[test]
    fn an_app_names_what_it_says_by_all_of_it() {
        let key = session(Algorithm::MlDsa65).verifying_key();
        let says = |to: &[u8], person, until| {
            Said::new(to.to_vec(), person, Delegation::new(key.clone(), until)).name()
        };
        let name = says(b"shop", PERSON, 100);
        // Whoever said it, which its app need not know.
        assert_eq!(word("id", PERSON).said().name(), name);
        assert_eq!(word("ie", PERSON).said().name(), name);
        assert_ne!(word("id", PERSON).digest(), name);
        let others = [
            says(b"bank", PERSON, 100),
            says(b"shop", [6; 32], 100),
            says(b"shop", PERSON, 101),
        ];
        assert!(!others.contains(&name));
    }

    #[test]
    fn a_person_goes_by_their_number_and_who_gave_it() {
        let of = |issuer, person| chain(word(issuer, person), Vec::new()).sender();
        let ada = of("id", PERSON);
        assert_eq!(ada, Principal::of_person(b"id", &PERSON));
        assert_ne!(ada, of("id", [6; 32]));
        assert_ne!(ada, of("ie", PERSON));
    }

    proptest! {
        #[test]
        fn a_word_decodes_as_it_encodes(issuer: Vec<u8>, audience: Vec<u8>, person: [u8; 32], until: u64) {
            let key = session(Algorithm::MlDsa65).verifying_key();
            let word = Said::new(audience, person, Delegation::new(key, until)).by(issuer);
            let chain = chain(word, Vec::new());
            let mut bytes = Vec::new();
            chain.encode(&mut bytes).unwrap();
            let mut reader = Reader::new(&bytes);
            prop_assert_eq!(Chain::decode(&mut reader), Ok(chain));
            prop_assert!(reader.finish().is_ok());
        }
    }
}
