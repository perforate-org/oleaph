//! What a shard's committee consents to besides its own change: that its
//! shard's span is split, that keys of it go to another shard or come from
//! one, or that a shard is founded beside it.
//!
//! Members endorse each through their shard's blocks, and a registry or a
//! directory makes it on a quorum's word ([`Consented`]).

use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_shard::{Shard, ShardId};

use super::conveyance::Conveyance;
use super::division::Division;
use super::founding::Founding;
use crate::committee::{Committee, Domain, Endorsement, Signatures, Vouchers};
use crate::rejection::Rejection;

/// The tag of a split.
const SPLIT: u8 = 0;
/// The tag of a conveyance.
const CONVEY: u8 = 1;
/// The tag of a founding.
const FOUND: u8 = 2;

/// A change of a shard's span, or a shard founded beside it, which a
/// registry or a directory makes with the consent of the shard's committee.
///
/// Members endorse one through the shard's blocks, with an
/// [`Order::Reshape`](crate::Order::Reshape), as they endorse a change of
/// the committee.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reshaping {
    /// A split of the span.
    Split(Division),
    /// A handover of keys the shard is to give or take.
    Convey(Conveyance),
    /// A shard founded beside it, which leaves its span as it is.
    Found(Founding),
}

impl Reshaping {
    /// Whether it changes `shard`, as it is: one consented to before the
    /// shard's span last changed does not.
    #[must_use]
    pub fn reshapes(&self, shard: &Shard) -> bool {
        match self {
            Self::Split(division) => division.splits(shard),
            Self::Convey(conveyance) => conveyance.way(shard).is_some(),
            Self::Found(founding) => founding.beside() == shard.id(),
        }
    }

    /// Whether it is of `shard`, whatever its span.
    #[must_use]
    pub fn concerns(&self, shard: ShardId) -> bool {
        match self {
            Self::Split(division) => division.shard() == shard,
            Self::Convey(conveyance) => [conveyance.giver(), conveyance.taker()].contains(&shard),
            Self::Found(founding) => founding.beside() == shard,
        }
    }

    /// What a member of the shard's committee, which signs in `domain`,
    /// signs to consent to it.
    #[must_use]
    pub fn statement(&self, domain: Domain) -> Vec<u8> {
        match self {
            Self::Split(division) => division.statement(domain),
            Self::Convey(conveyance) => conveyance.statement(domain),
            Self::Found(founding) => founding.statement(domain),
        }
    }

    /// Checks that the signer of `endorsement`, a member of `committee`,
    /// consents to it in `domain`.
    ///
    /// # Errors
    ///
    /// When the signer is not a member, or the signature is not its.
    pub fn endorsed(
        &self,
        endorsement: &Endorsement,
        committee: &Committee,
        domain: Domain,
    ) -> Result<(), Rejection> {
        committee.check(
            endorsement.signer(),
            &self.statement(domain),
            endorsement.signature(),
        )
    }

    /// Writes a tag, 0 to 2, then the split, the conveyance or the founding.
    ///
    /// # Errors
    ///
    /// When `out` fails or a key is too long for its prefix.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        match self {
            Self::Split(division) => {
                out.write_all(&[SPLIT])?;
                division.encode(out)
            }
            Self::Convey(conveyance) => {
                out.write_all(&[CONVEY])?;
                conveyance.encode(out)
            }
            Self::Found(founding) => {
                out.write_all(&[FOUND])?;
                founding.encode(out)
            }
        }
    }

    /// Reads what [`Reshaping::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early, or the tag or the span is none.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            SPLIT => Ok(Self::Split(Division::decode(reader)?)),
            CONVEY => Ok(Self::Convey(Conveyance::decode(reader)?)),
            FOUND => Ok(Self::Found(Founding::decode(reader)?)),
            tag => Err(DecodeError::Tag(tag)),
        }
    }
}

/// A [`Reshaping`] with members' signatures on it: what the registry takes
/// to make it, once they are a quorum of the shard's committee.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Consented {
    reshaping: Reshaping,
    signatures: Signatures,
}

impl Consented {
    /// `reshaping`, with `signatures` on its statement.
    #[must_use]
    pub const fn new(reshaping: Reshaping, signatures: Signatures) -> Self {
        Self {
            reshaping,
            signatures,
        }
    }

    /// What they consent to, and their signatures, if it is of `shard`
    /// and they are a quorum of `vouchers`' committee, in its domain.
    #[must_use]
    pub fn open(self, shard: ShardId, vouchers: &Vouchers) -> Option<(Reshaping, Signatures)> {
        let statement = self.reshaping.statement(vouchers.domain());
        let signed = self.signatures.verify(vouchers.committee(), &statement);
        let theirs = self.reshaping.concerns(shard) && signed.is_ok();
        theirs.then_some((self.reshaping, self.signatures))
    }

    /// Writes the reshaping, then the signatures.
    ///
    /// # Errors
    ///
    /// When `out` fails or a key is too long for its prefix.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.reshaping.encode(out)?;
        self.signatures.encode(out)
    }

    /// Reads what [`Consented::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early, or a part does not parse.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let reshaping = Reshaping::decode(reader)?;
        Ok(Self::new(reshaping, Signatures::decode(reader)?))
    }
}
