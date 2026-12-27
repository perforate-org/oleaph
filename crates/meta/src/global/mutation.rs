//! The changes the registry takes, each with the signatures of the side
//! that bears its risk.

use std::io::{self, Write};

use oleaph_bft::{Certified, Change, Domain, Epoch, Signatures, Succession, Vouchers};
use oleaph_codec::{DecodeError, Reader};
use oleaph_shard::ShardId;

use super::anchor::AnchorCertificate;
use super::conveying::ConveyanceCertificate;
use super::division::DivisionCertificate;
use super::enrolment::{NodeCertificate, OperatorCertificate, PledgeCertificate};
use super::feeding::FeedingCertificate;
use super::listening::ListeningCertificate;
use super::namespace::{ClaimCertificate, Holder, LeaveCertificate, Named};
use super::region::RegionCertificate;
use super::requirement::RequirementsCertificate;

/// What a signature on a charter is over, after the domain.
const CHARTER: &[u8] = b"oleaph-registry charter";

/// The tag of a charter, as a mutation encodes.
const CHARTER_TAG: u8 = 0;
/// The tag of a committee's change.
const CHANGE_TAG: u8 = 1;
/// The tag of an operator's admission.
const OPERATOR_TAG: u8 = 2;
/// The tag of a node its operator vouches for.
const NODE_TAG: u8 = 3;
/// The tag of a namespace its operator claims.
const CLAIM_TAG: u8 = 4;
/// The tag of a shard's leave to take a namespace's word.
const LEAVE_TAG: u8 = 5;
/// The tag of where an operator's region meta listens.
const LOCATE_TAG: u8 = 6;
/// The tag of the requirements the meta shard's committee sets.
const REQUIRE_TAG: u8 = 7;
/// The tag of where a node listens, as its operator says.
const LISTEN_TAG: u8 = 8;
/// The tag of a shard's split.
const SPLIT_TAG: u8 = 9;
/// The tag of a shard's leave to take an operator's imports.
const FEED_TAG: u8 = 10;
/// The tag of an anchor.
const ANCHOR_TAG: u8 = 11;
/// The tag of a handover between two shards, to open.
const CONVEY_TAG: u8 = 12;
/// The tag of a proof that settles one.
const SETTLE_TAG: u8 = 13;
/// The tag of the key a node pledges to vote with.
const PLEDGE_TAG: u8 = 14;

/// The flag of a charter that keeps no namespace.
const UNNAMED: u8 = 0;
/// The flag of a charter that keeps a namespace.
const NAMED: u8 = 1;

/// A new BFT shard, with its first committee and where its members are,
/// and the namespace it keeps, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Charter {
    shard: ShardId,
    first: Change,
    namespace: Option<Named>,
}

impl Charter {
    /// Shard `shard`, decided by `first`'s committee from its first
    /// epoch on, keeping no namespace; or `None` unless `first` starts
    /// the first epoch.
    #[must_use]
    pub fn new(shard: ShardId, first: Change) -> Option<Self> {
        (first.epoch() == Epoch::FIRST).then_some(Self {
            shard,
            first,
            namespace: None,
        })
    }

    /// The same charter, whose shard keeps `namespace`.
    #[must_use]
    pub fn keeping(self, namespace: Named) -> Self {
        Self {
            namespace: Some(namespace),
            ..self
        }
    }

    /// The namespace the shard keeps, if any.
    #[must_use]
    pub const fn namespace(&self) -> Option<&Named> {
        self.namespace.as_ref()
    }

    /// The namespace the shard keeps, if any, with the shard as its
    /// holder.
    pub(super) fn holding(&self) -> Option<(&Named, Holder)> {
        self.namespace
            .as_ref()
            .map(|namespace| (namespace, Holder::Shard(self.shard)))
    }

    /// The shard it charters.
    #[must_use]
    pub const fn shard(&self) -> ShardId {
        self.shard
    }

    /// Its first committee, and where the members are.
    #[must_use]
    pub const fn first(&self) -> &Change {
        &self.first
    }

    /// Who vouches for the shard in its first epoch.
    #[must_use]
    pub fn vouchers(&self) -> Vouchers {
        Vouchers::first(self.shard, &self.first)
    }

    /// What a member of a committee that signs in `domain` signs to
    /// consent to it.
    #[must_use]
    pub fn statement(&self, domain: Domain) -> Vec<u8> {
        let mut bytes = [domain.as_bytes().as_slice(), CHARTER].concat();
        // Writing to a vector does not fail, and a committee holds fewer
        // members than a `u32` counts.
        let _written = self.encode(&mut bytes);
        bytes
    }

    /// Writes the shard, `u64`, the first change, then a flag, and the
    /// namespace after it if there is one.
    fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.shard.get().to_le_bytes())?;
        self.first.encode(out)?;
        match &self.namespace {
            None => out.write_all(&[UNNAMED]),
            Some(namespace) => {
                out.write_all(&[NAMED])?;
                namespace.encode(out)
            }
        }
    }

    /// Reads what [`Charter::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let shard = ShardId::new(reader.read()?);
        let charter = Self::new(shard, Change::decode(reader)?).ok_or(DecodeError::Invalid)?;
        match reader.read::<u8>()? {
            UNNAMED => Ok(charter),
            NAMED => Ok(charter.keeping(Named::decode(reader)?)),
            flag => Err(DecodeError::Tag(flag)),
        }
    }
}

/// A [`Charter`] with the consent of both sides that bear its risk.
///
/// They are a quorum of the meta shard's committee of today, which
/// vouches for the shard to everyone who follows the registry, and all of
/// the first committee, which is to decide it: each member says itself, by
/// the key it is enrolled under, which key it votes with there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CharterCertificate {
    charter: Charter,
    by_meta: Signatures,
    by_members: Signatures,
}

impl CharterCertificate {
    /// `charter`, with the signatures of members of the meta shard's
    /// committee in its domain, and of all of the first committee, by the
    /// keys they are enrolled under, in the new shard's.
    #[must_use]
    pub const fn new(charter: Charter, by_meta: Signatures, by_members: Signatures) -> Self {
        Self {
            charter,
            by_meta,
            by_members,
        }
    }

    /// The charter.
    #[must_use]
    pub const fn charter(&self) -> &Charter {
        &self.charter
    }

    /// The signatures of the meta shard's committee.
    #[must_use]
    pub const fn by_meta(&self) -> &Signatures {
        &self.by_meta
    }

    /// The signatures of the first committee.
    #[must_use]
    pub const fn by_members(&self) -> &Signatures {
        &self.by_members
    }

    fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.charter.encode(out)?;
        self.by_meta.encode(out)?;
        self.by_members.encode(out)
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let charter = Charter::decode(reader)?;
        let by_meta = Signatures::decode(reader)?;
        let by_members = Signatures::decode(reader)?;
        Ok(Self::new(charter, by_meta, by_members))
    }
}

/// A change to the registry, as a client signs it into the meta shard.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Mutation {
    /// Charters a new shard.
    Charter(CharterCertificate),
    /// Hands `shard` on to the committee that `succession` starts, on
    /// the word of a quorum of its committee of today that its epoch ended
    /// so: a change it consented to it may never have made.
    Change {
        /// The shard.
        shard: ShardId,
        /// The change, and who closed the epoch before with it.
        succession: Succession,
    },
    /// Admits an operator, with the consent of a quorum of the meta
    /// shard's committee of today and of the operator.
    Operator(OperatorCertificate),
    /// Records a node its operator vouches for.
    Node(NodeCertificate),
    /// Records a crash fault tolerant namespace its operator claims.
    Claim(ClaimCertificate),
    /// Has a shard take a namespace's word, with the consent of a quorum
    /// of its committee of today and of the namespace's operator.
    Leave(LeaveCertificate),
    /// Records where an operator's region meta listens, as the operator
    /// says.
    Locate(RegionCertificate),
    /// Sets what the registry requires of a committee's members, with
    /// the consent of a quorum of the meta shard's committee of today.
    Require(RequirementsCertificate),
    /// Records where a node listens, as its operator says.
    Listen(ListeningCertificate),
    /// Splits a shard's span, with the consent of a quorum of its
    /// committee of today, and hands the keys from the split on to a new
    /// shard.
    Split(DivisionCertificate),
    /// Lets an operator import a crash fault tolerant namespace's keys
    /// into a span of a shard, with the consent of a quorum of the
    /// shard's committee of today.
    Feed(FeedingCertificate),
    /// Anchors a shard's ledger, which more than `f` of its committee of
    /// today say they applied.
    Anchor(AnchorCertificate),
    /// Opens a handover of keys between two shards of a namespace, with
    /// the consent of a quorum of each one's committee of today.
    Convey(ConveyanceCertificate),
    /// Settles the open handover a shard is to give keys by, as this proof
    /// of the shard's state shows: made, or never to be.
    Settle(Box<Certified>),
    /// Records the key a node votes with where it is seated next, as the
    /// node says.
    Pledge(PledgeCertificate),
}

impl Mutation {
    /// The bytes of it, as a command to the meta shard.
    ///
    /// # Errors
    ///
    /// When a part is too long for its prefix.
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        match self {
            Self::Charter(certificate) => {
                out.push(CHARTER_TAG);
                certificate.encode(&mut out)?;
            }
            Self::Change { shard, succession } => {
                out.push(CHANGE_TAG);
                out.write_all(&shard.get().to_le_bytes())?;
                succession.encode(&mut out)?;
            }
            Self::Operator(certificate) => {
                out.push(OPERATOR_TAG);
                certificate.encode(&mut out)?;
            }
            Self::Node(certificate) => {
                out.push(NODE_TAG);
                certificate.encode(&mut out)?;
            }
            Self::Claim(certificate) => {
                out.push(CLAIM_TAG);
                certificate.encode(&mut out)?;
            }
            Self::Leave(certificate) => {
                out.push(LEAVE_TAG);
                certificate.encode(&mut out)?;
            }
            Self::Locate(certificate) => {
                out.push(LOCATE_TAG);
                certificate.encode(&mut out)?;
            }
            Self::Require(certificate) => {
                out.push(REQUIRE_TAG);
                certificate.encode(&mut out)?;
            }
            Self::Listen(certificate) => {
                out.push(LISTEN_TAG);
                certificate.encode(&mut out)?;
            }
            Self::Split(certificate) => {
                out.push(SPLIT_TAG);
                certificate.encode(&mut out)?;
            }
            Self::Feed(certificate) => {
                out.push(FEED_TAG);
                certificate.encode(&mut out)?;
            }
            Self::Anchor(certificate) => {
                out.push(ANCHOR_TAG);
                certificate.encode(&mut out)?;
            }
            Self::Convey(certificate) => {
                out.push(CONVEY_TAG);
                certificate.encode(&mut out)?;
            }
            Self::Settle(giver) => {
                out.push(SETTLE_TAG);
                giver.encode(&mut out)?;
            }
            Self::Pledge(certificate) => {
                out.push(PLEDGE_TAG);
                certificate.encode(&mut out)?;
            }
        }
        Ok(out)
    }

    /// Reads what [`Mutation::encode`] wrote, all of `bytes`.
    ///
    /// # Errors
    ///
    /// When the bytes end early or run on, name no mutation, or a part
    /// does not parse.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let mutation = match reader.read::<u8>()? {
            CHARTER_TAG => Self::Charter(CharterCertificate::decode(&mut reader)?),
            CHANGE_TAG => Self::Change {
                shard: ShardId::new(reader.read()?),
                succession: Succession::decode(&mut reader)?,
            },
            OPERATOR_TAG => Self::Operator(OperatorCertificate::decode(&mut reader)?),
            NODE_TAG => Self::Node(NodeCertificate::decode(&mut reader)?),
            CLAIM_TAG => Self::Claim(ClaimCertificate::decode(&mut reader)?),
            LEAVE_TAG => Self::Leave(LeaveCertificate::decode(&mut reader)?),
            LOCATE_TAG => Self::Locate(RegionCertificate::decode(&mut reader)?),
            REQUIRE_TAG => Self::Require(RequirementsCertificate::decode(&mut reader)?),
            LISTEN_TAG => Self::Listen(ListeningCertificate::decode(&mut reader)?),
            SPLIT_TAG => Self::Split(DivisionCertificate::decode(&mut reader)?),
            FEED_TAG => Self::Feed(FeedingCertificate::decode(&mut reader)?),
            ANCHOR_TAG => Self::Anchor(AnchorCertificate::decode(&mut reader)?),
            CONVEY_TAG => Self::Convey(ConveyanceCertificate::decode(&mut reader)?),
            SETTLE_TAG => Self::Settle(Box::new(Certified::decode(&mut reader)?)),
            PLEDGE_TAG => Self::Pledge(PledgeCertificate::decode(&mut reader)?),
            tag => return Err(DecodeError::Tag(tag)),
        };
        reader.finish()?;
        Ok(mutation)
    }
}
