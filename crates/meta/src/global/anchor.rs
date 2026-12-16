//! A BFT shard's ledger, as the meta shard anchors it: members of the
//! shard's committee say in their block headers that they applied it,
//! and whoever holds more than `f` of those headers registers them.
//! Whoever comes to the shard later, or finds its members gone, has the
//! meta shard's word for a state the shard really had, and takes no
//! other committee's for an older one.

use std::io::{self, Write};

use oleaph_bft::dag::{Applied, Certificate};
use oleaph_bft::{Epoch, Height, Rejection, Vouchers};
use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::merkle::Digest;
use oleaph_shard::ShardId;

/// A shard's header [`Certificate`], to anchor in the registry.
///
/// The word of the side that bears its risk, more than `f` of the
/// shard's committee of today, is the certificate itself. With no more
/// than `f` faulty, a correct member applied the ledger, so the shard
/// decided it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnchorCertificate {
    shard: ShardId,
    certificate: Certificate,
}

impl AnchorCertificate {
    /// The ledger `certificate` certifies, of `shard`.
    #[must_use]
    pub const fn new(shard: ShardId, certificate: Certificate) -> Self {
        Self { shard, certificate }
    }

    /// The shard whose ledger it is.
    pub(super) const fn shard(&self) -> ShardId {
        self.shard
    }

    /// What the registry records of it, certified by the shard's
    /// committee of `epoch`.
    pub(super) const fn anchor(&self, epoch: Epoch) -> Anchor {
        Anchor {
            epoch,
            applied: self.certificate.applied(),
        }
    }

    /// Whether more than `f` of `committee`, the shard's of today, say
    /// they applied the ledger.
    pub(super) fn consented(&self, committee: &Vouchers) -> Result<(), Rejection> {
        self.certificate
            .verify(committee.committee(), committee.domain())
    }

    pub(super) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.shard.get().to_le_bytes())?;
        self.certificate.encode(out)
    }

    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let shard = ShardId::new(reader.read()?);
        Ok(Self::new(shard, Certificate::decode(reader)?))
    }
}

/// The last ledger of a shard that the registry anchors, and the epoch
/// of the committee that certified it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Anchor {
    epoch: Epoch,
    applied: Applied,
}

impl Anchor {
    /// The epoch of the shard's committee that certified it.
    #[must_use]
    pub const fn epoch(&self) -> Epoch {
        self.epoch
    }

    /// The ledger: the shard's height, and the attested root of its
    /// state there.
    #[must_use]
    pub const fn applied(&self) -> Applied {
        self.applied
    }

    /// Whether `later` is a ledger past this one.
    pub(super) fn before(&self, later: &Self) -> bool {
        self.applied.height() < later.applied.height()
    }

    pub(super) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.epoch.get().to_le_bytes())?;
        out.write_all(&self.applied.height().get().to_le_bytes())?;
        out.write_all(self.applied.root().as_bytes())
    }

    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let epoch = Epoch::new(reader.read()?);
        let height = Height::new(reader.read()?);
        let applied = Applied::new(height, Digest::new(reader.read()?));
        Ok(Self { epoch, applied })
    }
}
