//! The secrets, and what they seal.

use std::fmt;
use std::io;
use std::str::FromStr;

use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use aws_lc_rs::constant_time::verify_slices_are_equal;
use aws_lc_rs::error::Unspecified;
use aws_lc_rs::hkdf::{HKDF_SHA512, KeyType, Salt};
use aws_lc_rs::key_wrap::{AES_256, AesKek, KeyWrap as _};
use aws_lc_rs::rand;
use oleaph_vault::Vault;
use zeroize::Zeroizing;

use crate::recovery::{Closing, Copy};
use crate::{COPIES, RECOVERY, SECRET, Unopened, Unsealable, hex};

/// What every sealed file starts with: `OLSE`, version 1.
pub(crate) const HEAD: [u8; 6] = *b"OLSE\x01\x00";

/// What each derivation is for. Never changed: doing so changes the keys.
const FILE: &[u8] = b"oleaph 2026-12 sealed file";
const NAME: &[u8] = b"oleaph 2026-12 sealed name";
const ID: &[u8] = b"oleaph 2026-12 sealed id";

pub(crate) const SALT: usize = 32;
pub(crate) const COMMITMENT: usize = 32;

/// A hash, sealed.
pub type Hidden = [u8; 40];

/// The secrets that files are sealed with. The first seals; each opens.
///
/// As text, each is a line of 64 hex digits, and empty lines and those that
/// start with `#` say nothing. To change the secret, add one at the end
/// everywhere, then move it to the front, then drop the old one once
/// nothing it sealed is left. A line that starts with `recovery` is the
/// closing half of a [`RecoveryKey`](crate::RecoveryKey), which the secrets
/// can be [copied](Keyring::copies) for.
///
/// `Debug` shows nothing of them.
///
/// ```
/// use oleaph_seal::Keyring;
///
/// let ring: Keyring = "07".repeat(32).parse()?;
/// let sealed = ring.seal("log/1", b"what was written")?;
/// assert_eq!(ring.open("log/1", &sealed)?, b"what was written");
/// assert!(ring.open("log/2", &sealed).is_err());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct Keyring {
    first: Secret,
    others: Vec<Secret>,
    recoveries: Vec<Closing>,
}

/// Why a text is not a keyring. It shows nothing of the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Malformed {
    /// It has no key.
    #[error("no key")]
    Empty,
    /// A line, counted from 1, is no key.
    #[error("line {0} is not 64 hex digits, nor `recovery` and a recovery key's")]
    Line(usize),
}

/// The line of a new secret, for the text of a [`Keyring`].
///
/// # Errors
///
/// When the system gives no randomness.
pub fn new_key() -> Result<Zeroizing<String>, Unsealable> {
    let mut secret = Zeroizing::new([0; SECRET]);
    rand::fill(&mut *secret).map_err(|_| Unsealable)?;
    Ok(hex::write(&*secret))
}

impl Keyring {
    /// Seals `contents` for `place`, with the first secret.
    ///
    /// # Errors
    ///
    /// When the system gives no randomness, or `contents` is longer than
    /// AES-GCM takes, 64 GiB.
    pub fn seal(&self, place: &str, contents: &[u8]) -> Result<Vec<u8>, Unsealable> {
        let mut salt = [0; SALT];
        rand::fill(&mut salt).map_err(|_| Unsealable)?;
        let once = self.first.once(&salt, place).map_err(|_| Unsealable)?;
        let mut body = contents.to_vec();
        once.key
            .seal_in_place_append_tag(only(), Aad::from(HEAD), &mut body)
            .map_err(|_| Unsealable)?;
        Ok([&HEAD[..], &salt, &once.commitment, &body].concat())
    }

    /// The contents of `sealed`, which is at `place`.
    ///
    /// # Errors
    ///
    /// When no secret sealed it for `place`, or it was changed since.
    pub fn open(&self, place: &str, sealed: &[u8]) -> Result<Vec<u8>, Unopened> {
        let (salt, commitment, body) = parts(sealed)?;
        let once = self
            .secrets()
            .find_map(|secret| secret.committed(salt, commitment, place))
            .ok_or(Unopened::Foreign)?;
        let mut contents = body.to_vec();
        let len = once
            .key
            .open_in_place(only(), Aad::from(HEAD), &mut contents)
            .map_err(|_| Unopened::Changed)?
            .len();
        contents.truncate(len);
        Ok(contents)
    }

    /// Whether the first secret sealed `sealed` for `place`.
    #[must_use]
    pub fn is_by_first(&self, place: &str, sealed: &[u8]) -> bool {
        parts(sealed).is_ok_and(|(salt, commitment, _)| {
            self.first.committed(salt, commitment, place).is_some()
        })
    }

    /// `hash`, sealed for `place` with the first secret: the same each time.
    ///
    /// # Errors
    ///
    /// When the cipher fails, which it does not for a hash.
    pub fn hide(&self, place: &str, hash: &[u8; 32]) -> Result<Hidden, Unsealable> {
        self.first.hide(place, hash).map_err(|_| Unsealable)
    }

    /// `hash`, sealed for `place` with each secret but the first.
    ///
    /// # Errors
    ///
    /// As [`Keyring::hide`].
    pub fn hidden_before(&self, place: &str, hash: &[u8; 32]) -> Result<Vec<Hidden>, Unsealable> {
        let hidden = self.others.iter().map(|secret| secret.hide(place, hash));
        hidden.collect::<Result<_, _>>().map_err(|_| Unsealable)
    }

    /// The hash that `hidden` seals for `place`: `None` when no secret
    /// sealed it.
    #[must_use]
    pub fn find(&self, place: &str, hidden: &Hidden) -> Option<[u8; 32]> {
        self.secrets()
            .find_map(|secret| secret.find(place, hidden).ok())
    }

    /// Each secret, to be sealed for each recovery key the ring names.
    pub fn copies(&self) -> impl Iterator<Item = Copy<'_>> {
        self.recoveries.iter().flat_map(|closing| {
            let named = self
                .secrets()
                .filter_map(|secret| Some((secret.id().ok()?, secret)));
            named.map(|(id, Secret(secret))| closing.copy(&id, secret))
        })
    }

    /// Leaves a copy of each secret for each recovery key in the folder
    /// [`COPIES`] of `vault`, unless it is there.
    ///
    /// # Errors
    ///
    /// When `vault` cannot be read or written, or a copy not sealed.
    pub fn leave_copies(&self, vault: &dyn Vault) -> io::Result<()> {
        for copy in self.copies() {
            if !vault.holds(COPIES, copy.name())? {
                let sealed = copy.seal().map_err(io::Error::other)?;
                vault.put(COPIES, copy.name(), &sealed)?;
            }
        }
        Ok(())
    }

    fn secrets(&self) -> impl Iterator<Item = &Secret> {
        std::iter::once(&self.first).chain(&self.others)
    }
}

impl fmt::Debug for Keyring {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Keyring").finish_non_exhaustive()
    }
}

impl FromStr for Keyring {
    type Err = Malformed;

    fn from_str(text: &str) -> Result<Self, Malformed> {
        let (mut secrets, mut recoveries) = (Vec::new(), Vec::new());
        for (line, number) in text.lines().map(str::trim).zip(1..) {
            let malformed = Malformed::Line(number);
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(closing) = line.strip_prefix(RECOVERY) {
                recoveries.push(Closing::read(closing.trim_start()).ok_or(malformed)?);
            } else {
                secrets.push(Secret(hex::read(line).ok_or(malformed)?));
            }
        }
        let mut secrets = secrets.into_iter();
        Ok(Self {
            first: secrets.next().ok_or(Malformed::Empty)?,
            others: secrets.collect(),
            recoveries,
        })
    }
}

struct Secret(Zeroizing<[u8; SECRET]>);

/// What seals one file: nothing else is ever sealed with its key.
struct Once {
    key: LessSafeKey,
    commitment: [u8; COMMITMENT],
}

impl Secret {
    /// What tells this secret from others, and nothing of it: 32 digits.
    fn id(&self) -> Result<String, Unspecified> {
        let id = self.derive::<16>(&[], ID, "")?;
        Ok(hex::write(&*id).to_string())
    }

    /// `N` bytes for the use `of` at `place`.
    fn derive<const N: usize>(
        &self,
        salt: &[u8],
        of: &[u8],
        place: &str,
    ) -> Result<Zeroizing<[u8; N]>, Unspecified> {
        let mut out = Zeroizing::new([0; N]);
        Salt::new(HKDF_SHA512, salt)
            .extract(&*self.0)
            .expand(&[of, place.as_bytes()], Len(N))?
            .fill(&mut *out)?;
        Ok(out)
    }

    fn once(&self, salt: &[u8; SALT], place: &str) -> Result<Once, Unspecified> {
        let derived = self.derive::<{ SECRET + COMMITMENT }>(salt, FILE, place)?;
        let (key, commitment) = derived.split_first_chunk::<SECRET>().ok_or(Unspecified)?;
        Ok(Once {
            key: LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key)?),
            commitment: commitment.try_into().map_err(|_| Unspecified)?,
        })
    }

    /// What sealed a file at `place` with `salt`, if this secret did.
    fn committed(
        &self,
        salt: &[u8; SALT],
        commitment: &[u8; COMMITMENT],
        place: &str,
    ) -> Option<Once> {
        let once = self.once(salt, place).ok()?;
        verify_slices_are_equal(&once.commitment, commitment).ok()?;
        Some(once)
    }

    /// What seals the hashes at `place`.
    fn wrapping(&self, place: &str) -> Result<AesKek, Unspecified> {
        AesKek::new(&AES_256, &*self.derive::<SECRET>(&[], NAME, place)?)
    }

    fn hide(&self, place: &str, hash: &[u8; 32]) -> Result<Hidden, Unspecified> {
        let mut hidden = [0; 40];
        let _whole = self.wrapping(place)?.wrap(hash, &mut hidden)?;
        Ok(hidden)
    }

    fn find(&self, place: &str, hidden: &Hidden) -> Result<[u8; 32], Unspecified> {
        let mut hash = [0; 40];
        let hash = self.wrapping(place)?.unwrap(hidden, &mut hash)?;
        (&*hash).try_into().map_err(|_| Unspecified)
    }
}

/// The salt, the commitment and the ciphertext of a sealed file.
type Parts<'a> = (&'a [u8; SALT], &'a [u8; COMMITMENT], &'a [u8]);

fn parts(sealed: &[u8]) -> Result<Parts<'_>, Unopened> {
    let rest = sealed.strip_prefix(&HEAD).ok_or(Unopened::Unsealed)?;
    let (salt, rest) = rest.split_first_chunk().ok_or(Unopened::Changed)?;
    let (commitment, body) = rest.split_first_chunk().ok_or(Unopened::Changed)?;
    Ok((salt, commitment, body))
}

/// How many bytes to derive.
#[derive(Debug, Clone, Copy)]
struct Len(usize);

impl KeyType for Len {
    fn len(&self) -> usize {
        self.0
    }
}

/// The nonce of a key that seals one file.
fn only() -> Nonce {
    Nonce::assume_unique_for_key([0; 12])
}

#[cfg(test)]
mod tests {
    use oleaph_vault::{Directory, Vault as _};
    use proptest::prelude::*;

    use super::{COPIES, HEAD, Keyring, Malformed, new_key};
    use crate::{OVERHEAD, RecoveryKey, Unopened};

    #[test]
    fn copies_are_left_once() {
        let root = tempfile::tempdir().unwrap();
        let vault = Directory::new(root.path().to_owned());
        ring(&["01"]).leave_copies(&vault).unwrap();
        assert_eq!(vault.names(COPIES).unwrap(), [""; 0], "for no recovery key");

        let recovery = RecoveryKey::new().unwrap();
        let line = recovery.line().unwrap();
        let text = [&"01".repeat(32), line.as_str()].join("\n");
        let ring: Keyring = text.parse().unwrap();
        ring.leave_copies(&vault).unwrap();
        let names = vault.names(COPIES).unwrap();
        let [name] = &names[..] else {
            panic!("one secret, one recovery key: {names:?}");
        };
        let left = vault.get(COPIES, name).unwrap().unwrap();
        assert_eq!(*recovery.open(name, &left).unwrap(), "01".repeat(32));
        ring.leave_copies(&vault).unwrap();
        assert_eq!(vault.get(COPIES, name).unwrap().unwrap(), left, "as it was");
    }

    fn ring(secrets: &[&str]) -> Keyring {
        let lines: Vec<String> = secrets.iter().map(|digits| digits.repeat(32)).collect();
        lines.join("\n").parse().unwrap()
    }

    #[test]
    fn a_sealed_file_is_as_much_longer_as_said() {
        for len in [0, 1, 1000] {
            let sealed = ring(&["01"]).seal("here", &vec![0; len]).unwrap();
            assert_eq!(sealed.len(), len + OVERHEAD);
        }
    }

    #[test]
    fn a_ring_is_lines_of_hex() {
        let key = "0aF9".repeat(16);
        let read = |text: &str| text.parse::<Keyring>().map(|ring| ring.others.len());
        assert_eq!(read(&format!("# ours\n\n {key} \r\n")), Ok(0));
        assert_eq!(read(&format!("{key}\n{key}")), Ok(1));
        assert_eq!(read("\n# none\n"), Err(Malformed::Empty));
        for wrong in ["a".repeat(63), "a".repeat(65), "g".repeat(64)] {
            assert_eq!(read(&format!("\n{wrong}")), Err(Malformed::Line(2)));
            assert_eq!(read(&format!("{key}\n{wrong}")), Err(Malformed::Line(2)));
        }
        let recovery = RecoveryKey::new().unwrap().line().unwrap();
        let copies = |text: &str| text.parse::<Keyring>().map(|ring| ring.copies().count());
        assert_eq!(copies(&format!("{}\n{key}", *recovery)), Ok(1));
        assert_eq!(copies(&key), Ok(0));
        assert_eq!(copies(&recovery), Err(Malformed::Empty));
        let (cut, _) = recovery.split_at(recovery.len() - 2);
        assert_eq!(copies(&format!("{key}\n{cut}")), Err(Malformed::Line(2)));
        let known: Keyring = "a1".repeat(32).parse().unwrap();
        assert_eq!(*known.first.0, [0xa1; 32]);
        assert_eq!(format!("{known:?}"), "Keyring { .. }");
    }

    #[test]
    fn each_new_key_is_another() {
        let (one, other) = (new_key().unwrap(), new_key().unwrap());
        assert_ne!(*one, *other);
        let ring: Keyring = one.parse().unwrap();
        let sealed = ring.seal("a", b"it").unwrap();
        assert!(
            other
                .parse::<Keyring>()
                .unwrap()
                .open("a", &sealed)
                .is_err()
        );
    }

    #[test]
    fn only_a_secret_that_sealed_a_file_opens_it() {
        let (old, both, new) = (ring(&["01"]), ring(&["02", "01"]), ring(&["02"]));
        let sealed = old.seal("a/b", b"it").unwrap();
        assert_eq!(both.open("a/b", &sealed).unwrap(), b"it");
        assert_eq!(new.open("a/b", &sealed), Err(Unopened::Foreign));
        assert_eq!(old.open("a/c", &sealed), Err(Unopened::Foreign), "moved");
        let again = both.seal("a/b", b"it").unwrap();
        assert_eq!(new.open("a/b", &again).unwrap(), b"it", "the first seals");
        assert!(new.is_by_first("a/b", &again) && both.is_by_first("a/b", &again));
        assert!(!both.is_by_first("a/b", &sealed) && !new.is_by_first("a/c", &again));
        assert!(!new.is_by_first("a/b", b"it"));
        let twice = both.seal("a/b", b"it").unwrap();
        assert_ne!(again, twice, "no two alike");
    }

    #[test]
    fn a_hash_is_hidden_alike_each_time_and_apart_at_each_place() {
        let (old, both, new) = (ring(&["01"]), ring(&["02", "01"]), ring(&["02"]));
        let hash = [7; 32];
        let hidden = old.hide("held/1", &hash).unwrap();
        assert_eq!(old.hide("held/1", &hash).unwrap(), hidden);
        assert_ne!(old.hide("held/2", &hash).unwrap(), hidden);
        assert_eq!(both.find("held/1", &hidden), Some(hash));
        assert_eq!(both.find("held/2", &hidden), None);
        assert_eq!(new.find("held/1", &hidden), None);
        assert_eq!(both.hide("held/1", &hash), new.hide("held/1", &hash));
        assert_eq!(both.hidden_before("held/1", &hash).unwrap(), [hidden]);
        assert_eq!(new.hidden_before("held/1", &hash).unwrap(), [[0; 40]; 0]);
    }

    proptest! {
        #[test]
        fn what_was_sealed_opens_and_nothing_else_does(
            contents in proptest::collection::vec(any::<u8>(), 0..100),
            at in any::<prop::sample::Index>(),
            bit in 0_u8..8,
        ) {
            let ring = ring(&["01"]);
            let sealed = ring.seal("log/1", &contents).unwrap();
            prop_assert_eq!(sealed.len().checked_sub(contents.len()), Some(86));
            prop_assert_eq!(ring.open("log/1", &sealed), Ok(contents));
            let at = at.index(sealed.len());
            prop_assert!(ring.open("log/1", &sealed[..at]).is_err());
            let mut changed = sealed;
            changed[at] ^= 1 << bit;
            let wrong = match at {
                0..6 => Unopened::Unsealed,
                6..70 => Unopened::Foreign,
                _ => Unopened::Changed,
            };
            prop_assert_eq!(ring.open("log/1", &changed), Err(wrong));
        }
    }

    #[test]
    fn a_file_that_was_never_sealed_does_not_open() {
        let ring = ring(&["01"]);
        assert_eq!(ring.open("a", b"OLAR"), Err(Unopened::Unsealed));
        assert_eq!(ring.open("a", &HEAD), Err(Unopened::Changed));
    }

    /// Archives are kept for years: what opens them must not change unseen.
    #[test]
    fn a_file_sealed_before_opens() {
        let sealed = include_bytes!("../testdata/file.olse");
        let opened = ring(&["0a"]).open("log/1", sealed);
        assert_eq!(opened.unwrap(), b"what was written");
        let hidden = ring(&["0a"]).hide("held/1", &[7; 32]).unwrap();
        assert_eq!(
            *crate::hex::write(&hidden),
            "166077b85983735344b4e3e2ed0704cad596d880e54c99e12b7d05903c4dff519fe245731b261cb5"
        );
    }
}
