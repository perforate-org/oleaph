//! A BFT shard's split, as its committee consents to it: the shard keeps
//! the keys before a key, and a new shard, whose id the registry hands
//! out, takes the rest. The committee consents to a [`Division`] through
//! its own blocks, and a member registers it with their signatures.

use std::io::{self, Write};

use oleaph_bft::{Committee, Division, Rejection, Signatures, Vouchers};
use oleaph_codec::{DecodeError, Reader};
use oleaph_shard::{Halves, Shard, ShardId};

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
        self.division.shard()
    }

    /// The two shards it makes of `kept`, the shard's span as the
    /// registry records it, with the keys from the split under `right`;
    /// or `None` unless it splits that span, in its epoch, strictly
    /// inside it.
    pub(super) fn halves(&self, kept: &Shard, right: ShardId) -> Option<Halves> {
        kept.split(&self.division.split(right))
    }

    /// The new shard's first committee, if a quorum of `committee`, the
    /// shard's of today, consents to it, and it is the same members with
    /// keys of their own there.
    pub(super) fn consented(&self, committee: &Vouchers) -> Result<&Committee, Rejection> {
        self.division.seats(committee.committee())?;
        self.by_committee.verify(
            committee.committee(),
            &self.division.statement(committee.domain()),
        )?;
        Ok(self.division.heirs())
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
