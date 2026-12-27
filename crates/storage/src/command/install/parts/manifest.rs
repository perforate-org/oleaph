//! Which parts make the body of an app.

use std::collections::BTreeSet;

use oleaph_codec::{DecodeError, Reader};

use super::{BadPart, Packed, digests, parts};
use crate::command::body::Digest;
use crate::command::install::sizes::{Exceeds, Measure, Sizes};
use crate::error::{Error, Result};

/// Why parts make no body of a manifest's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unmade {
    /// One is none.
    #[error(transparent)]
    Part(#[from] BadPart),
    /// The body would hold more than one may.
    #[error(transparent)]
    Large(#[from] Exceeds),
    /// They make another body than the one of this digest.
    #[error("the parts make another body than {}", .0.hex())]
    Other(Digest),
}

/// What the body of an app is made of: the digest of the whole, and that of
/// each of its parts, in their order. Both are read without any part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    body: Digest,
    parts: Vec<Digest>,
}

impl Manifest {
    /// That of the body of `body`, made of `parts`, which nothing here
    /// checks: who puts the parts together does.
    #[must_use]
    pub const fn new(body: Digest, parts: Vec<Digest>) -> Self {
        Self { body, parts }
    }

    /// That of `body`, and its parts.
    #[must_use]
    pub fn of(body: &[u8]) -> (Self, Vec<&[u8]>) {
        let parts = parts(body);
        (Self::new(Digest::component(body), digests(&parts)), parts)
    }

    /// The digest of the whole body.
    #[must_use]
    pub const fn body(&self) -> Digest {
        self.body
    }

    /// The digest of each part, in their order: one may come more than once.
    #[must_use]
    pub fn parts(&self) -> &[Digest] {
        &self.parts
    }

    /// Those of `parts`, the body's own in their order, that `wanted` names,
    /// each once, with its digest.
    #[must_use]
    pub fn pick<'body>(
        &self,
        parts: &[&'body [u8]],
        wanted: &BTreeSet<Digest>,
    ) -> Vec<(Digest, &'body [u8])> {
        let mut seen = BTreeSet::new();
        let named = self.parts.iter().zip(parts);
        named
            .filter(|(digest, _)| wanted.contains(digest) && seen.insert(**digest))
            .map(|(digest, part)| (*digest, *part))
            .collect()
    }

    /// The body, which `parts` make in this order if `sizes` lets one hold
    /// as much: they are measured before any is unpacked, since one may come
    /// many times.
    ///
    /// # Errors
    ///
    /// Why they make none, or another.
    pub fn make(&self, parts: Vec<Packed>, sizes: &Sizes) -> Result<Vec<u8>, Unmade> {
        let mut length = 0_u64;
        for part in &parts {
            let more = u64::try_from(part.length()?).unwrap_or(u64::MAX);
            length = length.saturating_add(more);
            sizes.admit(Measure::Body(length))?;
        }
        let body = Packed::whole(parts)?;
        if self.body.names_component(&body) {
            Ok(body)
        } else {
            Err(Unmade::Other(self.body))
        }
    }

    /// Appends `body | count u32 | digest*`.
    ///
    /// # Errors
    ///
    /// [`Error::BatchTooLarge`] when there are more parts than a `u32`
    /// counts.
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.body.encode(out);
        let count = u32::try_from(self.parts.len()).map_err(|_| Error::BatchTooLarge)?;
        out.extend_from_slice(&count.to_le_bytes());
        for part in &self.parts {
            part.encode(out);
        }
        Ok(())
    }

    /// Reads what [`Manifest::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When the bytes end too soon.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let body = Digest::decode(reader)?;
        let count = reader.read::<u32>()?;
        // Nothing is set aside for the count: one past the bytes left ends
        // at the first digest that is not there.
        let mut parts = Vec::new();
        for _ in 0..count {
            parts.push(Digest::decode(reader)?);
        }
        Ok(Self { body, parts })
    }
}
