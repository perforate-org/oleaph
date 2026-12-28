//! A key kept away from the cluster, that gives the secrets of a
//! [`Keyring`](crate::Keyring) back once every other copy is lost.

use std::fmt;

use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use aws_lc_rs::digest::{SHA256, digest};
use aws_lc_rs::error::Unspecified;
use aws_lc_rs::hkdf::{HKDF_SHA512, Salt};
use aws_lc_rs::rand;
use x_wing::{
    CIPHERTEXT_SIZE, Ciphertext, Decapsulate as _, DecapsulationKey, Decapsulator as _,
    ENCAPSULATION_KEY_SIZE, ENCAPSULATION_RANDOMNESS_SIZE, EncapsulationKey, KeyExport as _,
};
use zeroize::Zeroizing;

use crate::split::{self, Share, Split};
use crate::{SECRET, Unopened, Unsealable, hex};

/// What every sealed copy of a secret starts with: `OLRK`, version 1.
const HEAD: [u8; 6] = *b"OLRK\x01\x00";

/// What each derivation is for. Never changed: doing so changes the keys.
const COPY: &[u8] = b"oleaph 2026-12 recovery copy";
const VOUCH: &[u8] = b"oleaph 2026-12 recovery vouch";

/// What the texts of a whole key and of a share start with.
const WHOLE: &str = "oleaph-recovery-key";
const SHARE: &str = "oleaph-recovery-share";

/// How long the closing half is as bytes: a public key, and a voucher.
const CLOSING: usize = ENCAPSULATION_KEY_SIZE + SECRET;

/// The half of a [`RecoveryKey`] that closes: it seals copies of secrets
/// that it cannot open again.
///
/// Its public key is one of X-Wing, X25519 and ML-KEM-768 together, so that
/// a copy kept for years stays closed unless both are broken. The voucher
/// beside it, which the cluster and the recovery key alone know, goes into
/// the key of each copy: whoever only keeps the archive cannot slip in a
/// secret of their own. The whole of X-Wing's ciphertext goes in too, as
/// Kang, Lee and Son (2026) advise.
pub(crate) struct Closing {
    public: EncapsulationKey,
    vouch: Zeroizing<[u8; SECRET]>,
}

/// A copy of a secret, to be sealed for whoever holds a recovery key.
pub struct Copy<'a> {
    closing: &'a Closing,
    name: String,
    secret: &'a [u8; SECRET],
}

/// The key that opens the copies of a cluster's secrets. No node holds it.
///
/// `Debug` shows nothing of it.
///
/// ```
/// use oleaph_seal::{Keyring, RecoveryKey, new_key};
///
/// let recovery = RecoveryKey::new()?;
/// let secret = new_key()?;
/// let ring: Keyring = [secret.as_str(), recovery.line()?.as_str()].join("\n").parse()?;
/// for copy in ring.copies() {
///     let sealed = copy.seal()?;
///     assert_eq!(recovery.open(copy.name(), &sealed)?, secret);
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct RecoveryKey(DecapsulationKey);

/// Why texts do not give a recovery key. It shows nothing of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unrecovered {
    /// The text with that number, from 1 on, holds a mistake.
    #[error("text {0} is no recovery key, nor a share of one: is a digit wrong?")]
    Mistaken(usize),
    /// They are of several keys.
    #[error("the shares are of different recovery keys")]
    Mixed,
    /// There are fewer shares than are needed.
    #[error("{given} different shares given, and {needed} are needed")]
    Few {
        /// How many were given.
        given: usize,
        /// How many give the key back.
        needed: u8,
    },
    /// Each reads well, but together they do not give the key they name.
    #[error("the shares do not give their recovery key back")]
    Wrong,
}

impl Closing {
    /// The closing half that the hex digits of `text` write.
    pub(crate) fn read(text: &str) -> Option<Self> {
        let bytes = hex::read::<CLOSING>(text)?;
        let (public, vouch) = bytes.split_first_chunk::<ENCAPSULATION_KEY_SIZE>()?;
        Some(Self {
            public: EncapsulationKey::try_from(&public[..]).ok()?,
            vouch: Zeroizing::new(vouch.try_into().ok()?),
        })
    }

    /// What tells this key from others: 16 hex digits.
    fn id(&self) -> String {
        let hash = digest(&SHA256, &self.public.to_bytes());
        hex::write(hash.as_ref()).chars().take(16).collect()
    }

    /// A copy of `secret`, which is called `id`.
    pub(crate) fn copy<'a>(&'a self, id: &str, secret: &'a [u8; SECRET]) -> Copy<'a> {
        Copy {
            closing: self,
            name: format!("{}-{id}", self.id()),
            secret,
        }
    }

    /// The key of the copy called `name`, with the `shared` secret that
    /// `ciphertext` carries. Nothing else is ever sealed with it.
    fn key(
        &self,
        name: &str,
        ciphertext: &[u8],
        shared: &[u8],
    ) -> Result<LessSafeKey, Unspecified> {
        let mut secret = Zeroizing::new([0; SECRET * 2]);
        for (byte, given) in secret.iter_mut().zip(shared.iter().chain(&*self.vouch)) {
            *byte = *given;
        }
        let info = [COPY, name.as_bytes()];
        let prk = Salt::new(HKDF_SHA512, ciphertext).extract(&*secret);
        Ok(LessSafeKey::new(UnboundKey::from(
            prk.expand(&info, &AES_256_GCM)?,
        )))
    }
}

impl Copy<'_> {
    /// What it is called, the same each time. It says nothing of the secret.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Seals it.
    ///
    /// # Errors
    ///
    /// When the system gives no randomness.
    pub fn seal(&self) -> Result<Vec<u8>, Unsealable> {
        let mut random = Zeroizing::new([0; ENCAPSULATION_RANDOMNESS_SIZE]);
        rand::fill(&mut *random).map_err(|_| Unsealable)?;
        let public = &self.closing.public;
        let (ciphertext, shared) = public.encapsulate_deterministic((&*random).into());
        let shared = Zeroizing::new(shared.0);
        let key = self.closing.key(&self.name, &ciphertext, &*shared);
        let mut body = *self.secret;
        let tag = key
            .and_then(|key| key.seal_in_place_separate_tag(only(), Aad::from(HEAD), &mut body))
            .map_err(|_| Unsealable)?;
        Ok([&HEAD[..], &ciphertext, &body, tag.as_ref()].concat())
    }
}

impl fmt::Debug for Copy<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Copy")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl RecoveryKey {
    /// Another key each time.
    ///
    /// # Errors
    ///
    /// When the system gives no randomness.
    pub fn new() -> Result<Self, Unsealable> {
        let mut seed = Zeroizing::new([0; SECRET]);
        rand::fill(&mut *seed).map_err(|_| Unsealable)?;
        Ok(Self(DecapsulationKey::from(*seed)))
    }

    /// The key that `texts` write: one whole, or enough shares of one.
    /// Lines that start with `#` say nothing.
    ///
    /// # Errors
    ///
    /// When there are too few, or they do not belong together, or one has a
    /// mistake.
    pub fn read<'a>(texts: impl IntoIterator<Item = &'a str>) -> Result<Self, Unrecovered> {
        let mut shares: Vec<Share<SECRET>> = Vec::new();
        let mut of = None;
        for (text, number) in texts.into_iter().zip(1..) {
            let mistaken = Unrecovered::Mistaken(number);
            let written = Written::read(text).ok_or(mistaken)?;
            let Some((share, needed)) = written.share else {
                return Self::known(&written.secret, &written.id).ok_or(mistaken);
            };
            let whose = (written.id, needed);
            if of.get_or_insert_with(|| whose.clone()) != &whose {
                return Err(Unrecovered::Mixed);
            }
            if !shares.iter().any(|(other, _)| *other == share) {
                shares.push((share, written.secret));
            }
        }
        let (id, needed) = of.ok_or(Unrecovered::Mistaken(1))?;
        let given = shares.len();
        shares.truncate(needed.into());
        if shares.len() < usize::from(needed) {
            return Err(Unrecovered::Few { given, needed });
        }
        Self::known(&split::join(&shares), &id).ok_or(Unrecovered::Wrong)
    }

    /// The key of `seed`, if that is the one called `id`.
    fn known(seed: &[u8; SECRET], id: &str) -> Option<Self> {
        let key = Self(DecapsulationKey::from(*seed));
        (key.closing().ok()?.id() == id).then_some(key)
    }

    fn closing(&self) -> Result<Closing, Unspecified> {
        let mut vouch = Zeroizing::new([0; SECRET]);
        Salt::new(HKDF_SHA512, &[])
            .extract(self.0.as_bytes())
            .expand(&[VOUCH], &AES_256_GCM)?
            .fill(&mut *vouch)?;
        Ok(Closing {
            public: self.0.encapsulation_key().clone(),
            vouch,
        })
    }

    /// The line that has a [`Keyring`](crate::Keyring) make copies for this
    /// key. It opens none of them.
    ///
    /// # Errors
    ///
    /// When a derivation fails, which none does for a key of 32 bytes.
    pub fn line(&self) -> Result<Zeroizing<String>, Unsealable> {
        let Closing { public, vouch } = self.closing().map_err(|_| Unsealable)?;
        let bytes = Zeroizing::new([public.to_bytes().as_slice(), &*vouch].concat());
        let digits = hex::write(&bytes);
        Ok(Zeroizing::new([crate::RECOVERY, " ", &digits].concat()))
    }

    /// The whole key, as a line that [`RecoveryKey::read`] takes.
    ///
    /// # Errors
    ///
    /// As [`RecoveryKey::line`].
    pub fn whole(&self) -> Result<Zeroizing<String>, Unsealable> {
        self.write(self.0.as_bytes(), None)
    }

    /// The key in shares, each a line that [`RecoveryKey::read`] takes.
    ///
    /// # Errors
    ///
    /// When the system gives no randomness.
    pub fn shares(&self, split: Split) -> Result<Vec<Zeroizing<String>>, Unsealable> {
        split::split(self.0.as_bytes(), split)?
            .iter()
            .map(|(number, share)| self.write(share, Some((*number, split.needed()))))
            .collect()
    }

    fn write(
        &self,
        secret: &[u8; SECRET],
        share: Option<(u8, u8)>,
    ) -> Result<Zeroizing<String>, Unsealable> {
        let id = self.closing().map_err(|_| Unsealable)?.id();
        Ok(Written::text(secret, share, &id))
    }

    /// The line of the secret that `sealed` holds, the copy called `name`.
    ///
    /// # Errors
    ///
    /// When it was sealed for another key, or for another name, or was
    /// changed since, or whoever sealed it had not this key's line.
    pub fn open(&self, name: &str, sealed: &[u8]) -> Result<Zeroizing<String>, Unopened> {
        let rest = sealed.strip_prefix(&HEAD).ok_or(Unopened::Unsealed)?;
        let closing = self.closing().map_err(|_| Unopened::Foreign)?;
        if !name.starts_with(&closing.id()) {
            return Err(Unopened::Foreign);
        }
        let (ciphertext, body) = rest
            .split_first_chunk::<CIPHERTEXT_SIZE>()
            .ok_or(Unopened::Changed)?;
        let shared = self.0.decapsulate(&Ciphertext::from(*ciphertext));
        let shared = Zeroizing::new(shared.0);
        let mut body = Zeroizing::new(body.to_vec());
        let key = closing.key(name, ciphertext, &*shared);
        let secret = key
            .and_then(|key| {
                key.open_in_place(only(), Aad::from(HEAD), &mut body)
                    .map(|secret| hex::write(secret))
            })
            .map_err(|_| Unopened::Changed)?;
        Ok(secret)
    }
}

impl fmt::Debug for RecoveryKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecoveryKey").finish_non_exhaustive()
    }
}

/// What a text of a recovery key says.
struct Written {
    secret: Zeroizing<[u8; SECRET]>,
    /// For a share, its number and how many are needed.
    share: Option<(u8, u8)>,
    /// Which key it is, or is a share of.
    id: String,
}

impl Written {
    /// The text of `secret`, in groups that a person can copy by hand, with
    /// the first 8 digits of a hash that tells when one was miscopied.
    fn text(secret: &[u8; SECRET], share: Option<(u8, u8)>, id: &str) -> Zeroizing<String> {
        let mut text = Zeroizing::new(String::with_capacity(160));
        match share {
            Some((number, needed)) => {
                text.extend([SHARE, " ", &number.to_string(), " ", &needed.to_string()]);
            }
            None => text.push_str(WHOLE),
        }
        for group in secret.chunks(4) {
            text.extend([" ", hex::write(group).as_str()]);
        }
        text.extend([" ", id]);
        let check = check(&text);
        text.extend([" ", &check]);
        text
    }

    fn read(text: &str) -> Option<Self> {
        let mut lines = text.lines().map(str::trim);
        let mut lines = lines
            .by_ref()
            .filter(|line| !line.is_empty() && !line.starts_with('#'));
        let line = Zeroizing::new(lines.next()?.to_ascii_lowercase());
        let mut words = line.split_ascii_whitespace();
        let share = match words.next()? {
            WHOLE => None,
            SHARE => Some((words.next()?.parse().ok()?, words.next()?.parse().ok()?)),
            _ => return None,
        };
        // A share numbered 0 would be the secret itself, and a needed one
        // or none at all is no share.
        if lines.next().is_some() || share.is_some_and(|(number, needed)| number < 1 || needed < 2)
        {
            return None;
        }
        let (_check, id) = (words.next_back()?, words.next_back()?.to_owned());
        let mut digits = Zeroizing::new(String::with_capacity(SECRET * 2));
        digits.extend(words);
        let secret = hex::read(&digits)?;
        // Written again, it is the same, its check too.
        let again = Self::text(&secret, share, &id);
        let is_same = again
            .split(' ')
            .flat_map(str::chars)
            .eq(line.split_ascii_whitespace().flat_map(str::chars));
        is_same.then_some(Self { secret, share, id })
    }
}

/// The first 8 hex digits of the hash of `text`.
fn check(text: &str) -> String {
    let hash = digest(&SHA256, text.as_bytes());
    hex::write(hash.as_ref()).chars().take(8).collect()
}

/// The nonce of a key that seals one copy.
fn only() -> Nonce {
    Nonce::assume_unique_for_key([0; 12])
}

#[cfg(test)]
mod tests {
    use zeroize::Zeroizing;

    use super::{HEAD, RecoveryKey, Unrecovered, Written};
    use crate::{Keyring, Unopened};

    fn key(byte: u8) -> RecoveryKey {
        RecoveryKey(super::DecapsulationKey::from([byte; 32]))
    }

    fn ring(secrets: &[&str], recoveries: &[&RecoveryKey]) -> Keyring {
        let mut lines: Vec<String> = secrets.iter().map(|digits| digits.repeat(32)).collect();
        lines.extend(recoveries.iter().map(|key| key.line().unwrap().to_string()));
        lines.join("\n").parse().unwrap()
    }

    //= docs/backup.md#a-recovery-key
    //# Nodes add copies of the sealing keys to the archive that only the
    //# recovery key opens.
    #[test]
    fn a_recovery_key_opens_the_copies_made_for_it() {
        let (ours, theirs) = (key(1), key(2));
        let ring = ring(&["0a", "0b"], &[&ours, &theirs]);
        let copies: Vec<_> = ring.copies().collect();
        let names: Vec<_> = copies.iter().map(super::Copy::name).collect();
        assert_eq!(names.len(), 4, "each secret, for each");
        for (copy, (key, other, secret)) in copies.iter().zip([
            (&ours, &theirs, "0a"),
            (&ours, &theirs, "0b"),
            (&theirs, &ours, "0a"),
            (&theirs, &ours, "0b"),
        ]) {
            let sealed = copy.seal().unwrap();
            assert_ne!(sealed, copy.seal().unwrap(), "no two alike");
            let opened = key.open(copy.name(), &sealed).unwrap();
            assert_eq!(*opened, secret.repeat(32));
            assert_eq!(other.open(copy.name(), &sealed), Err(Unopened::Foreign));
            let shown = format!("{copy:?}");
            assert!(shown.contains(copy.name()) && !shown.contains(&*secret.repeat(32)));
        }
        let again: Vec<_> = ring.copies().map(|copy| copy.name().to_owned()).collect();
        assert_eq!(names, again, "called the same each time");
    }

    #[test]
    fn a_copy_that_was_changed_or_renamed_does_not_open() {
        let (key, ring) = (key(1), ring(&["0a", "0b"], &[&key(1)]));
        let copies: Vec<_> = ring.copies().collect();
        let (name, sealed) = (copies[0].name(), copies[0].seal().unwrap());
        assert_eq!(key.open(copies[1].name(), &sealed), Err(Unopened::Changed));
        assert_eq!(key.open(name, b"OLSE"), Err(Unopened::Unsealed));
        assert_eq!(key.open(name, &HEAD), Err(Unopened::Changed));
        // Of X25519 and ML-KEM, of the secret and of the tag.
        for at in [6, 6 + 1088, 6 + 1120, sealed.len() - 1] {
            let mut changed = sealed.clone();
            changed[at] ^= 1;
            assert_eq!(key.open(name, &changed), Err(Unopened::Changed), "{at}");
        }
    }

    #[test]
    fn whoever_knows_the_public_key_alone_makes_no_copy() {
        let key = key(1);
        let line = key.line().unwrap();
        let (public, _) = line.split_at(line.len() - 64);
        let forged = [public, &"00".repeat(32)].concat();
        let ring: Keyring = ["0a".repeat(32), forged].join("\n").parse().unwrap();
        let copy = ring.copies().next().unwrap();
        let sealed = copy.seal().unwrap();
        assert_eq!(key.open(copy.name(), &sealed), Err(Unopened::Changed));
    }

    //= docs/backup.md#a-recovery-key
    //# With --split 2/3 it comes in three files, of which any two will do.
    #[test]
    fn a_key_reads_back_whole_or_from_enough_shares() {
        let key = key(7);
        let is_it = |read: Result<RecoveryKey, _>| {
            assert_eq!(*read.unwrap().line().unwrap(), *key.line().unwrap());
        };
        let whole = key.whole().unwrap();
        is_it(RecoveryKey::read([&**whole]));
        let typed = format!("# kept in the safe\n\n {} \n", whole.to_uppercase());
        is_it(RecoveryKey::read([&*typed]));

        let shares = key.shares("2/3".parse().unwrap()).unwrap();
        let read = |which: &[&Zeroizing<String>]| {
            RecoveryKey::read(which.iter().map(|share| share.as_str()))
        };
        let [one, two, three] = &shares[..] else {
            panic!("three shares");
        };
        for enough in [
            &[one, two][..],
            &[three, one],
            &[two, three],
            &[one, two, three],
        ] {
            is_it(read(enough));
        }
        let few = |given| Unrecovered::Few { given, needed: 2 };
        assert_eq!(read(&[one]).unwrap_err(), few(1));
        assert_eq!(read(&[one, one]).unwrap_err(), few(1), "twice the same");
        assert_eq!(read(&[]).unwrap_err(), Unrecovered::Mistaken(1));
        let other = super::tests::key(8).shares("2/3".parse().unwrap()).unwrap();
        assert_eq!(read(&[one, &other[1]]).unwrap_err(), Unrecovered::Mixed);
        let anew = key.shares("2/3".parse().unwrap()).unwrap();
        assert_eq!(read(&[one, &anew[1]]).unwrap_err(), Unrecovered::Wrong);
    }

    //= docs/backup.md#a-recovery-key
    //# a typing mistake is found
    #[test]
    fn a_miscopied_text_is_found_out() {
        let key = key(7);
        let share = key.shares("2/3".parse().unwrap()).unwrap().remove(0);
        let miscopied = |text: &str, at: usize| {
            let other = if text.as_bytes()[at] == b'3' {
                "4"
            } else {
                "3"
            };
            let mut wrong = text.to_owned();
            wrong.replace_range(at..=at, other);
            wrong
        };
        for text in [key.whole().unwrap(), share] {
            for at in "oleaph-recovery-".len()..text.len() {
                let wrong = miscopied(&text, at);
                let read = RecoveryKey::read([&*wrong]).unwrap_err();
                assert_eq!(read, Unrecovered::Mistaken(1), "{wrong}");
            }
        }
    }

    #[test]
    fn a_text_is_one_whole_key_or_one_share_that_needs_others() {
        let id = key(7).closing().unwrap().id();
        let read = |share| Written::read(&Written::text(&[7; 32], share, &id)).is_some();
        assert!(read(None) && read(Some((1, 2))) && read(Some((16, 16))));
        assert!(!read(Some((0, 2))), "the secret itself");
        assert!(!read(Some((1, 1))) && !read(Some((1, 0))));
        let whole = key(7).whole().unwrap();
        assert!(Written::read(&[&**whole, &**whole].join("\n")).is_none());
        assert!(Written::read("").is_none());
    }

    /// Copies are kept for years: what opens them must not change unseen.
    #[test]
    fn a_key_stays_the_one_it_is() {
        let text = key(7).whole().unwrap();
        assert_eq!(
            *text,
            "oleaph-recovery-key 07070707 07070707 07070707 07070707 07070707 07070707 \
             07070707 07070707 74943b4ecd441ec7 1b888b01"
        );
        let name = "74943b4ecd441ec7-8c0a573476c2801cbcc545d9dfcd35a2";
        let copy = include_bytes!("../testdata/copy.olrk");
        assert_eq!(*key(7).open(name, copy).unwrap(), "0a".repeat(32));
        assert_eq!(format!("{:?}", key(7)), "RecoveryKey { .. }");
    }
}
