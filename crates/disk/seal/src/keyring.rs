//! The secrets, and what they seal.

use std::fmt::{self, Write as _};
use std::str::FromStr;

use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use aws_lc_rs::constant_time::verify_slices_are_equal;
use aws_lc_rs::error::Unspecified;
use aws_lc_rs::hkdf::{HKDF_SHA512, KeyType, Salt};
use aws_lc_rs::key_wrap::{AES_256, AesKek, KeyWrap as _};
use aws_lc_rs::rand;
use zeroize::Zeroizing;

/// What every sealed file starts with: `OLSE`, version 1.
const HEAD: [u8; 6] = *b"OLSE\x01\x00";

/// What each derivation is for. Never changed: doing so changes the keys.
const FILE: &[u8] = b"oleaph 2026-12 sealed file";
const NAME: &[u8] = b"oleaph 2026-12 sealed name";

const SECRET: usize = 32;
const SALT: usize = 32;
const COMMITMENT: usize = 32;

/// A hash, sealed.
pub type Hidden = [u8; 40];

/// The secrets that files are sealed with. The first seals; each opens.
///
/// As text, each is a line of 64 hex digits, and empty lines and those that
/// start with `#` say nothing. To change the secret, add one at the end
/// everywhere, then move it to the front, then drop the old one once
/// nothing it sealed is left.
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
}

/// The system gave no randomness, or the contents are too long.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("could not be sealed")]
#[non_exhaustive]
pub struct Unsealable;

/// Why a file does not open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unopened {
    /// It does not start as a sealed file does.
    #[error("not a sealed file")]
    Unsealed,
    /// No secret of the ring sealed it at this place.
    #[error("sealed with another key, or for another place")]
    Foreign,
    /// It is not as it was sealed.
    #[error("changed since it was sealed")]
    Changed,
}

/// Why a text is not a keyring. It shows nothing of the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Malformed {
    /// It has no key.
    #[error("no key")]
    Empty,
    /// A line, counted from 1, is no key.
    #[error("line {0} is not 64 hex digits")]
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
    // Room for all of it: a string that grows leaves copies behind.
    let mut line = Zeroizing::new(String::with_capacity(SECRET * 2));
    for byte in secret.iter() {
        write!(line, "{byte:02x}").map_err(|_| Unsealable)?;
    }
    Ok(line)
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
        let lines = text.lines().map(str::trim).zip(1..);
        let mut secrets = lines
            .filter(|(line, _)| !line.is_empty() && !line.starts_with('#'))
            .map(|(line, number)| Secret::read(line).ok_or(Malformed::Line(number)));
        Ok(Self {
            first: secrets.next().ok_or(Malformed::Empty)??,
            others: secrets.collect::<Result<_, _>>()?,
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
    /// The secret that the hex digits of `line` write.
    fn read(line: &str) -> Option<Self> {
        let mut digits = line.chars().map(|digit| digit.to_digit(16));
        let mut bytes = Zeroizing::new([0; SECRET]);
        for byte in bytes.iter_mut() {
            let (high, low) = (digits.next()??, digits.next()??);
            *byte = u8::try_from(high << 4 | low).ok()?;
        }
        digits.next().is_none().then_some(Self(bytes))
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
    use proptest::prelude::*;

    use super::{HEAD, Keyring, Malformed, Unopened, new_key};

    fn ring(secrets: &[&str]) -> Keyring {
        let lines: Vec<String> = secrets.iter().map(|digits| digits.repeat(32)).collect();
        lines.join("\n").parse().unwrap()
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
}
