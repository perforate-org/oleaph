//! A BFT shard's split, as its committee consents to it: the shard keeps
//! the keys before a key, and a new shard, whose id the registry hands
//! out, takes the rest.
//!
//! The committee names the span it splits by the epoch its span is in, so
//! that a consent given before an earlier split never splits the shard
//! again.

use std::io::{self, Write};

use oleaph_bft::{Rejection, Signatures, Vouchers};
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_shard::{Epoch, Halves, Shard, ShardId, Split};

/// What a signature on a split is over, after the domain.
const DIVISION: &[u8] = b"oleaph-registry split";

/// A split of `shard`'s span, in the epoch its span is in, at a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Division {
    shard: ShardId,
    epoch: Epoch,
    at: Vec<u8>,
}

impl Division {
    /// `shard`, whose span is in `epoch`, split at `at`.
    #[must_use]
    pub fn new(shard: ShardId, epoch: Epoch, at: impl Into<Vec<u8>>) -> Self {
        Self {
            shard,
            epoch,
            at: at.into(),
        }
    }

    /// What a member of the shard's committee, which signs in `domain`,
    /// signs to consent to it.
    #[must_use]
    pub fn statement(&self, domain: oleaph_bft::Domain) -> Vec<u8> {
        let mut bytes = [domain.as_bytes().as_slice(), DIVISION].concat();
        // Writing to a vector does not fail, and a key is shorter than a
        // `u32` counts.
        let _written = self.encode(&mut bytes);
        bytes
    }

    /// Writes the shard, `u64`, the epoch, `u64`, then the key with its
    /// length.
    fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.shard.get().to_le_bytes())?;
        out.write_all(&self.epoch.get().to_le_bytes())?;
        put_bytes(out, &self.at)
    }

    /// Reads what [`Division::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let shard = ShardId::new(reader.read()?);
        let epoch = Epoch::new(reader.read()?);
        Ok(Self::new(shard, epoch, reader.bytes()?))
    }
}

/// A [`Division`] with the consent of the side that bears its risk: a
/// quorum of the shard's committee of today, in the shard's domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DivisionCertificate {
    division: Division,
    by_committee: Signatures,
}

impl DivisionCertificate {
    /// `division`, with the signatures of the shard's committee on
    /// [`Division::statement`].
    #[must_use]
    pub const fn new(division: Division, by_committee: Signatures) -> Self {
        Self {
            division,
            by_committee,
        }
    }

    /// The shard it splits.
    pub(super) const fn shard(&self) -> ShardId {
        self.division.shard
    }

    /// The two shards it makes of `kept`, the shard's span as the
    /// registry records it, with the keys from the split under `right`;
    /// or `None` unless it splits that span, in its epoch, strictly
    /// inside it.
    pub(super) fn halves(&self, kept: &Shard, right: ShardId) -> Option<Halves> {
        let division = &self.division;
        kept.split(&Split::new(division.at.clone(), right, division.epoch))
    }

    /// Whether a quorum of `committee`, the shard's of today, consents.
    pub(super) fn consented(&self, committee: &Vouchers) -> Result<(), Rejection> {
        self.by_committee.verify(
            committee.committee(),
            &self.division.statement(committee.domain()),
        )
    }

    pub(super) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.division.encode(out)?;
        self.by_committee.encode(out)
    }

    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let division = Division::decode(reader)?;
        Ok(Self::new(division, Signatures::decode(reader)?))
    }
}
