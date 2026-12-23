//! What reads of a graph found, kept apart from it: for a run away from the
//! shards that hold it, and for those shards to check afterwards.
//!
//! ```text
//! gathered  = u32(count) (read | finding)*, by the reads' bytes
//! sightings = u32(count) (read | digest [u8; 32])*
//! ```

use std::collections::BTreeMap;
use std::num::TryFromIntError;

use oleaph_codec::{DecodeError, Reader};

use crate::id::Vgp;
use crate::read::GraphRead;
use crate::read::found::{self, Finding, TooMany};

/// What names the digest of a finding.
const FINDING: &str = "oleaph 2026-12 what a read of the graph found";

/// Reads, each with what it found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Gathered {
    /// By the read's bytes.
    found: BTreeMap<Vec<u8>, (GraphRead, Finding)>,
}

/// What each of some reads found, in short: what tells whether it finds the
/// same later.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sightings(Vec<Sighting>);

/// A read, and a digest of what it found.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Sighting {
    read: GraphRead,
    digest: [u8; 32],
}

impl Gathered {
    /// Notes that `read` found `finding`.
    pub fn note(&mut self, read: GraphRead, finding: Finding) {
        let _before = self.found.insert(read.key(), (read, finding));
    }

    /// What `read` found, if it was made.
    #[must_use]
    pub fn get(&self, read: &GraphRead) -> Option<&Finding> {
        let (_, finding) = self.found.get(&read.key())?;
        Some(finding)
    }

    /// The reads made.
    pub fn reads(&self) -> impl Iterator<Item = &GraphRead> {
        self.found.values().map(|(read, _)| read)
    }

    /// A sighting of each read of a vertex. What room a partition has says
    /// only where a vertex goes, and its number tells whether that stands.
    ///
    /// # Errors
    ///
    /// [`TooMany`] when one found more than a `u32` counts.
    pub fn sightings(&self) -> Result<Sightings, TooMany> {
        let found = self.found.values();
        let found = found.filter(|(read, _)| read.vertex().is_some());
        let seen = found.map(|(read, finding)| Sighting::of(*read, finding));
        Ok(Sightings(seen.collect::<Result<_, _>>()?))
    }

    /// Those of partitions `holds` says.
    #[must_use]
    pub fn within(&self, holds: impl Fn(Vgp) -> bool) -> Self {
        let held = self.found.iter().filter(|(_, (read, _))| holds(read.vgp()));
        Self {
            found: held.map(|(key, of)| (key.clone(), of.clone())).collect(),
        }
    }

    /// Appends them as the module docs write them.
    ///
    /// # Errors
    ///
    /// When there are more than a `u32` counts, of reads or of what one
    /// found.
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<(), TooMany> {
        let count = u32::try_from(self.found.len()).map_err(|_: TryFromIntError| TooMany)?;
        out.extend_from_slice(&count.to_le_bytes());
        for (read, (_, finding)) in &self.found {
            out.extend_from_slice(read);
            found::encode(finding, out)?;
        }
        Ok(())
    }

    /// Takes them off the front of `reader`.
    ///
    /// # Errors
    ///
    /// As [`GraphRead::decode`] and [`found::decode`], and
    /// [`DecodeError::Invalid`] when the reads are out of order.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut gathered = Self::default();
        for _ in 0..reader.read::<u32>()? {
            let read = GraphRead::decode(reader)?;
            let key = read.key();
            let last = gathered.found.last_key_value();
            if last.is_some_and(|(last, _)| *last >= key) {
                return Err(DecodeError::Invalid);
            }
            let _new = gathered.found.insert(key, (read, found::decode(reader)?));
        }
        Ok(gathered)
    }
}

impl Sightings {
    /// None.
    pub const NONE: Self = Self(Vec::new());

    /// Whether there are none.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The reads.
    pub fn reads(&self) -> impl Iterator<Item = &GraphRead> {
        self.0.iter().map(|sighting| &sighting.read)
    }

    /// Whether each read finds the same still, as `find` finds it now.
    pub(crate) fn bear_out(&self, find: impl Fn(&GraphRead) -> Finding) -> bool {
        self.0.iter().all(|sighting| {
            let now = Sighting::of(sighting.read, &find(&sighting.read));
            now.as_ref() == Ok(sighting)
        })
    }

    /// These and `others`.
    pub(crate) fn and(mut self, others: Self) -> Self {
        self.0.extend(others.0);
        self
    }

    /// Those of partitions `holds` says.
    pub(crate) fn within(&self, holds: impl Fn(Vgp) -> bool) -> Self {
        let held = self.0.iter().filter(|of| holds(of.read.vgp()));
        Self(held.cloned().collect())
    }

    /// Appends them as the module docs write them.
    ///
    /// # Errors
    ///
    /// When there are more than a `u32` counts.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<(), TryFromIntError> {
        out.extend_from_slice(&u32::try_from(self.0.len())?.to_le_bytes());
        for sighting in &self.0 {
            sighting.read.encode(out);
            out.extend_from_slice(&sighting.digest);
        }
        Ok(())
    }

    /// Takes them off the front of `reader`.
    ///
    /// # Errors
    ///
    /// As [`GraphRead::decode`], and [`DecodeError::Truncated`] when the
    /// input ends inside one.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let count = reader.read::<u32>()?;
        let seen = (0..count).map(|_| {
            let read = GraphRead::decode(reader)?;
            let digest = reader.read()?;
            Ok(Sighting { read, digest })
        });
        Ok(Self(seen.collect::<Result<_, DecodeError>>()?))
    }
}

impl Sighting {
    /// That `read` found `finding`.
    ///
    /// # Errors
    ///
    /// [`TooMany`] when it found more than a `u32` counts.
    fn of(read: GraphRead, finding: &Finding) -> Result<Self, TooMany> {
        let mut found = Vec::new();
        found::encode(finding, &mut found)?;
        let digest = blake3::derive_key(FINDING, &found);
        Ok(Self { read, digest })
    }
}
