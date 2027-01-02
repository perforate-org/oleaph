//! Passwords that are good until they are taken off the list.
//!
//! A server is told of each only its digest, so whoever reads the list cannot
//! connect with it. SHA-256 is enough for one that [`Password::random`] made,
//! as nobody can try so many. One that a person thought of is soon found from
//! its digest, whatever that is: so there is a command that makes them, and
//! none that takes them.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::fmt;
use std::io;
use std::str::FromStr;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use oleaph_storage::Access;
use sha2::{Digest as _, Sha256};

/// How many bytes a digest has.
const DIGEST: usize = 32;

/// A password, which is not told when it is written for debugging.
#[derive(Clone, PartialEq, Eq)]
pub struct Password(Vec<u8>);

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Password")
    }
}

impl From<Vec<u8>> for Password {
    fn from(said: Vec<u8>) -> Self {
        Self(said)
    }
}

impl Password {
    /// One that nobody can guess, of letters, digits, `-` and `_`.
    ///
    /// # Errors
    ///
    /// When the system has no randomness to give.
    pub fn random() -> io::Result<Self> {
        let mut random = [0; 32];
        getrandom::fill(&mut random).map_err(io::Error::other)?;
        Ok(Self(URL_SAFE_NO_PAD.encode(random).into_bytes()))
    }

    /// Its text, if it is one.
    #[must_use]
    pub fn text(&self) -> Option<&str> {
        str::from_utf8(&self.0).ok()
    }

    /// What a server knows it by.
    #[must_use]
    pub fn digest(&self) -> Digest {
        Digest(Sha256::digest(&self.0).into())
    }
}

/// What a server keeps of a password: its SHA-256, written in hex.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Digest([u8; DIGEST]);

impl fmt::Display for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl Digest {
    /// The one that `text` is, as it is written.
    fn read(text: &str) -> Option<Self> {
        let (pairs, []) = text.as_bytes().as_chunks::<2>() else {
            return None;
        };
        let digit = |digit: u8| char::from(digit).to_digit(16);
        let bytes = pairs.iter().map(|[high, low]| {
            let byte = digit(*high)?.checked_mul(16)?.checked_add(digit(*low)?)?;
            u8::try_from(byte).ok()
        });
        let bytes: Option<Vec<u8>> = bytes.collect();
        Some(Self(bytes?.try_into().ok()?))
    }
}

/// The passwords that a server takes, each by its digest.
///
/// They are read from lines of `<name> <space> read|write <digest>`. One with
/// several lines opens several spaces. Blank lines and those that start with
/// `#` say nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Passwords(BTreeMap<Digest, Holder>);

/// Whoever holds a password.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Holder {
    /// What they are called, for those who look after the list.
    name: String,
    /// What they may do, by the name of the space.
    spaces: BTreeMap<String, Access>,
}

/// What a line lets its password do, as it `says`.
#[must_use]
pub fn access(says: &str) -> Option<Access> {
    match says {
        "read" => Some(Access::Read),
        "write" => Some(Access::Write),
        _ => None,
    }
}

/// Why the passwords cannot be read: what is wrong with which line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unreadable {
    /// The line is none that says who may do what.
    #[error("line {0} is not `<name> <space> read|write <digest>`")]
    Line(usize),
    /// The last word of the line is no digest.
    #[error("line {0} ends with no digest: 64 digits of hex, of the SHA-256 of a password")]
    Digest(usize),
    /// The line says again what its password opens, or of whom it is.
    #[error("line {0} says of a password what an earlier one says otherwise, or again")]
    Twice(usize),
}

impl FromStr for Passwords {
    type Err = Unreadable;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let mut passwords = Self::default();
        for (at, line) in (1_usize..).zip(text.lines()) {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut words = line.split_whitespace();
            let (Some(name), Some(space), Some(may), Some(digest), None) = (
                words.next(),
                words.next(),
                words.next(),
                words.next(),
                words.next(),
            ) else {
                return Err(Unreadable::Line(at));
            };
            let access = access(may).ok_or(Unreadable::Line(at))?;
            let digest = Digest::read(digest).ok_or(Unreadable::Digest(at))?;
            let added = passwords.add((name, space), access, digest);
            added.ok_or(Unreadable::Twice(at))?;
        }
        Ok(passwords)
    }
}

impl Passwords {
    /// The one password of a program, which reads and changes `space`.
    #[must_use]
    pub fn of_program(password: &Password, space: &str) -> Self {
        let holder = Holder {
            name: "program".to_owned(),
            spaces: BTreeMap::from([(space.to_owned(), Access::Write)]),
        };
        Self(BTreeMap::from([(password.digest(), holder)]))
    }

    /// Lets whoever gives the password of `digest`, called `name`, have
    /// `access` to `space`: `None` when it is another's, or opens that already.
    fn add(&mut self, (name, space): (&str, &str), access: Access, digest: Digest) -> Option<()> {
        let holder = self.0.entry(digest).or_insert_with(|| Holder {
            name: name.to_owned(),
            spaces: BTreeMap::new(),
        });
        match holder.spaces.entry(space.to_owned()) {
            Entry::Vacant(opened) if holder.name == name => {
                let _access = opened.insert(access);
                Some(())
            }
            Entry::Vacant(_) | Entry::Occupied(_) => None,
        }
    }

    /// Whether the password of `digest` is one of them.
    #[must_use]
    pub fn has(&self, digest: &Digest) -> bool {
        self.0.contains_key(digest)
    }

    /// Whether the password of `digest` is one of them, of `name`.
    #[must_use]
    pub fn is_of(&self, digest: &Digest, name: &str) -> bool {
        self.0.get(digest).is_some_and(|holder| holder.name == name)
    }

    /// What whoever gave the password of `digest` may do in `space` now, if
    /// anything.
    #[must_use]
    pub fn access(&self, digest: &Digest, space: &str) -> Option<Access> {
        self.0.get(digest)?.spaces.get(space).copied()
    }
}

#[cfg(test)]
mod tests {
    use oleaph_storage::Access;

    use super::{Password, Passwords, Unreadable};

    fn password(text: &str) -> Password {
        Password::from(text.as_bytes().to_vec())
    }

    #[test]
    fn a_digest_is_what_others_say_it_is() {
        // As `printf abc | sha256sum` writes it.
        let known = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(password("abc").digest().to_string(), known);
    }

    //= docs/redis.md#say-who-may-connect
    //# The file holds no password
    #[test]
    fn each_opens_the_spaces_of_its_lines_and_no_other() {
        let [one, other] = ["one", "other"].map(|text| password(text).digest());
        let upper = other.to_string().to_uppercase();
        let text = format!(
            "# who may what\n\n shop default write {one}\nshop notes read {one} \nreport notes read {upper}\n"
        );
        let passwords: Passwords = text.parse().unwrap();
        for (digest, space, access) in [
            (one, "default", Some(Access::Write)),
            (one, "notes", Some(Access::Read)),
            (one, "games", None),
            (other, "default", None),
            (other, "notes", Some(Access::Read)),
            (password("none").digest(), "notes", None),
        ] {
            assert_eq!(passwords.access(&digest, space), access, "{space}");
        }
        assert!(passwords.has(&one) && !passwords.has(&password("none").digest()));
        assert!(passwords.is_of(&one, "shop") && !passwords.is_of(&one, "report"));
        assert!(!format!("{passwords:?}{:?}", password("one")).contains("\"one\""));
    }

    #[test]
    fn what_is_wrong_is_told_by_its_line() {
        let digest = password("one").digest();
        let read = |text: String| text.parse::<Passwords>().unwrap_err();
        for short in ["shop", "shop default write", "shop default own"] {
            assert_eq!(read(format!("#\n{short}")), Unreadable::Line(2), "{short}");
        }
        for long in [
            format!("shop default write {digest} more"),
            format!("shop default own {digest}"),
        ] {
            assert_eq!(read(long), Unreadable::Line(1));
        }
        for wrong in [
            "secret".to_owned(),
            format!("{digest}0"),
            format!("{digest}00"),
            digest.to_string().replace(char::is_numeric, "g"),
        ] {
            let refused = read(format!("shop default write {wrong}"));
            assert_eq!(refused, Unreadable::Digest(1), "{wrong}");
        }
        for again in ["shop default read", "report notes read"] {
            let text = format!("shop default write {digest}\n{again} {digest}");
            assert_eq!(read(text), Unreadable::Twice(2), "{again}");
        }
    }

    #[test]
    fn those_made_are_long_and_never_the_same() {
        let [one, other] = [(); 2].map(|()| Password::random().unwrap());
        assert_ne!(one, other);
        let text = one.text().unwrap();
        // 32 bytes, 6 bits a letter.
        assert_eq!(text.len(), 43);
        let is_plain = |letter: char| letter.is_ascii_alphanumeric() || "-_".contains(letter);
        assert!(text.chars().all(is_plain), "it needs no quotes in a URL");
        assert_eq!(Password::from(vec![0xff]).text(), None);
    }
}
