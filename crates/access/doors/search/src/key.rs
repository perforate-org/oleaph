//! Keys: what whoever asks shows to say what they may.

mod limits;

use std::fmt;
use std::str::FromStr;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, KeyInit as _, Mac as _};
use sha2::{Digest as _, Sha256};

pub(crate) use limits::{Limits, Names};

/// What a key's text begins with, by which it is known for one wherever it
/// was left.
const MARK: &str = "ols_";

/// What a secret's hash is taken after, so that it names nothing else.
const CONTEXT: &[u8] = b"oleaph 2026-12 search key\0";

/// The most times a key is narrowed.
const MOST_NARROWINGS: usize = 8;

/// What a key is called: 16 lowercase hexadecimal digits.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyId(String);

/// The hash of a key's secret, which tells whether a key is that one.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Lock([u8; 32]);

/// A key: 32 random bytes and an id. The server keeps only a hash of the
/// bytes, so nobody who reads its disk can ask with the key.
///
/// Who holds a key can make narrower ones of it without asking the server:
/// for searches alone, of fewer indexes, of the documents a filter holds of,
/// until some moment. A narrowed key is the id, the limits as JSON, and
/// the HMAC of them by the lock; it can be narrowed again in the same way, by
/// what it ends with. So a page can search with a key that is made for the
/// one who reads it, and that is worth nothing for more.
///
/// ```text
/// key      = "ols_" id "." base64url(secret)
/// narrowed = "ols_" id 1*("." base64url(limits)) "." base64url(tag)
///
/// lock  = SHA-256("oleaph 2026-12 search key" 0x00 secret)
/// tag_0 = lock
/// tag_n = HMAC-SHA-256(key = tag_(n-1), message = base64url(limits_n))
/// ```
///
/// The base64 is not padded. Whoever reads the server's disk could make a
/// narrowed key, but not one that writes.
#[derive(Clone, PartialEq, Eq)]
pub struct Key {
    id: KeyId,
    secret: [u8; 32],
}

/// Text that is no [`Key`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error("a key is ols_, 16 hexadecimal digits, a period and 32 bytes in unpadded base64url")]
pub struct BadKey;

impl KeyId {
    /// The id as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for KeyId {
    type Err = BadKey;

    fn from_str(text: &str) -> Result<Self, BadKey> {
        let is_digit = |byte: u8| matches!(byte, b'0'..=b'9' | b'a'..=b'f');
        if text.len() == 16 && text.bytes().all(is_digit) {
            Ok(Self(text.to_owned()))
        } else {
            Err(BadKey)
        }
    }
}

impl fmt::Display for KeyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Key {
    /// A new key, that nobody can guess.
    ///
    /// # Errors
    ///
    /// When the system has no randomness.
    pub fn random() -> std::io::Result<Self> {
        let mut random = ([0; 8], [0; 32]);
        for bytes in [random.0.as_mut_slice(), random.1.as_mut_slice()] {
            getrandom::fill(bytes).map_err(std::io::Error::other)?;
        }
        Ok(Self::of(random))
    }

    /// The key whose id and secret are these bytes.
    pub(crate) fn of((id, secret): ([u8; 8], [u8; 32])) -> Self {
        let id = KeyId(format!("{:016x}", u64::from_be_bytes(id)));
        Self { id, secret }
    }

    /// What it is called.
    #[must_use]
    pub const fn id(&self) -> &KeyId {
        &self.id
    }

    pub(crate) fn lock(&self) -> Lock {
        let hashed = Sha256::new()
            .chain_update(CONTEXT)
            .chain_update(self.secret);
        Lock(hashed.finalize().into())
    }
}

/// The key itself: whoever reads it may what it may.
impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let secret = URL_SAFE_NO_PAD.encode(self.secret);
        write!(f, "{MARK}{}.{secret}", self.id)
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Key")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl FromStr for Key {
    type Err = BadKey;

    fn from_str(text: &str) -> Result<Self, BadKey> {
        let (id, secret) = marked(text).ok_or(BadKey)?;
        let id = id.parse()?;
        let secret = bytes_of(secret).ok_or(BadKey)?;
        Ok(Self { id, secret })
    }
}

/// The id of a key's text and what stands after it.
fn marked(text: &str) -> Option<(&str, &str)> {
    text.strip_prefix(MARK)?.split_once('.')
}

fn bytes_of(text: &str) -> Option<[u8; 32]> {
    URL_SAFE_NO_PAD.decode(text).ok()?.try_into().ok()
}

impl Lock {
    /// It as text, to keep.
    pub(crate) fn as_text(self) -> String {
        URL_SAFE_NO_PAD.encode(self.0)
    }

    /// The lock that `text` holds.
    pub(crate) fn read(text: &str) -> Option<Self> {
        bytes_of(text).map(Self)
    }
}

/// Not what it is: narrowed keys are made by it.
impl fmt::Debug for Lock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Lock(..)")
    }
}

/// A key that a request shows, before it is known for one.
#[derive(Debug)]
pub(crate) struct Shown<'a> {
    id: KeyId,
    /// The limits it was narrowed by, in order; none for a whole key.
    narrowed: Vec<&'a str>,
    /// The secret of a whole key, or the tag of a narrowed one.
    proof: [u8; 32],
}

impl<'a> Shown<'a> {
    /// The key that `text` may be.
    pub(crate) fn read(text: &'a str) -> Option<Self> {
        let (id, rest) = marked(text)?;
        let (narrowed, proof) = match rest.rsplit_once('.') {
            Some((narrowed, proof)) => (narrowed.split('.').collect(), proof),
            None => (Vec::new(), rest),
        };
        if narrowed.len() > MOST_NARROWINGS {
            return None;
        }
        Some(Self {
            id: id.parse().ok()?,
            narrowed,
            proof: bytes_of(proof)?,
        })
    }

    pub(crate) const fn id(&self) -> &KeyId {
        &self.id
    }

    /// The limits it was narrowed by, if it is the key of `lock` or made of
    /// it.
    pub(crate) fn opens(self, lock: Lock) -> Option<Vec<Limits>> {
        let Some((last, before)) = self.narrowed.split_last() else {
            let Self { id, proof, .. } = self;
            let key = Key { id, secret: proof };
            // Whoever does not know the secret cannot choose its hash, so how
            // long it takes to tell them apart is no help.
            return (key.lock() == lock).then(Vec::new);
        };
        let mut by = lock.0;
        for limits in before {
            by = tagging(by, limits)?.finalize().into_bytes().into();
        }
        tagging(by, last)?.verify_slice(&self.proof).ok()?;
        self.narrowed.into_iter().map(Limits::read).collect()
    }
}

/// The HMAC of `limits` by `by`, to end or to verify.
fn tagging(by: [u8; 32], limits: &str) -> Option<Hmac<Sha256>> {
    let mac = Hmac::<Sha256>::new_from_slice(&by).ok()?;
    Some(mac.chain_update(limits.as_bytes()))
}

#[cfg(test)]
pub(crate) mod tests {
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use hmac::Mac as _;

    use super::{BadKey, Key, KeyId, Lock, MOST_NARROWINGS, Shown, marked, tagging};

    /// `key`, narrowed by `limits`, as its holder does it.
    pub(crate) fn narrowed(key: &str, limits: &str) -> String {
        let (rest, proof) = key.rsplit_once('.').unwrap();
        let by = key.parse::<Key>().map_or_else(
            |_| URL_SAFE_NO_PAD.decode(proof).unwrap().try_into().unwrap(),
            |key| key.lock().0,
        );
        let limits = URL_SAFE_NO_PAD.encode(limits);
        let tag = tagging(by, &limits).unwrap().finalize().into_bytes();
        format!("{rest}.{limits}.{}", URL_SAFE_NO_PAD.encode(tag))
    }

    fn key() -> Key {
        Key::of(([0, 1, 2, 3, 4, 5, 6, 0xff], [7; 32]))
    }

    #[test]
    fn a_key_is_read_as_it_is_written() {
        let text = "ols_00010203040506ff.BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc";
        assert_eq!(key().to_string(), text);
        assert_eq!(text.parse(), Ok(key()));
        assert_eq!(key().id().as_str(), "00010203040506ff");
        let named = r#"Key { id: KeyId("00010203040506ff"), .. }"#;
        assert_eq!(format!("{:?}", key()), named, "it is a secret");
        for bad in [
            "",
            text.strip_prefix('o').unwrap(),
            text.strip_suffix('c').unwrap(),
            &format!("{text}="),
            &text.replace("ff", "FF"),
            &text.replace("ff", "f"),
            &text.replace('.', ""),
        ] {
            assert_eq!(bad.parse::<Key>(), Err(BadKey), "{bad}");
        }
        assert_eq!("00010203040506fg".parse::<KeyId>(), Err(BadKey));
    }

    #[test]
    fn a_lock_is_kept_as_text() {
        let lock = key().lock();
        assert_eq!(Lock::read(&lock.as_text()), Some(lock));
        // As a client in another language has to make it.
        assert_eq!(
            lock.as_text(),
            "1NnIyz5i3i3E7GuYJGLC2fMY8igCBb6Pwfq-X6CtUcc"
        );
        assert_eq!(Lock::read("short"), None);
        assert_eq!(format!("{lock:?}"), "Lock(..)");
    }

    #[test]
    fn a_whole_key_opens_its_lock_alone() {
        let text = key().to_string();
        let shown = |of: &str, lock| Shown::read(of).unwrap().opens(lock);
        assert_eq!(
            shown(&text, key().lock()).map(|limits| limits.len()),
            Some(0)
        );
        let other = Key::of(([0; 8], [8; 32]));
        assert!(shown(&text, other.lock()).is_none());
        // The lock itself is no secret of its own.
        let forged = Key {
            secret: key().lock().0,
            ..key()
        };
        assert!(shown(&forged.to_string(), key().lock()).is_none());
    }

    #[test]
    fn a_narrowed_key_opens_as_far_as_it_was_narrowed() {
        let once = narrowed(&key().to_string(), r#"{"filter": "a = 1"}"#);
        // As a client in another language has to make it.
        assert_eq!(
            once,
            "ols_00010203040506ff.eyJmaWx0ZXIiOiAiYSA9IDEifQ.nHM2qG8ucU73thhEk6HfwUhKYWLPX8_rg1pxVr4oMu0"
        );
        let twice = narrowed(&once, r#"{"filter": "b = 2"}"#);
        let opened = |text: &str| Some(Shown::read(text)?.opens(key().lock())?.len());
        assert_eq!((opened(&once), opened(&twice)), (Some(1), Some(2)));

        let (_, rest) = marked(&twice).unwrap();
        let [first, second, tag] = rest.split('.').collect::<Vec<_>>()[..] else {
            panic!("two limits and a tag: {rest}");
        };
        for forged in [
            format!("{first}.{tag}"),
            format!("{second}.{tag}"),
            format!("{second}.{first}.{tag}"),
            tag.to_owned(),
        ] {
            let forged = format!("ols_{}.{forged}", key().id());
            assert_eq!(opened(&forged), None, "{forged}");
        }
        let unknown = narrowed(&key().to_string(), r#"{"until": 1}"#);
        assert_eq!(opened(&unknown), None, "a limit it does not know");
    }

    #[test]
    fn a_key_is_narrowed_so_often_and_no_more() {
        let mut text = key().to_string();
        for _ in 0..MOST_NARROWINGS {
            text = narrowed(&text, "{}");
        }
        assert!(Shown::read(&text).is_some());
        assert!(Shown::read(&narrowed(&text, "{}")).is_none());
    }
}
