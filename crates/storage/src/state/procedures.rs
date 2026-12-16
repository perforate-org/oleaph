//! The bodies of the Wasm components a shard's calls ran, by digest.
//!
//! A Lua script's body lies in a key of its first name's slot, which no
//! split cuts off from the keys the script touches. A Wasm procedure
//! declares ranges of keys, which belong to no slot, so its body cannot
//! lie among them: the shard keeps it beside its keys instead, as it
//! keeps its clock, and both halves of a split keep every body. A call
//! carries its body the first time a shard runs it, as a script's does.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::sync::Arc;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::command::call::Digest;

/// The bodies a shard keeps: see the module docs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Procedures {
    bodies: BTreeMap<Digest, Arc<[u8]>>,
}

impl Procedures {
    /// None kept.
    pub(super) const EMPTY: Self = Self {
        bodies: BTreeMap::new(),
    };

    /// The body of `digest`, if kept.
    pub(super) fn get(&self, digest: Digest) -> Option<&[u8]> {
        self.bodies.get(&digest).map(AsRef::as_ref)
    }

    /// Keeps `body` as the body of `digest`, unless it keeps one already.
    pub(super) fn keep(&mut self, digest: Digest, body: &[u8]) {
        let _kept = self.bodies.entry(digest).or_insert_with(|| body.into());
    }

    /// Writes `count u32 | (digest [20] | body)*`, in digest order, each
    /// body length prefixed.
    pub(super) fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        let count = u32::try_from(self.bodies.len()).map_err(io::Error::other)?;
        out.write_all(&count.to_le_bytes())?;
        let mut buffer = Vec::new();
        for (digest, body) in &self.bodies {
            buffer.clear();
            buffer.extend_from_slice(digest.bytes());
            put_bytes(&mut buffer, body).map_err(io::Error::other)?;
            out.write_all(&buffer)?;
        }
        Ok(())
    }

    /// Reads what [`Procedures::encode`] wrote.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Invalid`] when the digests are out of order or one
    /// is not its body's.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut bodies = BTreeMap::new();
        let mut last = None;
        for _ in 0..reader.read::<u32>()? {
            let digest = Digest::new(reader.read()?);
            let body = reader.bytes()?;
            if last.is_some_and(|last| last >= digest) || Digest::of(body) != digest {
                return Err(DecodeError::Invalid);
            }
            last = Some(digest);
            let _new = bodies.insert(digest, Arc::from(body));
        }
        Ok(Self { bodies })
    }
}

#[cfg(test)]
mod tests;
