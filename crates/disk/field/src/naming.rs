//! How the tree over the leaves names what they hold, and what a field notes
//! of it.

use oleaph_crypto::merkle::Digest;

/// What makes the [`Digest`] by which the tree names a content.
///
/// [`Naming::WHOLE`] hashes all of it. A state may name parts of a content
/// apart, so as to show one without the others: then no digest is of bytes
/// that are no content of such a state.
///
/// It may [date](Naming::dated) contents too.
#[derive(Debug, Clone, Copy)]
pub struct Naming {
    digest: fn(&[u8]) -> Option<Digest>,
    date: fn(&[u8]) -> Option<u64>,
}

impl Naming {
    /// That of contents that are bytes, whatever they are.
    pub const WHOLE: Self = Self::new(|content| Some(Digest::of(content)));

    /// That of contents that `digest` names, but for bytes that are none.
    #[must_use]
    pub const fn new(digest: fn(&[u8]) -> Option<Digest>) -> Self {
        Self {
            digest,
            date: |_| None,
        }
    }

    /// The same, where `date` gives some contents a number, such as when
    /// there is something to do about them. A field lists the keys of those
    /// apart, so that [finding](crate::Fields::dated) them reads no page.
    #[must_use]
    pub const fn dated(self, date: fn(&[u8]) -> Option<u64>) -> Self {
        Self { date, ..self }
    }

    /// The date of `content`, if it has one.
    pub(crate) fn date(self, content: &[u8]) -> Option<u64> {
        (self.date)(content)
    }

    /// The digest of `content`, unless that is none.
    pub(crate) fn digest(self, content: &[u8]) -> Option<Digest> {
        (self.digest)(content)
    }

    /// The digest of `content`, which a page had: of bytes that are none,
    /// one that names no other, so that whoever compares it finds out.
    pub(crate) fn of_held(self, content: &[u8]) -> Digest {
        self.digest(content).unwrap_or_else(|| Digest::of(content))
    }
}
