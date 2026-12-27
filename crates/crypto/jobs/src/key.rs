//! The keys a service signs with.

use aws_lc_rs::signature::{RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;

/// The public key a service signs tokens with, and what it calls it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ServiceKey {
    /// What the service calls it.
    id: String,
    /// The modulus, big-endian and without zeros before it.
    modulus: Vec<u8>,
}

/// The list is none of keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum InvalidKeys {
    /// It is no list of keys at all.
    #[error("not a list of keys")]
    NoList,
    /// Two keys have one name.
    #[error("a list with two keys of one name")]
    Twice,
}

/// How long a key's name may be.
const LONGEST_NAME: usize = 128;
/// How long the modulus may be, in bytes: 2048 to 4096 bits.
const MODULI: std::ops::RangeInclusive<usize> = 256..=512;
/// The exponent all of them have, 65537.
const EXPONENT: [u8; 3] = [1, 0, 1];

/// A list of keys (RFC 7517), of which what else it says is not read.
#[derive(Deserialize)]
struct Listed {
    /// The keys, each read by itself: a service may list some of a kind not
    /// known here.
    keys: Vec<serde_json::Value>,
}

/// An entry of the list.
#[derive(Deserialize)]
struct Entry {
    kty: String,
    kid: String,
    alg: Option<String>,
    #[serde(rename = "use")]
    purpose: Option<String>,
    n: String,
    e: String,
}

impl ServiceKey {
    /// Reads the list of keys a service serves. Those for something else than
    /// signing with RS256 are left out.
    ///
    /// # Errors
    ///
    /// When it is no such list, or gives two keys one name.
    pub fn read_list(json: &[u8]) -> Result<Vec<Self>, InvalidKeys> {
        let listed: Listed = serde_json::from_slice(json).map_err(|_no| InvalidKeys::NoList)?;
        let mut keys: Vec<Self> = Vec::new();
        for key in listed.keys.into_iter().filter_map(Self::of_entry) {
            if keys.iter().any(|other| other.id == key.id) {
                return Err(InvalidKeys::Twice);
            }
            keys.push(key);
        }
        Ok(keys)
    }

    /// The key of an entry, if it signs with RS256.
    fn of_entry(entry: serde_json::Value) -> Option<Self> {
        let entry: Entry = serde_json::from_value(entry).ok()?;
        let signs = entry.kty == "RSA"
            && entry.alg.is_none_or(|alg| alg == "RS256")
            && entry.purpose.is_none_or(|purpose| purpose == "sig")
            && URL_SAFE_NO_PAD.decode(&entry.e).ok()? == EXPONENT;
        signs
            .then(|| URL_SAFE_NO_PAD.decode(&entry.n).ok())
            .flatten()
            .and_then(|modulus| Self::new(entry.kid, modulus))
    }

    /// The key called `id` with this modulus, big-endian, and the exponent
    /// 65537, unless it is of a size not taken or has zeros before it.
    #[must_use]
    pub fn new(id: String, modulus: Vec<u8>) -> Option<Self> {
        let fits = MODULI.contains(&modulus.len())
            // The highest byte is full: a key of 2041 bits is not one of 2048.
            && modulus.first().is_some_and(|high| high.leading_zeros() == 0)
            && !id.is_empty()
            && id.len() <= LONGEST_NAME;
        fits.then_some(Self { id, modulus })
    }

    /// What the service calls it, as a token's header does.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Its modulus, big-endian. The exponent is 65537.
    #[must_use]
    pub fn modulus(&self) -> &[u8] {
        &self.modulus
    }

    /// Whether it signed `message`.
    pub(crate) fn signed(&self, message: &[u8], signature: &[u8]) -> bool {
        RsaPublicKeyComponents {
            n: self.modulus.as_slice(),
            e: EXPONENT.as_slice(),
        }
        .verify(&RSA_PKCS1_2048_8192_SHA256, message, signature)
        .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A modulus of so many bytes.
    fn modulus(bytes: usize) -> Vec<u8> {
        vec![0x80; bytes]
    }

    fn entry(id: &str, more: &str) -> String {
        let n = URL_SAFE_NO_PAD.encode(modulus(256));
        format!(r#"{{"kid":"{id}","n":"{n}",{more}}}"#)
    }

    fn list(entries: &[String]) -> Result<Vec<ServiceKey>, InvalidKeys> {
        ServiceKey::read_list(format!(r#"{{"keys":[{}]}}"#, entries.join(",")).as_bytes())
    }

    const GOOD: &str = r#""kty":"RSA","alg":"RS256","use":"sig","e":"AQAB""#;

    #[test]
    fn keys_for_other_things_are_left_out() {
        let keys = list(&[
            entry("a", GOOD),
            entry("plain", r#""kty":"RSA","e":"AQAB""#),
            entry("curve", r#""kty":"EC","e":"AQAB""#),
            entry("pss", r#""kty":"RSA","alg":"PS256","e":"AQAB""#),
            entry("sealing", r#""kty":"RSA","use":"enc","e":"AQAB""#),
            entry("three", r#""kty":"RSA","e":"Aw""#),
            r#"{"kty":"OKP"}"#.to_owned(),
        ])
        .unwrap();
        let ids: Vec<&str> = keys.iter().map(ServiceKey::id).collect();
        assert_eq!(ids, ["a", "plain"]);
        assert_eq!(keys.first().unwrap().modulus(), modulus(256));
    }

    #[test]
    fn a_list_names_each_key_once() {
        assert_eq!(
            list(&[entry("a", GOOD), entry("a", GOOD)]),
            Err(InvalidKeys::Twice)
        );
        for none in ["", "[]", "{}", r#"{"keys":{}}"#] {
            assert_eq!(
                ServiceKey::read_list(none.as_bytes()),
                Err(InvalidKeys::NoList),
                "{none}"
            );
        }
    }

    #[test]
    fn a_key_is_of_a_size_and_a_name_that_is_taken() {
        let taken = |bytes: Vec<u8>, id: &str| ServiceKey::new(id.to_owned(), bytes).is_some();
        for (bytes, fits) in [(255, false), (256, true), (512, true), (513, false)] {
            assert_eq!(taken(modulus(bytes), "a"), fits, "{bytes} bytes");
        }
        let mut short = modulus(256);
        *short.first_mut().unwrap() = 0x7f;
        assert!(!taken(short, "a"), "a bit short");
        assert!(!taken(modulus(256), ""), "no name");
        assert!(
            taken(modulus(256), &"a".repeat(LONGEST_NAME)),
            "the longest"
        );
        assert!(
            !taken(modulus(256), &"a".repeat(LONGEST_NAME + 1)),
            "too long"
        );
    }
}
