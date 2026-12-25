//! How the tree over the leaves names what they hold.

use oleaph_crypto::merkle::Digest;

/// What makes the [`Digest`] by which the tree names a content.
///
/// [`Naming::WHOLE`] hashes all of it. A state may name parts of a content
/// apart, so as to show one without the others: then no digest is of bytes
/// that are no content of such a state.
#[derive(Debug, Clone, Copy)]
pub struct Naming(fn(&[u8]) -> Option<Digest>);

impl Naming {
    /// That of contents that are bytes, whatever they are.
    pub const WHOLE: Self = Self(|content| Some(Digest::of(content)));

    /// That of contents that `digest` names, but for bytes that are none.
    #[must_use]
    pub const fn new(digest: fn(&[u8]) -> Option<Digest>) -> Self {
        Self(digest)
    }

    /// The digest of `content`, unless that is none.
    pub(crate) fn digest(self, content: &[u8]) -> Option<Digest> {
        (self.0)(content)
    }

    /// The digest of `content`, which a page had: of bytes that are none,
    /// one that names no other, so that whoever compares it finds out.
    pub(crate) fn of_held(self, content: &[u8]) -> Digest {
        self.digest(content).unwrap_or_else(|| Digest::of(content))
    }
}
