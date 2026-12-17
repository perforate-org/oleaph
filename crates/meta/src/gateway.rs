//! Where each node serves Redis clients, so that a gateway can send a
//! client to the node that leads a key's shard, as a node of a Redis
//! Cluster sends it with `MOVED`.
//!
//! The meta shard records a node that serves Redis clients under
//! `gateway/<node u64 BE>`, with where it listens as the value, written
//! as [`put_addr`] lays an address out. Each such node [`announce`]s it
//! with its heartbeat.
//!
//! [`announce`]: crate::announce

use std::net::SocketAddr;

use oleaph_codec::{DecodeError, Reader, put_addr};
use oleaph_consensus::NodeId;

/// The prefix of every gateway's key.
pub(crate) const GATEWAYS: &[u8] = b"gateway/";
/// The first key after every gateway's.
pub(crate) const GATEWAYS_END: &[u8] = b"gateway0";

/// A node that serves Redis clients, and where.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gateway {
    node: NodeId,
    addr: SocketAddr,
}

impl Gateway {
    /// `node` serves Redis clients at `addr`.
    #[must_use]
    pub const fn new(node: NodeId, addr: SocketAddr) -> Self {
        Self { node, addr }
    }

    /// `node` serves Redis clients at `redis`. A node that listens on every
    /// address is reached at the address its peers reach it at, `peers`,
    /// on the same port.
    #[must_use]
    pub const fn serving(node: NodeId, redis: SocketAddr, peers: SocketAddr) -> Self {
        let addr = if redis.ip().is_unspecified() {
            SocketAddr::new(peers.ip(), redis.port())
        } else {
            redis
        };
        Self { node, addr }
    }

    /// The node.
    #[must_use]
    pub const fn node(&self) -> NodeId {
        self.node
    }

    /// Where it serves Redis clients.
    #[must_use]
    pub const fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The key of its record.
    pub(crate) fn key(&self) -> Vec<u8> {
        [GATEWAYS, &self.node.get().to_be_bytes()].concat()
    }

    /// The value of its record: where it listens.
    pub(crate) fn value(&self) -> Vec<u8> {
        let mut out = Vec::new();
        put_addr(&mut out, self.addr);
        out
    }

    /// The gateway the record `key`, `value` holds.
    pub(crate) fn from_record(key: &[u8], value: &[u8]) -> Result<Self, DecodeError> {
        let id = key.strip_prefix(GATEWAYS).ok_or(DecodeError::Invalid)?;
        let id: [u8; 8] = id.try_into().map_err(|_| DecodeError::Invalid)?;
        let mut reader = Reader::new(value);
        let addr = reader.read::<SocketAddr>()?;
        reader.finish()?;
        Ok(Self::new(NodeId::new(u64::from_be_bytes(id)), addr))
    }

    /// Writes it as `node u64 | addr`.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.node.get().to_le_bytes());
        put_addr(out, self.addr);
    }

    /// Reads what [`Gateway::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let node = NodeId::new(reader.read()?);
        Ok(Self::new(node, reader.read::<SocketAddr>()?))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_consensus::NodeId;
    use proptest::prelude::*;

    use super::{GATEWAYS, GATEWAYS_END, Gateway};

    pub(crate) fn gateways() -> impl Strategy<Value = Gateway> {
        // An address as a node listens at: no IPv6 scope or flow.
        (any::<u64>(), any::<std::net::IpAddr>(), any::<u16>()).prop_map(|(node, ip, port)| {
            Gateway::new(NodeId::new(node), std::net::SocketAddr::new(ip, port))
        })
    }

    #[test]
    fn a_gateway_on_every_address_is_reached_where_its_node_listens() {
        let node = NodeId::new(1);
        let peers = "10.0.0.2:7001".parse().unwrap();
        let at = |redis: &str| Gateway::serving(node, redis.parse().unwrap(), peers).addr();
        assert_eq!(
            at("127.0.0.1:6379"),
            "127.0.0.1:6379".parse().unwrap(),
            "an address of its own"
        );
        assert_eq!(
            at("0.0.0.0:6379"),
            "10.0.0.2:6379".parse().unwrap(),
            "every address"
        );
        assert_eq!(
            at("[::]:6380"),
            "10.0.0.2:6380".parse().unwrap(),
            "every address of IPv6"
        );
    }

    #[test]
    fn a_record_names_its_node_and_where_it_listens() {
        let gateway = Gateway::new(NodeId::new(2), "127.0.0.1:6380".parse().unwrap());
        assert_eq!(gateway.key(), b"gateway/\0\0\0\0\0\0\0\x02");
        assert!(gateway.key().as_slice() >= GATEWAYS && gateway.key().as_slice() < GATEWAYS_END);
        assert_eq!(gateway.node(), NodeId::new(2));
        assert_eq!(gateway.addr().port(), 6380);
        assert_eq!(
            Gateway::from_record(&gateway.key(), &gateway.value()),
            Ok(gateway)
        );
        assert_eq!(
            Gateway::from_record(b"gateway/\x02", &gateway.value()),
            Err(DecodeError::Invalid),
            "a short id"
        );
        assert_eq!(
            Gateway::from_record(b"shard/\0\0\0\0\0\0\0\x02", &gateway.value()),
            Err(DecodeError::Invalid),
            "another record"
        );
        let longer = [gateway.value().as_slice(), &[0]].concat();
        assert_eq!(
            Gateway::from_record(&gateway.key(), &longer),
            Err(DecodeError::Trailing),
            "trailing"
        );
    }

    proptest! {
        #[test]
        fn gateways_roundtrip(gateway in gateways()) {
            let mut out = Vec::new();
            gateway.encode(&mut out);
            let mut reader = Reader::new(&out);
            prop_assert_eq!(Gateway::decode(&mut reader), Ok(gateway));
            prop_assert_eq!(reader.finish(), Ok(()));
            prop_assert_eq!(Gateway::from_record(&gateway.key(), &gateway.value()), Ok(gateway));
        }
    }
}
