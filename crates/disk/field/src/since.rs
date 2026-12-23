//! What changed in a plot since its page was written.
//!
//! ```text
//! note:  for each key that changed, in order:
//!          key len | key | 1, the digest of what it holds [32], or 0: it is gone
//! ```
//!
//! A length is as [`put_len`] writes it.

use std::collections::BTreeMap;

use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::merkle::{Digest, Reach};

use crate::FieldError;
use crate::len::{put_len, read_len};

/// A key that was written, with the digest of what it holds since: none for
/// one that holds nothing.
pub type Written = (Vec<u8>, Option<Digest>);

/// The keys of a plot that changed since its page was written, each with
/// what it holds now.
pub(crate) struct Since<'n>(BTreeMap<&'n [u8], Option<Digest>>);

impl<'n> Since<'n> {
    /// Those a plot noted.
    pub(crate) fn read(note: &'n [u8]) -> Result<Self, FieldError> {
        let read = |mut reader: Reader<'n>| {
            let mut since = BTreeMap::new();
            while reader.remaining() > 0 {
                let len = read_len(&mut reader)?;
                let key = reader.take(len)?;
                let digest = match reader.read::<u8>()? {
                    0 => None,
                    1 => Some(Digest::new(reader.read()?)),
                    other => return Err(DecodeError::Tag(other)),
                };
                let _new = since.insert(key, digest);
            }
            Ok(Self(since))
        };
        read(Reader::new(note)).map_err(|_: DecodeError| FieldError::Note)
    }

    /// The same, with `written` since.
    pub(crate) fn with(mut self, written: impl IntoIterator<Item = &'n Written>) -> Self {
        let written = written.into_iter();
        self.0
            .extend(written.map(|(key, digest)| (key.as_slice(), *digest)));
        self
    }

    /// Each key, in order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&'n [u8], Option<Digest>)> {
        self.0.iter().map(|(key, digest)| (*key, *digest))
    }

    /// Those that `reach` takes, for the plot to note.
    pub(crate) fn note(&self, reach: &Reach<'_>) -> Result<Box<[u8]>, FieldError> {
        let mut note = Vec::new();
        for (key, digest) in self.iter().filter(|(key, _)| reach.takes(key)) {
            put_len(&mut note, key.len())?;
            note.extend_from_slice(key);
            note.push(u8::from(digest.is_some()));
            note.extend(digest.iter().flat_map(Digest::as_bytes));
        }
        Ok(note.into())
    }
}
