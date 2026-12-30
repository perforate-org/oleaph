//! A key's versions as a disk holds them, decoded no further than reads ask.

use std::ops::Range;
use std::sync::OnceLock;

use oleaph_codec::{DecodeError, Reader};

use super::rows::{Outline, Rows};
use super::{Footprint, Front, Versions};
use crate::version::Version;

/// A key's versions, as [`Versions::encode`] wrote them.
///
/// Almost every read asks for the newest value, which comes first, while a
/// key written often keeps thousands of others: those are decoded once a
/// read asks for one.
#[derive(Debug, Clone)]
pub(in crate::state) struct Stored {
    bytes: Vec<u8>,
    count: usize,
    newest: Version,
    value: Option<Range<usize>>,
    all: OnceLock<Versions>,
}

impl Stored {
    /// The versions `bytes` hold, which only this program wrote, none newer
    /// than `newest`.
    ///
    /// # Errors
    ///
    /// When `bytes` end early or late, a tag is unknown, or the versions are
    /// none, out of order or newer than `newest`.
    pub(in crate::state) fn new(bytes: Vec<u8>, newest: Version) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(&bytes);
        let outline = Outline::read(&mut reader)?;
        let (count, (last, value)) = (outline.count(), outline.last());
        reader.finish()?;
        if last > newest {
            return Err(DecodeError::Invalid);
        }
        Ok(Self {
            count,
            newest: last,
            value: value.map(|value| Front::HEAD..Front::HEAD.saturating_add(value.len())),
            all: OnceLock::new(),
            bytes,
        })
    }

    /// The last of the versions alone, which `front` [holds](Front), if it
    /// is no newer than `newest`.
    ///
    /// # Errors
    ///
    /// As [`Stored::new`].
    pub(in crate::state) fn last(front: &[u8], newest: Version) -> Result<Self, DecodeError> {
        let row = front.get(Front::COUNT..).ok_or(DecodeError::Truncated)?;
        Self::new([&1_u32.to_le_bytes(), row].concat(), newest)
    }

    /// When the versions in `encoded` are [due](Versions::due), which
    /// [`Versions::encode`] wrote: it copies none of them.
    pub(in crate::state) fn due(encoded: &[u8]) -> Option<Version> {
        let outline = Outline::read(&mut Reader::new(encoded)).ok()?;
        outline.due()
    }

    /// How many versions there are.
    pub(in crate::state) const fn count(&self) -> usize {
        self.count
    }

    /// The version that wrote the key last.
    pub(in crate::state) const fn newest(&self) -> Version {
        self.newest
    }

    /// The value it wrote: `None` when it removed the key.
    pub(in crate::state) fn value(&self) -> Option<&[u8]> {
        self.bytes.get(self.value.clone()?)
    }

    /// The same, out of these.
    pub(in crate::state) fn into_value(mut self) -> Option<Vec<u8>> {
        let value = self.value?;
        self.bytes.truncate(value.end);
        drop(self.bytes.drain(..value.start));
        Some(self.bytes)
    }

    /// The versions, as they are encoded.
    pub(in crate::state) fn encoded(&self) -> &[u8] {
        &self.bytes
    }

    /// All of them.
    pub(in crate::state) fn versions(&self) -> &Versions {
        self.all.get_or_init(|| self.decoded())
    }

    /// All of them, out of these.
    pub(in crate::state) fn into_versions(mut self) -> Versions {
        self.all.take().unwrap_or_else(|| self.decoded())
    }

    fn decoded(&self) -> Versions {
        // `new` found them sound.
        Versions(Rows::reopen(&mut Reader::new(&self.bytes)).unwrap_or_default())
    }

    /// The footprint of `key` and these.
    pub(in crate::state) fn footprint(&self, key: &[u8]) -> Footprint {
        Footprint::of_encoded(key, &self.bytes)
    }
}
