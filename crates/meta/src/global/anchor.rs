//! A BFT shard's checkpoint, as the meta shard anchors it: the shard's
//! committee certifies its state at a height, and a member registers the
//! certificate. Whoever comes to the shard later, or finds its members
//! gone, has the meta shard's word for a state the shard really had, and
//! takes no other committee's for an older one.

use std::io::{self, Write};

use oleaph_bft::{Checkpoint, CheckpointCertificate, Epoch, Rejection, Vouchers};
use oleaph_codec::{DecodeError, Reader};
use oleaph_shard::ShardId;

/// A shard's [`CheckpointCertificate`], to anchor in the registry: the
/// consent of the side that bears its risk, a quorum of the shard's
/// committee of today, is the certificate itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnchorCertificate {
    shard: ShardId,
    certificate: CheckpointCertificate,
}

impl AnchorCertificate {
    /// The checkpoint `certificate` certifies, of `shard`.
    #[must_use]
    pub const fn new(shard: ShardId, certificate: CheckpointCertificate) -> Self {
        Self { shard, certificate }
    }

    /// The shard whose checkpoint it is.
    pub(super) const fn shard(&self) -> ShardId {
        self.shard
    }

    /// What the registry records of it, certified by the shard's
    /// committee of `epoch`.
    pub(super) const fn anchor(&self, epoch: Epoch) -> Anchor {
        Anchor {
            epoch,
            checkpoint: *self.certificate.checkpoint(),
        }
    }

    /// Whether a quorum of `committee`, the shard's of today, certifies
    /// the checkpoint.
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
        Ok(Self::new(shard, CheckpointCertificate::decode(reader)?))
    }
}

/// The last checkpoint of a shard that the registry anchors, and the
/// epoch of the committee that certified it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Anchor {
    epoch: Epoch,
    checkpoint: Checkpoint,
}

impl Anchor {
    /// The epoch of the shard's committee that certified it.
    #[must_use]
    pub const fn epoch(&self) -> Epoch {
        self.epoch
    }

    /// The checkpoint: the shard's height, and its state there.
    #[must_use]
    pub const fn checkpoint(&self) -> &Checkpoint {
        &self.checkpoint
    }

    /// Whether `later` is a checkpoint past this one.
    pub(super) fn before(&self, later: &Self) -> bool {
        self.checkpoint.height() < later.checkpoint.height()
    }

    pub(super) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.epoch.get().to_le_bytes())?;
        self.checkpoint.encode(out)
    }

    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let epoch = Epoch::new(reader.read()?);
        let checkpoint = Checkpoint::decode(reader)?;
        Ok(Self { epoch, checkpoint })
    }
}
