//! A shard that the committee of another founds beside it.

use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_shard::ShardId;

use crate::committee::{Committee, Domain};
use crate::rejection::Rejection;

/// What a signature on a founding is over, after the domain.
const FOUNDING: &[u8] = b"oleaph-directory founding";

/// A shard that the committee of another founds beside it, empty.
///
/// The directory that places namespaces on both asks it to, and tells of the
/// new shard once a quorum of that committee consented to this. It names the
/// directory's ask by its round, so that a consent to an earlier one founds
/// nothing later. Members endorse it through their shard's blocks, as they
/// endorse a [`Division`](super::Division).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Founding {
    beside: ShardId,
    round: u64,
    shard: ShardId,
    heirs: Committee,
}

impl Founding {
    /// `shard`, founded by the committee of the shard `beside`, as it was
    /// asked in `round`, with `heirs` to decide it in its first epoch.
    #[must_use]
    pub const fn new((shard, beside): (ShardId, ShardId), round: u64, heirs: Committee) -> Self {
        Self {
            beside,
            round,
            shard,
            heirs,
        }
    }

    /// The shard whose committee founds it.
    #[must_use]
    pub const fn beside(&self) -> ShardId {
        self.beside
    }

    /// Which ask of the directory it answers.
    #[must_use]
    pub const fn round(&self) -> u64 {
        self.round
    }

    /// The new shard.
    #[must_use]
    pub const fn shard(&self) -> ShardId {
        self.shard
    }

    /// The committee of the new shard's first epoch: the members of the one
    /// that founds it, under keys of their own there.
    #[must_use]
    pub const fn heirs(&self) -> &Committee {
        &self.heirs
    }

    /// Checks that `committee` can hand the new shard to the heirs, as
    /// [`Division::seats`](super::Division::seats) does.
    ///
    /// # Errors
    ///
    /// As [`Division::seats`](super::Division::seats).
    pub fn seats(&self, committee: &Committee) -> Result<(), Rejection> {
        committee.succeeded(&self.heirs)
    }

    /// What a member of the committee that founds it, which signs in
    /// `domain`, signs to consent to it.
    #[must_use]
    pub(super) fn statement(&self, domain: Domain) -> Vec<u8> {
        let mut bytes = [domain.as_bytes().as_slice(), FOUNDING].concat();
        // Writing to a vector does not fail.
        let _written = self.encode(&mut bytes);
        bytes
    }

    /// Writes the shard it is beside, the round and the new shard, `u64`
    /// each, then the heirs.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.beside.get().to_le_bytes())?;
        out.write_all(&self.round.to_le_bytes())?;
        out.write_all(&self.shard.get().to_le_bytes())?;
        self.heirs.encode(out)
    }

    /// Reads what [`Founding::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early, or the heirs make no committee.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let beside = ShardId::new(reader.read()?);
        let round = reader.read()?;
        let shard = ShardId::new(reader.read()?);
        Ok(Self::new(
            (shard, beside),
            round,
            Committee::decode(reader)?,
        ))
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::Reader;
    use oleaph_consensus::NodeId;
    use oleaph_shard::{NamespaceId, Shard, ShardId};

    use super::Founding;
    use crate::committee::{Committee, Domain};
    use crate::fixture::{DOMAIN, change_to, committee, heirs};
    use crate::order::Reshaping;
    use crate::rejection::Rejection;

    const NEW: ShardId = ShardId::new(9);
    const BESIDE: ShardId = ShardId::new(7);

    fn founding(heirs: Committee) -> Founding {
        Founding::new((NEW, BESIDE), 3, heirs)
    }

    #[test]
    fn a_founding_hands_the_new_shard_to_the_members_under_fresh_keys() {
        let seats = |heirs| founding(heirs).seats(&committee());
        assert_eq!(seats(heirs()), Ok(()));
        let refused = Err(Rejection::Carried { have: 4, most: 1 });
        assert_eq!(seats(committee()), refused);
        let fewer = change_to(1, &[1, 2, 3]).committee().clone();
        assert_eq!(seats(fewer), Err(Rejection::Stranger(NodeId::new(4))));
    }

    #[test]
    fn a_consent_to_a_founding_is_to_that_one_in_that_domain() {
        let consent = founding(heirs()).statement(DOMAIN);
        assert_eq!(consent, founding(heirs()).statement(DOMAIN));
        let others = [
            founding(committee()),
            Founding::new((NEW, BESIDE), 4, heirs()),
            Founding::new((BESIDE, NEW), 3, heirs()),
        ];
        for other in others {
            assert_ne!(consent, other.statement(DOMAIN), "{other:?}");
        }
        let elsewhere = founding(heirs()).statement(Domain::new([3; 32]));
        assert_ne!(consent, elsewhere, "another domain");
    }

    #[test]
    fn a_founding_is_of_the_shard_it_is_beside() {
        let found = Reshaping::Found(founding(heirs()));
        let whole = |shard| Shard::whole(NamespaceId::DEFAULT, shard);
        assert!(found.reshapes(&whole(BESIDE)) && !found.reshapes(&whole(NEW)));
        assert!(found.concerns(BESIDE) && !found.concerns(NEW));
        let mut bytes = Vec::new();
        found.encode(&mut bytes).unwrap();
        assert_eq!(Reshaping::decode(&mut Reader::new(&bytes)), Ok(found));
    }
}
