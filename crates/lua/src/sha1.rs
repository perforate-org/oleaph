//! Scripts named as Redis names them: by the SHA-1 of their body.

use oleaph_storage::Digest;

/// The digest of `body`.
#[must_use]
pub fn digest(body: &[u8]) -> Digest {
    Digest::new(sha1_smol::Sha1::from(body).digest().bytes())
}
