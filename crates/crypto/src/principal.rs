//! Principals: who signs a request, in the form the Internet Computer
//! gives them, so that an identity made for it names the same caller here.
//!
//! A principal is up to 29 bytes. One that a key authenticates is the
//! SHA-224 hash of the key's DER `SubjectPublicKeyInfo`, then the byte
//! `0x02`: whoever holds the key, and only they, speak for it. One that a
//! program's user goes by, whom the program signs in itself, ends in `0x03`,
//! and no key speaks for it. The text
//! form is the CRC-32 (IEEE) of the bytes, big-endian, then the bytes, in
//! lowercase base32 (RFC 4648) without padding, in groups of five joined
//! by `-`: `aaaaa-aa` is the empty principal, `2vxsx-fae` the anonymous
//! one.

use std::fmt;
use std::str::FromStr;

use data_encoding::BASE32_NOPAD;
use sha2::{Digest as _, Sha224};

use crate::VerifyingKey;

/// The most bytes a principal holds.
const MAX_LEN: usize = 29;

/// The last byte of a principal a key authenticates.
const SELF_AUTHENTICATING: u8 = 0x02;

/// The last byte of a principal that another gave a name.
const DERIVED: u8 = 0x03;

/// Under whom the users of programs get their principals, after its length, as
/// the Internet Computer derives them from the principal of whoever names them.
/// Nobody goes by this one, so nobody else gives the same out.
const PROGRAMS: &[u8] = b"\x0eoleaph program";

/// Under whom the people whom an app signs in get their principals, as
/// [`PROGRAMS`] is for the users of programs.
const ISSUERS: &[u8] = b"\x0doleaph issuer";

/// How many characters a group of the text form holds.
const GROUP: usize = 5;

/// Who signs a request: up to 29 bytes, in the form of the Internet
/// Computer's principals.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Principal {
    len: u8,
    bytes: [u8; MAX_LEN],
}

impl Principal {
    /// The principal that `key` authenticates.
    #[must_use]
    pub fn of(key: &VerifyingKey) -> Self {
        Self::self_authenticating(&key.to_spki())
    }

    /// The principal that the key with DER `SubjectPublicKeyInfo` `der`
    /// authenticates, whatever its algorithm, such as a canister
    /// signature key's.
    #[must_use]
    pub fn self_authenticating(der: &[u8]) -> Self {
        Self::hashed(Sha224::digest(der).into(), SELF_AUTHENTICATING)
    }

    /// The principal of the user whom a program that signs its users in itself
    /// knows as `id`: the same for the same `id`. No key authenticates it, so
    /// nobody can sign as that user.
    #[must_use]
    pub fn of_user(id: &str) -> Self {
        let hash = Sha224::new()
            .chain_update(PROGRAMS)
            .chain_update(id)
            .finalize();
        Self::hashed(hash.into(), DERIVED)
    }

    /// The principal of the person whom the app that `issuer` names, which signs
    /// people in, gave the number `person`. No key authenticates it: the app's
    /// [`Word`](crate::Word) says which one speaks for it, and no other app's.
    #[must_use]
    pub fn of_person(issuer: &[u8], person: &[u8; 32]) -> Self {
        // The number is as long as any other, so where the name ends is plain.
        let hash = Sha224::new()
            .chain_update(ISSUERS)
            .chain_update(issuer)
            .chain_update(person)
            .finalize();
        Self::hashed(hash.into(), DERIVED)
    }

    /// `hash`, then `kind`, which says of what it is one.
    fn hashed(hash: [u8; MAX_LEN - 1], kind: u8) -> Self {
        let mut bytes = [kind; MAX_LEN];
        for (byte, hashed) in bytes.iter_mut().zip(hash) {
            *byte = hashed;
        }
        Self { len: 29, bytes }
    }

    /// The principal of `bytes`, or `None` when they are more than 29.
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let len = u8::try_from(bytes.len())
            .ok()
            .filter(|len| usize::from(*len) <= MAX_LEN)?;
        let mut held = [0; MAX_LEN];
        held.get_mut(..bytes.len())?.copy_from_slice(bytes);
        Some(Self { len, bytes: held })
    }

    /// Its bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        self.bytes.get(..usize::from(self.len)).unwrap_or_default()
    }

    /// Whether `key` authenticates it.
    #[must_use]
    pub fn is_of(&self, key: &VerifyingKey) -> bool {
        *self == Self::of(key)
    }
}

impl fmt::Debug for Principal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Principal({self})")
    }
}

impl fmt::Display for Principal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let checked = [&crc32(self.as_bytes()).to_be_bytes(), self.as_bytes()].concat();
        let text = BASE32_NOPAD.encode(&checked).to_ascii_lowercase();
        for (index, group) in text.as_bytes().chunks(GROUP).enumerate() {
            if index > 0 {
                f.write_str("-")?;
            }
            f.write_str(std::str::from_utf8(group).map_err(|_| fmt::Error)?)?;
        }
        Ok(())
    }
}

/// Why text is not a principal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum InvalidPrincipal {
    /// A character outside the base32 alphabet, or groups not of five.
    #[error("not the text form of a principal")]
    Text,
    /// More than 29 bytes, or too few for the checksum.
    #[error("a principal is up to 29 bytes after a 4-byte checksum")]
    Length,
    /// A checksum that does not match the bytes.
    #[error("the checksum does not match")]
    Checksum,
}

impl FromStr for Principal {
    type Err = InvalidPrincipal;

    /// Reads the text form that `Display` writes, and only that: lowercase,
    /// grouped as it groups.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let groups: Vec<&str> = text.split('-').collect();
        let (last, full) = groups.split_last().ok_or(InvalidPrincipal::Text)?;
        if full.iter().any(|group| group.len() != GROUP) || last.is_empty() || last.len() > GROUP {
            return Err(InvalidPrincipal::Text);
        }
        let symbols = groups.concat().to_ascii_uppercase();
        let checked = BASE32_NOPAD.decode(symbols.as_bytes());
        let checked = checked.map_err(|_| InvalidPrincipal::Text)?;
        let (checksum, bytes) = checked
            .split_first_chunk::<4>()
            .ok_or(InvalidPrincipal::Length)?;
        let principal = Self::from_bytes(bytes).ok_or(InvalidPrincipal::Length)?;
        if u32::from_be_bytes(*checksum) != crc32(bytes) {
            return Err(InvalidPrincipal::Checksum);
        }
        if principal.to_string() != text {
            return Err(InvalidPrincipal::Text);
        }
        Ok(principal)
    }
}

/// The CRC-32 of `bytes`, as zlib and Ethernet compute it.
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{InvalidPrincipal, Principal, crc32};
    use crate::{Algorithm, SigningKey};

    #[test]
    fn well_known_principals_read_as_the_internet_computer_writes_them() {
        let cases: [(&[u8], &str); 3] = [
            (&[], "aaaaa-aa"),
            (&[0x04], "2vxsx-fae"),
            (
                &[0, 0, 0, 0, 0, 0, 0, 2, 1, 1],
                "ryjl3-tyaaa-aaaaa-aaaba-cai",
            ),
        ];
        for (bytes, text) in cases {
            let principal = Principal::from_bytes(bytes).unwrap();
            assert_eq!(principal.to_string(), text, "{bytes:?}");
            assert_eq!(text.parse(), Ok(principal), "{text}");
        }
    }

    #[test]
    fn a_key_authenticates_its_own_principal() {
        let key = SigningKey::from_seed(Algorithm::Ed25519, [7; 32]).verifying_key();
        let other = SigningKey::from_seed(Algorithm::Ed25519, [8; 32]).verifying_key();
        let principal = Principal::of(&key);
        assert_eq!(principal.as_bytes().len(), 29, "29 bytes");
        assert_eq!(
            principal.as_bytes().last(),
            Some(&0x02),
            "self-authenticating"
        );
        assert!(principal.is_of(&key), "its key");
        assert!(!principal.is_of(&other), "not another's");
    }

    #[test]
    fn a_program_s_user_has_a_principal_that_no_key_authenticates() {
        let principal = Principal::of_user("user-1234");
        assert_eq!(
            principal.to_string(),
            "g6dxd-xrwf2-voa63-io3oc-ib5o6-s5wog-tbcvp-rbthi-k5yxi-xltmm-wqg",
            "it stays what it is: rows name their owners by it"
        );
        assert_eq!(principal.as_bytes().len(), 29, "29 bytes");
        assert_eq!(principal.as_bytes().last(), Some(&0x03), "derived");
        assert_ne!(principal, Principal::of_user("user-1235"), "another's");
    }

    #[test]
    fn only_the_text_form_reads() {
        let cases = [
            ("aaaaa-ab", InvalidPrincipal::Text),
            ("AAAAA-AA", InvalidPrincipal::Text),
            ("aaaa-aaa", InvalidPrincipal::Text),
            ("aaaaaaa", InvalidPrincipal::Text),
            ("aaaaa", InvalidPrincipal::Length),
            ("", InvalidPrincipal::Text),
            ("2vxsx-faa", InvalidPrincipal::Checksum),
        ];
        for (text, error) in cases {
            assert_eq!(text.parse::<Principal>(), Err(error), "{text}");
        }
        assert_eq!(Principal::from_bytes(&[0; 30]), None, "30 bytes");
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926, "the check value");
        let principal = Principal::from_bytes(&[0x04]).unwrap();
        assert_eq!(format!("{principal:?}"), "Principal(2vxsx-fae)", "debug");
    }

    proptest! {
        #[test]
        fn principals_round_trip(bytes in proptest::collection::vec(any::<u8>(), 0..=29)) {
            let principal = Principal::from_bytes(&bytes).unwrap();
            prop_assert_eq!(principal.as_bytes(), bytes.as_slice());
            prop_assert_eq!(principal.to_string().parse(), Ok(principal));
        }

        #[test]
        fn reading_never_panics(text in "[a-z2-7-]{0,64}") {
            let _read = text.parse::<Principal>();
        }
    }
}
