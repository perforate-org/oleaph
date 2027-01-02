//! Who takes part in replicating a shard: node ids, and how to reach and
//! authenticate each node.

use std::fmt;
use std::net::SocketAddr;
use std::num::ParseIntError;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader, put_addr};
use oleaph_crypto::ResistantKey;

/// Identifies a node within a cluster.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct NodeId(u64);

/// Reads a bare integer, as commands and charters name a node.
impl FromStr for NodeId {
    type Err = ParseIntError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.parse().map(Self)
    }
}

impl NodeId {
    /// Wraps a raw id.
    #[must_use]
    pub const fn new(id: u64) -> Self {
        Self(id)
    }

    /// The raw id.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "n{}", self.0)
    }
}

/// How to reach a replica and how to know it is the one answering: its
/// address and the public key of its transport identity.
///
/// A peer is part of the replicated membership, so every replica learns a
/// new member's address and key from the log entry that adds it, as ICP
/// nodes learn theirs from the registry. A key a quantum computer breaks
/// names no peer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    addr: SocketAddr,
    key: ResistantKey,
}

impl Peer {
    /// The replica at `addr` that proves it holds the secret half of `key`.
    #[must_use]
    pub const fn new(addr: SocketAddr, key: ResistantKey) -> Self {
        Self { addr, key }
    }

    /// Where it listens.
    #[must_use]
    pub const fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The public key it authenticates with.
    #[must_use]
    pub const fn key(&self) -> &ResistantKey {
        &self.key
    }

    /// Appends `addr | key`, where `addr` is `4 [4] port u16` or
    /// `6 [16] port u16` and `key` is `algorithm u8 | len u32 | public key`,
    /// the algorithm as [`oleaph_crypto::Algorithm::id`] names it.
    pub fn encode(&self, out: &mut Vec<u8>) {
        put_addr(out, self.addr);
        let key = self.key.key();
        out.push(key.algorithm().id());
        // A public key is a few kilobytes at most.
        let len = u32::try_from(key.as_bytes().len()).unwrap_or(u32::MAX);
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(key.as_bytes());
    }

    /// Reads a peer written by [`Peer::encode`].
    ///
    /// # Errors
    ///
    /// When the input is not one, its key is not a valid key of its
    /// algorithm, or the algorithm is classical.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let addr = reader.read::<SocketAddr>()?;
        Ok(Self::new(addr, ResistantKey::decode(reader)?))
    }
}

impl fmt::Display for Peer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.addr, self.key)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader, put_addr};
    use oleaph_crypto::{Algorithm, NodeSecret, SigningKey};

    use super::{NodeId, Peer};

    #[test]
    fn an_id_reads_from_its_integer() {
        assert_eq!("3".parse(), Ok(NodeId::new(3)), "an integer");
        assert!("n3".parse::<NodeId>().is_err(), "nothing else");
    }

    #[test]
    fn a_peer_reads_back_unless_its_key_is_classical() {
        let addr = ([127, 0, 0, 1], 7001).into();
        let peer = Peer::new(addr, NodeSecret::from_seed([1; 32]).transport_key());
        let mut bytes = Vec::new();
        peer.encode(&mut bytes);
        assert_eq!(Peer::decode(&mut Reader::new(&bytes)), Ok(peer), "its own");
        let classical = SigningKey::from_seed(Algorithm::Ed25519, [1; 32]).verifying_key();
        let mut broken = Vec::new();
        put_addr(&mut broken, addr);
        classical.encode(&mut broken).unwrap();
        assert_eq!(
            Peer::decode(&mut Reader::new(&broken)),
            Err(DecodeError::Invalid),
            "one that a quantum computer breaks"
        );
    }
}
