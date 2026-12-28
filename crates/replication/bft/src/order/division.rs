//! A split of a shard's span, which its committee consents to.

use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_shard::{Shard, ShardId};

use crate::committee::{Committee, Domain};
use crate::rejection::Rejection;

/// What a signature on a split is over, after the domain.
const DIVISION: &[u8] = b"oleaph-registry split";

/// A split of `shard`'s span, in the epoch its span is in, at a key: what
/// a quorum of the shard's committee consents to before the registry
/// records it.
///
/// It names the span by its epoch, so that a consent given before an
/// earlier split never splits the shard again. Members endorse it through
/// the shard's blocks, with an [`Order::Reshape`](crate::Order::Reshape),
/// as they endorse a change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Division {
    shard: ShardId,
    epoch: oleaph_shard::Epoch,
    at: Vec<u8>,
    heirs: Committee,
}

impl Division {
    /// `shard`, whose span is in `epoch`, split at `at`, with `heirs` to
    /// decide the new shard in its first epoch.
    #[must_use]
    pub fn new(
        shard: ShardId,
        epoch: oleaph_shard::Epoch,
        at: impl Into<Vec<u8>>,
        heirs: Committee,
    ) -> Self {
        Self {
            shard,
            epoch,
            at: at.into(),
            heirs,
        }
    }

    /// The committee of the new shard's first epoch: the shard's own
    /// members, under keys of their own there.
    #[must_use]
    pub const fn heirs(&self) -> &Committee {
        &self.heirs
    }

    /// The epoch of the span it splits.
    #[must_use]
    pub const fn epoch(&self) -> oleaph_shard::Epoch {
        self.epoch
    }

    /// Checks that `committee`, which decides the shard, can hand its keys
    /// on to the heirs: that they are its members, with fresh keys for all
    /// but as many as may be faulty.
    ///
    /// # Errors
    ///
    /// [`Rejection::Stranger`] of a member that is not both's, and
    /// [`Rejection::Carried`].
    pub fn seats(&self, committee: &Committee) -> Result<(), Rejection> {
        committee.succeeded(&self.heirs)
    }

    /// The shard it splits.
    #[must_use]
    pub const fn shard(&self) -> ShardId {
        self.shard
    }

    /// The key it splits at: the first of the new shard's.
    #[must_use]
    pub fn at(&self) -> &[u8] {
        &self.at
    }

    /// Whether it splits `shard` as it is: the same shard, in the epoch
    /// of its span, at a key strictly inside the span.
    #[must_use]
    pub fn splits(&self, shard: &Shard) -> bool {
        self.shard == shard.id()
            && self.epoch == shard.epoch()
            && shard.keys().split_at(&self.at).is_some()
    }

    /// The split of the shard's span it is, with the keys from the split
    /// on under `right`.
    #[must_use]
    pub fn split(&self, right: ShardId) -> oleaph_shard::Split {
        oleaph_shard::Split::new(self.at.clone(), right, self.epoch)
    }

    /// What a member of the shard's committee, which signs in `domain`,
    /// signs to consent to it.
    #[must_use]
    pub fn statement(&self, domain: Domain) -> Vec<u8> {
        let mut bytes = [domain.as_bytes().as_slice(), DIVISION].concat();
        // Writing to a vector does not fail, and a key is shorter than a
        // `u32` counts.
        let _written = self.encode(&mut bytes);
        bytes
    }

    /// Writes the shard, `u64`, the epoch, `u64`, the key with its length,
    /// then the heirs.
    ///
    /// # Errors
    ///
    /// When `out` fails or the key is too long for its prefix.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.shard.get().to_le_bytes())?;
        out.write_all(&self.epoch.get().to_le_bytes())?;
        oleaph_codec::put_bytes(out, &self.at)?;
        self.heirs.encode(out)
    }

    /// Reads what [`Division::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early, or the heirs make no committee.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let shard = ShardId::new(reader.read()?);
        let epoch = oleaph_shard::Epoch::new(reader.read()?);
        let at = reader.bytes()?.to_vec();
        Ok(Self::new(shard, epoch, at, Committee::decode(reader)?))
    }
}

#[cfg(test)]
mod tests {
    use oleaph_consensus::NodeId;
    use oleaph_shard::ShardId;

    use super::Division;
    use crate::fixture::{self, change_to, keyed};
    use crate::rejection::Rejection;

    #[test]
    fn a_split_hands_the_new_shard_to_the_members_under_fresh_keys() {
        let now = fixture::committee();
        let seats = |heirs| {
            let epoch = oleaph_shard::Epoch::ZERO;
            Division::new(ShardId::new(7), epoch, "m", heirs).seats(&now)
        };
        assert_eq!(seats(keyed([2, 2, 2, 0])), Ok(()));
        let refused = Err(Rejection::Carried { have: 2, most: 1 });
        assert_eq!(seats(keyed([2, 2, 0, 0])), refused);
        let fewer = change_to(1, &[1, 2, 3]).committee().clone();
        assert_eq!(seats(fewer), Err(Rejection::Stranger(NodeId::new(4))));
        let other = change_to(1, &[1, 2, 3, 4, 5]).committee().clone();
        assert_eq!(seats(other), Err(Rejection::Stranger(NodeId::new(5))));
    }
}
