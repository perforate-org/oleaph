//! What the bodies of the apps of a space that shares a shard are made of, as
//! the shard writes it down among the space's keys.
//!
//! The shard that takes the space so knows which parts it is to have before
//! it runs its apps, on the word of the committee that proved the keys.

use std::collections::BTreeMap;
use std::io;

use oleaph_codec::{DecodeError, Reader};
use oleaph_storage::{Digest, Manifest};

use crate::wire::{put_count, read_count};

/// What each body of the apps of a space is made of, and the bytes of it, by
/// its digest.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Makeup(BTreeMap<Digest, (Manifest, u64)>);

impl Makeup {
    /// What each body is made of.
    pub fn manifests(&self) -> impl Iterator<Item = &Manifest> {
        self.0.values().map(|(manifest, _)| manifest)
    }

    /// Whether `part` is one of a body's.
    #[must_use]
    pub fn names(&self, part: Digest) -> bool {
        self.manifests().any(|made| made.parts().contains(&part))
    }

    /// Whether there are none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The bytes of the bodies, each whole: what the space is counted to hold
    /// for them, whether or not another has an app of the same.
    #[must_use]
    pub fn bytes(&self) -> u64 {
        let bytes = self.0.values().map(|(_, bytes)| *bytes);
        bytes.fold(0, u64::saturating_add)
    }

    /// Writes `count u32 | (manifest | bytes u64)*`.
    ///
    /// # Errors
    ///
    /// When there are more than a `u32` counts.
    pub fn to_bytes(&self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        put_count(&mut out, self.0.len())?;
        for (manifest, bytes) in self.0.values() {
            manifest.encode(&mut out).map_err(io::Error::other)?;
            out.extend_from_slice(&bytes.to_le_bytes());
        }
        Ok(out)
    }

    /// Reads what [`Makeup::to_bytes`] wrote.
    ///
    /// # Errors
    ///
    /// When `bytes` hold anything else.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let mut made = Vec::new();
        for _ in 0..read_count(&mut reader)? {
            made.push((Manifest::decode(&mut reader)?, reader.read()?));
        }
        reader.finish()?;
        Ok(made.into_iter().collect())
    }
}

impl FromIterator<(Manifest, u64)> for Makeup {
    fn from_iter<I: IntoIterator<Item = (Manifest, u64)>>(iter: I) -> Self {
        let by_body = |(manifest, bytes): (Manifest, u64)| (manifest.body(), (manifest, bytes));
        Self(iter.into_iter().map(by_body).collect())
    }
}
