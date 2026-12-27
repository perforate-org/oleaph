//! Which parts make the body of an app.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_codec::{DecodeError, Reader};

use super::{Backed, BadPart, Packed, Unpacked, digests, parts};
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

/// A part that whoever keeps the parts of bodies lacks, as it tells who is
/// to send it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lacked {
    part: Digest,
    base: Option<Digest>,
}

impl Lacked {
    /// The part of the digest `part`, to be packed over that of `base`, if
    /// one is held that it is likely to repeat.
    #[must_use]
    pub const fn new(part: Digest, base: Option<Digest>) -> Self {
        Self { part, base }
    }

    /// The digest of the part.
    #[must_use]
    pub const fn part(self) -> Digest {
        self.part
    }

    /// The digest of the part held to pack it over.
    #[must_use]
    pub const fn base(self) -> Option<Digest> {
        self.base
    }

    /// Those of `wanted`, a body's parts in their order, that are not
    /// `held`, each once. The version before is of the parts `before`, and
    /// the part that lies there where one lacking lies is its base, as
    /// `whole` says: itself, or the one it is over.
    #[must_use]
    pub fn of(
        wanted: &[Digest],
        before: &[Digest],
        held: impl Fn(Digest) -> bool,
        whole: impl Fn(Digest) -> Option<Digest>,
    ) -> Vec<Self> {
        let mut places = BTreeMap::new();
        for (place, part) in before.iter().enumerate() {
            let _first = places.entry(*part).or_insert(place);
        }
        let stay: BTreeSet<Digest> = wanted.iter().copied().collect();
        let mut seen = BTreeSet::new();
        let mut lacked = Vec::new();
        // Where in the version before the next part lies, unless parts were
        // put in or taken out: the next one that both have tells.
        let mut next = 0_usize;
        for part in wanted {
            if let Some(place) = places.get(part) {
                next = place.saturating_add(1);
            }
            if held(*part) {
                continue;
            }
            let replaced = before.get(next).filter(|old| !stay.contains(*old));
            if replaced.is_some() {
                next = next.saturating_add(1);
            }
            if seen.insert(*part) {
                lacked.push(Self::new(*part, replaced.and_then(|old| whole(*old))));
            }
        }
        lacked
    }

    /// Appends `digest | 0`, or `digest | 1 | digest` with a base.
    pub fn encode(self, out: &mut Vec<u8>) {
        self.part.encode(out);
        out.push(u8::from(self.base.is_some()));
        if let Some(base) = self.base {
            base.encode(out);
        }
    }

    /// Reads what [`Lacked::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When the bytes end too soon, or the tag is neither.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let part = Digest::decode(reader)?;
        let base = match reader.read::<u8>()? {
            0 => None,
            1 => Some(Digest::decode(reader)?),
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self { part, base })
    }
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
    /// each once: to be packed over the one it names, if `bases` has that.
    #[must_use]
    pub fn pick<'body>(
        &self,
        parts: &[&'body [u8]],
        wanted: &[Lacked],
        bases: &BTreeMap<Digest, Packed>,
    ) -> Vec<Unpacked<'body>> {
        let named: BTreeMap<&Digest, &'body [u8]> =
            self.parts.iter().zip(parts.iter().copied()).collect();
        let mut seen = BTreeSet::new();
        wanted
            .iter()
            .filter(|lacked| seen.insert(lacked.part))
            .filter_map(|lacked| {
                Some(Unpacked {
                    part: named.get(&lacked.part)?,
                    lacked: *lacked,
                    base: lacked
                        .base
                        .and_then(|base| Some((base, bases.get(&base)?.clone()))),
                })
            })
            .collect()
    }

    /// Checks that `sizes` lets a body hold as much as `parts` say they do,
    /// unpacking none.
    ///
    /// # Errors
    ///
    /// When it does not, or one says it holds what no part may.
    pub fn measure(parts: &[Backed], sizes: &Sizes) -> Result<(), Unmade> {
        let mut length = 0_u64;
        for part in parts {
            let more = u64::try_from(part.length()?).unwrap_or(u64::MAX);
            length = length.saturating_add(more);
            sizes.admit(Measure::Body(length))?;
        }
        Ok(())
    }

    /// The body, which `parts` make in this order if `sizes` lets one hold
    /// as much: they are measured before any is unpacked, since one may come
    /// many times.
    ///
    /// # Errors
    ///
    /// Why they make none, or another.
    pub fn make(&self, parts: Vec<Backed>, sizes: &Sizes) -> Result<Vec<u8>, Unmade> {
        Self::measure(&parts, sizes)?;
        let body = Backed::whole(parts)?;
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
