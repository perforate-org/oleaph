//! A handover of keys between two BFT shards of a namespace, as the
//! registry goes on with it (`specs/convey/convey.qnt`). Both committees
//! consent to a [`Conveyance`] through their own blocks, and a member of
//! the meta shard's registers it with their signatures: the shards hand
//! the keys over only as the registry holds it open, and the registry
//! splits neither until the giver's state settles it.

use std::io::{self, Write};

use oleaph_bft::{Conveyance, Rejection, Signatures, Vouchers};
use oleaph_codec::{DecodeError, Reader};
use oleaph_shard::{Shard, ShardId, Split};

/// The tag of a split.
const SPLIT: u8 = 0;
/// The tag of a handover.
const HANDED: u8 = 1;

/// A [`Conveyance`] with the consent of both sides that bear its risk: a
/// quorum of each shard's committee of today, in the shard's own domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConveyanceCertificate {
    conveyance: Conveyance,
    by_giver: Signatures,
    by_taker: Signatures,
}

impl ConveyanceCertificate {
    /// `conveyance`, with the signatures of the giver's committee and of
    /// the taker's on [`Conveyance::statement`].
    #[must_use]
    pub const fn new(conveyance: Conveyance, by_giver: Signatures, by_taker: Signatures) -> Self {
        Self {
            conveyance,
            by_giver,
            by_taker,
        }
    }

    /// The two shards it is between.
    pub(super) const fn parties(&self) -> [ShardId; 2] {
        parties(&self.conveyance)
    }

    /// The conveyance, if a quorum of `giver` and one of `taker`, the
    /// committees of the two shards of today, consent to it.
    pub(super) fn consented(
        &self,
        giver: &Vouchers,
        taker: &Vouchers,
    ) -> Result<&Conveyance, Rejection> {
        [(&self.by_giver, giver), (&self.by_taker, taker)]
            .into_iter()
            .try_for_each(|(signatures, vouchers)| {
                let statement = self.conveyance.statement(vouchers.domain());
                signatures.verify(vouchers.committee(), &statement)
            })
            .map(|()| &self.conveyance)
    }

    pub(super) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.conveyance.encode(out)?;
        self.by_giver.encode(out)?;
        self.by_taker.encode(out)
    }

    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self::new(
            Conveyance::decode(reader)?,
            Signatures::decode(reader)?,
            Signatures::decode(reader)?,
        ))
    }
}

/// How the span of a shard changed in an epoch, as the registry keeps it:
/// whoever goes through a shard's turns from its first epoch knows its
/// span.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Turn {
    /// It was split.
    Split(Split),
    /// It gave keys away, or took some: the shard it is since.
    Handed(Shard),
}

impl Turn {
    /// Writes a tag, 0 and the split, or 1 and the shard.
    pub(super) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        match self {
            Self::Split(split) => {
                out.write_all(&[SPLIT])?;
                split.encode(out)
            }
            Self::Handed(shard) => {
                out.write_all(&[HANDED])?;
                shard.encode(out)
            }
        }
    }

    /// Reads what [`Turn::encode`] wrote.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            SPLIT => Ok(Self::Split(Split::decode(reader)?)),
            HANDED => Ok(Self::Handed(Shard::decode(reader)?)),
            tag => Err(DecodeError::Tag(tag)),
        }
    }

    /// `shard` after it, with the shard it made of a part of its span, if
    /// it made one; or `None` when it is no turn of `shard` as it is.
    pub(super) fn take(&self, shard: &Shard) -> Option<(Shard, Option<Shard>)> {
        match self {
            Self::Split(split) => {
                let halves = shard.split(split)?;
                Some((halves.left().clone(), Some(halves.right().clone())))
            }
            Self::Handed(after) => {
                let own = after.id() == shard.id() && after.namespace() == shard.namespace();
                let next = own && shard.epoch().next() == Some(after.epoch());
                next.then(|| (after.clone(), None))
            }
        }
    }

    /// The split, if it was one.
    pub(super) fn into_split(self) -> Option<Split> {
        match self {
            Self::Split(split) => Some(split),
            Self::Handed(_) => None,
        }
    }
}

/// The two shards a conveyance is between.
pub(super) const fn parties(conveyance: &Conveyance) -> [ShardId; 2] {
    [conveyance.giver(), conveyance.taker()]
}

#[cfg(test)]
mod tests {
    use oleaph_shard::{Epoch, NamespaceId, Shard, ShardId};
    use oleaph_storage::Span;

    use super::Turn;

    #[test]
    fn a_shard_takes_only_the_turn_to_its_next_epoch() {
        let at = |space, id, epoch| {
            let (space, id) = (NamespaceId::new(space), ShardId::new(id));
            Shard::new(space, id, Span::FULL, Epoch::new(epoch))
        };
        let shard = at(1, 2, 3);
        let next = at(1, 2, 4);
        let taken = Turn::Handed(next.clone()).take(&shard);
        assert_eq!(taken, Some((next, None)));
        for (other, why) in [
            (at(1, 7, 4), "another shard"),
            (at(7, 2, 4), "of another namespace"),
            (at(1, 2, 3), "as it is"),
            (at(1, 2, 5), "a turn ahead"),
        ] {
            assert_eq!(Turn::Handed(other).take(&shard), None, "{why}");
        }
    }
}
