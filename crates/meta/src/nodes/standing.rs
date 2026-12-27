//! Where a Byzantine fault tolerant shard stands, as a registry of shards
//! keeps it.

use std::collections::BTreeMap;

use oleaph_bft::{Epoch, Rejection, Succession, Vouchers};
use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::{NodeId, Peer};

use crate::whole;

/// Where a shard stands: the epoch it is in, who vouches for it in that
/// epoch, and where they listen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Standing {
    epoch: Epoch,
    vouchers: Vouchers,
    peers: BTreeMap<NodeId, Peer>,
}

impl Standing {
    /// In `epoch`, vouched for by `vouchers`, who listen at `peers`.
    #[must_use]
    pub const fn new(epoch: Epoch, vouchers: Vouchers, peers: BTreeMap<NodeId, Peer>) -> Self {
        Self {
            epoch,
            vouchers,
            peers,
        }
    }

    /// The standing after `succession`, if a quorum of this one's
    /// committee closed its epoch so.
    pub(crate) fn after(&self, succession: &Succession) -> Result<Self, Rejection> {
        Ok(Self::new(
            succession.epoch(),
            succession.follow(&self.vouchers, self.epoch)?,
            succession.peers().collect(),
        ))
    }

    /// Where each member of the epoch's committee listens, and the key
    /// it proves itself with.
    #[must_use]
    pub const fn peers(&self) -> &BTreeMap<NodeId, Peer> {
        &self.peers
    }

    /// The epoch.
    #[must_use]
    pub const fn epoch(&self) -> Epoch {
        self.epoch
    }

    /// The committee of the epoch, and the domain it signs in.
    #[must_use]
    pub const fn vouchers(&self) -> &Vouchers {
        &self.vouchers
    }

    /// The epoch, `u64`, the vouchers, then each member's node, `u64`,
    /// and peer, in the committee's order: what the registry keeps of
    /// the shard.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = self.epoch.get().to_le_bytes().to_vec();
        // Writing to a vector does not fail, and a committee read from a
        // mutation holds fewer members than a `u32` counts.
        let _written = self.vouchers.encode(&mut bytes);
        for (node, peer) in &self.peers {
            bytes.extend_from_slice(&node.get().to_le_bytes());
            peer.encode(&mut bytes);
        }
        bytes
    }

    /// Reads what [`Standing::to_bytes`] wrote: a peer for each member
    /// of the committee.
    ///
    /// # Errors
    ///
    /// When the bytes are cut short, go on past it, or name no committee.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, DecodeError> {
        whole(bytes, Self::decode)
    }

    /// Reads what [`Standing::to_bytes`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let epoch = Epoch::new(reader.read()?);
        let vouchers = Vouchers::decode(reader)?;
        let peers = vouchers
            .committee()
            .members()
            .map(|member| read_peer(reader, member))
            .collect::<Result<_, _>>()?;
        Ok(Self::new(epoch, vouchers, peers))
    }
}

/// Reads `member`'s node, `u64`, and its peer.
fn read_peer(reader: &mut Reader<'_>, member: NodeId) -> Result<(NodeId, Peer), DecodeError> {
    if NodeId::new(reader.read()?) == member {
        Ok((member, Peer::decode(reader)?))
    } else {
        Err(DecodeError::Invalid)
    }
}
