//! Public keys as `@oleaph/signer` encodes them, and the principals they
//! authenticate.

use sha2::{Digest as _, Sha224, Sha256};

/// An algorithm that a browser or a passkey signs with: its tag, the length of
/// its keys, and the DER of a `SubjectPublicKeyInfo` up to the key.
struct Algorithm {
    tag: u8,
    length: usize,
    spki: &'static [u8],
}

const ECDSA_P256: Algorithm = Algorithm {
    tag: 2,
    length: 65,
    spki: b"\x30\x59\x30\x13\x06\x07\x2a\x86\x48\xce\x3d\x02\x01\x06\x08\x2a\x86\x48\xce\x3d\x03\x01\x07\x03\x42\x00",
};
const ML_DSA_65: Algorithm = Algorithm {
    tag: 4,
    length: 1_952,
    spki:
        b"\x30\x82\x07\xb2\x30\x0b\x06\x09\x60\x86\x48\x01\x65\x03\x04\x03\x12\x03\x82\x07\xa1\x00",
};
const ML_DSA_87: Algorithm = Algorithm {
    tag: 7,
    length: 2_592,
    spki:
        b"\x30\x82\x0a\x32\x30\x0b\x06\x09\x60\x86\x48\x01\x65\x03\x04\x03\x13\x03\x82\x0a\x21\x00",
};

/// What follows the hash in the principal of a key.
const SELF_AUTHENTICATING: u8 = 2;

impl Algorithm {
    /// The key that `encoded` holds: the tag, the length in four bytes, and
    /// the key.
    fn key<'encoded>(&self, encoded: &'encoded [u8]) -> Option<&'encoded [u8]> {
        let (tag, rest) = encoded.split_first()?;
        let (length, key) = rest.split_first_chunk()?;
        let length = usize::try_from(u32::from_le_bytes(*length)).ok()?;
        (*tag == self.tag && length == self.length && key.len() == length).then_some(key)
    }
}

/// The bytes of the principal that the key encoded as `encoded` authenticates,
/// if it is a key of an algorithm known here.
pub(crate) fn principal_of(encoded: &[u8]) -> Option<Vec<u8>> {
    let known = [ECDSA_P256, ML_DSA_65, ML_DSA_87];
    let (spki, key) = known
        .iter()
        .find_map(|algorithm| Some((algorithm.spki, algorithm.key(encoded)?)))?;
    let hash = Sha224::new()
        .chain_update(spki)
        .chain_update(key)
        .finalize();
    Some([hash.as_slice(), &[SELF_AUTHENTICATING]].concat())
}

/// Whether the key encoded as `encoded` is one that a page signs with: of
/// ML-DSA-65, as spaces take no other on an app's word.
pub(crate) fn is_of_a_page(encoded: &[u8]) -> bool {
    ML_DSA_65.key(encoded).is_some()
}

/// The SHA-256 of `parts`, each after its length, so that no others have it,
/// under the name `what` of what it is for.
pub(crate) fn digest(what: &str, parts: &[&[u8]]) -> [u8; 32] {
    let mut hash = Sha256::new();
    for part in [&[what.as_bytes()], parts].concat() {
        let length = u64::try_from(part.len()).unwrap_or(u64::MAX);
        hash.update(length.to_le_bytes());
        hash.update(part);
    }
    hash.finalize().into()
}
