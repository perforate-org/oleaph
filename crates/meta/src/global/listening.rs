//! Where a recorded node listens, as its operator says, so that a
//! committee that seats it in a member's place can name it in the
//! change, which carries where every member listens.
//!
//! The operator signs it alone, as it does its node, and says it anew as
//! the node moves: each word has a greater serial than the one before it,
//! so that an old one is not played again.

use std::io::{self, Write};

use oleaph_bft::{Committee, Domain};
use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::{NodeId, Peer};
use oleaph_crypto::{DualKey, DualSignature};

/// What a signature on where a node listens is over, after the domain.
const LISTENING: &[u8] = b"oleaph-registry listening";

/// Where node `node` listens, as its operator's `serial`th word on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listening {
    node: NodeId,
    serial: u64,
    peer: Peer,
}

impl Listening {
    /// Node `node` listens as `peer` says, by its operator's `serial`th
    /// word.
    #[must_use]
    pub const fn new(node: NodeId, serial: u64, peer: Peer) -> Self {
        Self { node, serial, peer }
    }

    /// The node.
    #[must_use]
    pub const fn node(&self) -> NodeId {
        self.node
    }

    /// Which word of its operator's it is.
    #[must_use]
    pub const fn serial(&self) -> u64 {
        self.serial
    }

    /// Where the node listens, and the key it answers with.
    #[must_use]
    pub const fn peer(&self) -> &Peer {
        &self.peer
    }

    /// What the node's operator signs to say it, in `domain`.
    #[must_use]
    pub fn statement(&self, domain: Domain) -> Vec<u8> {
        let mut bytes = [domain.as_bytes().as_slice(), LISTENING].concat();
        // Writing to a vector does not fail.
        let _written = self.encode(&mut bytes);
        bytes
    }

    /// Writes the node, `u64`, the serial, `u64`, then the peer.
    pub(super) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.node.get().to_le_bytes())?;
        out.write_all(&self.serial.to_le_bytes())?;
        let mut peer = Vec::new();
        self.peer.encode(&mut peer);
        out.write_all(&peer)
    }

    /// Reads what [`Listening::encode`] wrote.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let node = NodeId::new(reader.read()?);
        let serial = reader.read()?;
        Ok(Self::new(node, serial, Peer::decode(reader)?))
    }
}

/// A [`Listening`] the node's operator signs, in the meta shard's domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListeningCertificate {
    listening: Listening,
    by_operator: DualSignature,
}

impl ListeningCertificate {
    /// `listening`, with `by_operator`, the node's operator's signature on
    /// [`Listening::statement`] in the meta shard's domain.
    #[must_use]
    pub const fn new(listening: Listening, by_operator: DualSignature) -> Self {
        Self {
            listening,
            by_operator,
        }
    }

    /// Which node it places, and which word of its operator's it is.
    pub(super) const fn subject(&self) -> (NodeId, u64) {
        (self.listening.node, self.listening.serial)
    }

    /// Where the node listens, as the registry records it, if its
    /// operator, whose key is `key`, signed it in `domain`.
    pub(super) fn vouched(&self, key: &DualKey, domain: Domain) -> Option<Vec<u8>> {
        if !key.verify(&self.listening.statement(domain), &self.by_operator) {
            return None;
        }
        let mut bytes = Vec::new();
        // Writing to a vector does not fail.
        let _written = self.listening.encode(&mut bytes);
        Some(bytes)
    }

    pub(super) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.listening.encode(out)?;
        self.by_operator.encode(out)
    }

    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let listening = Listening::decode(reader)?;
        let by_operator = DualSignature::decode(reader)?;
        Ok(Self::new(listening, by_operator))
    }
}

/// The node to seat in a member's place, and the committee with it
/// seated there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Successor {
    committee: Committee,
    listening: Listening,
}

impl Successor {
    /// `committee`, with the node `listening` places seated in it.
    pub(super) const fn new(committee: Committee, listening: Listening) -> Self {
        Self {
            committee,
            listening,
        }
    }

    /// The committee with the node seated.
    #[must_use]
    pub const fn committee(&self) -> &Committee {
        &self.committee
    }

    /// Where the node listens, as its operator says.
    #[must_use]
    pub const fn listening(&self) -> &Listening {
        &self.listening
    }
}
