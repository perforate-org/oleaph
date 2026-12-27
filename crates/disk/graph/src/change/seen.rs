//! What a transaction saw of a graph, in short: for the shards that hold it
//! to check that it stands.
//!
//! ```text
//! sightings = u32(count) (sought | digest [u8; 32])*
//! sought = 1 read | 2 roster
//! ```
//!
//! `read` and `roster` are as [`crate::read`] writes them.

use std::num::TryFromIntError;
use std::ops::RangeInclusive;

use oleaph_codec::{DecodeError, Reader};

use crate::found::{self, Finding, TooMany};
use crate::id::{GlobalVertexId, Vgp};
use crate::read::{GraphRead, Roster};

/// What names the digest of a finding.
const FINDING: &str = "oleaph 2026-12 what a read of the graph found";
/// What names the digest of the vertices a [`Roster`] found.
const LISTED: &str = "oleaph 2026-12 the vertices a roster found";

const READ: u8 = 1;
const ROSTER: u8 = 2;

/// What each of some reads found, in short: what tells whether it finds the
/// same later.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sightings(Vec<Sighting>);

/// Something that was looked for, and a digest of what was found.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Sighting {
    sought: Sought,
    digest: [u8; 32],
}

/// Something that was looked for in a graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sought {
    /// Something of a vertex.
    Read(GraphRead),
    /// The vertices of some partitions.
    Roster(Roster),
}

impl Sought {
    /// The partitions it was looked for in, which one shard holds.
    const fn vgps(&self) -> RangeInclusive<Vgp> {
        match self {
            Self::Read(read) => read.vgp()..=read.vgp(),
            Self::Roster(roster) => roster.partitions(),
        }
    }

    fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Self::Read(read) => {
                out.push(READ);
                read.encode(out);
            }
            Self::Roster(roster) => {
                out.push(ROSTER);
                roster.encode(out);
            }
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            READ => GraphRead::decode(reader).map(Self::Read),
            ROSTER => Roster::decode(reader).map(Self::Roster),
            other => Err(DecodeError::Tag(other)),
        }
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

    /// These, and that `read` found `finding`.
    ///
    /// # Errors
    ///
    /// [`TooMany`] when it found more than a `u32` counts.
    pub(crate) fn finding(mut self, read: GraphRead, finding: &Finding) -> Result<Self, TooMany> {
        self.0.push(Sighting::of(read, finding)?);
        Ok(self)
    }

    /// These, and that `roster` found the vertices `listed`.
    #[must_use]
    pub fn listing(mut self, roster: Roster, listed: &[GlobalVertexId]) -> Self {
        self.0.push(Sighting::listed(roster, listed));
        self
    }

    /// What was looked for.
    pub(super) fn sought(&self) -> impl Iterator<Item = &Sought> {
        self.0.iter().map(|sighting| &sighting.sought)
    }

    /// The partitions each was looked for in.
    pub(super) fn vgps(&self) -> impl Iterator<Item = RangeInclusive<Vgp>> + '_ {
        self.sought().map(Sought::vgps)
    }

    /// Whether the same is found still, as `find` and `list` find it now.
    pub(super) fn bear_out(
        &self,
        find: impl Fn(&GraphRead) -> Finding,
        list: impl Fn(&Roster) -> Vec<GlobalVertexId>,
    ) -> bool {
        self.0.iter().all(|sighting| {
            let now = match sighting.sought {
                Sought::Read(read) => Sighting::of(read, &find(&read)),
                Sought::Roster(roster) => Ok(Sighting::listed(roster, &list(&roster))),
            };
            now.as_ref() == Ok(sighting)
        })
    }

    /// These and `others`.
    #[must_use]
    pub fn and(mut self, others: Self) -> Self {
        self.0.extend(others.0);
        self
    }

    /// Those of partitions `holds` says: of some looked for together, it
    /// says so of the first.
    pub(super) fn within(&self, holds: impl Fn(Vgp) -> bool) -> Self {
        let held = self.0.iter().filter(|of| holds(*of.sought.vgps().start()));
        Self(held.cloned().collect())
    }

    /// Appends them as the module docs write them.
    ///
    /// # Errors
    ///
    /// When there are more than a `u32` counts.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> Result<(), TryFromIntError> {
        out.extend_from_slice(&u32::try_from(self.0.len())?.to_le_bytes());
        for sighting in &self.0 {
            sighting.sought.encode(out);
            out.extend_from_slice(&sighting.digest);
        }
        Ok(())
    }

    /// Takes them off the front of `reader`.
    ///
    /// # Errors
    ///
    /// As [`GraphRead::decode`] and [`Roster::decode`], and
    /// [`DecodeError::Tag`] for one that is neither.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let count = reader.read::<u32>()?;
        let seen = (0..count).map(|_| {
            let sought = Sought::decode(reader)?;
            let digest = reader.read()?;
            Ok(Sighting { sought, digest })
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
        Ok(Self {
            sought: Sought::Read(read),
            digest,
        })
    }

    /// That `roster` found `listed`.
    fn listed(roster: Roster, listed: &[GlobalVertexId]) -> Self {
        let mut hasher = blake3::Hasher::new_derive_key(LISTED);
        for vertex in listed {
            let _hasher = hasher.update(&vertex.to_bits().to_le_bytes());
        }
        Self {
            sought: Sought::Roster(roster),
            digest: hasher.finalize().into(),
        }
    }
}
