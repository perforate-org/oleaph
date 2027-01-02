//! The nodes that serve Redis clients, as the meta shard records them.
//!
//! It records each under `gateway/<node u64 BE>`, with where clients reach it
//! as the value, so that a gateway can send a client to the node that leads a
//! key's shard, as a node of a Redis Cluster sends it with `MOVED`. Over TLS a
//! client checks that the certificate is of where it was sent, and most name
//! no address: so a node may say what it is called too.

use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader, put_addr, put_bytes};
use oleaph_consensus::NodeId;

/// The name of a host in the domain name system: words of letters, digits and
/// `-`, with dots between them.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HostName(String);

/// The most bytes that one has.
const MOST_IN_NAME: usize = 253;

/// The most that one of its words has.
const MOST_IN_WORD: usize = 63;

/// A text is no name of a host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("it is no name of a host")]
#[non_exhaustive]
pub struct NoHostName;

impl HostName {
    /// It, as it is written.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for HostName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for HostName {
    type Err = NoHostName;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let is_word = |word: &str| {
            let is_plain = |sign: u8| sign.is_ascii_alphanumeric() || sign == b'-';
            (1..=MOST_IN_WORD).contains(&word.len())
                && word.bytes().all(is_plain)
                && !word.starts_with('-')
                && !word.ends_with('-')
        };
        let is_name = text.len() <= MOST_IN_NAME && text.split('.').all(is_word);
        is_name.then(|| Self(text.to_owned())).ok_or(NoHostName)
    }
}

/// The prefix of every gateway's key.
pub(crate) const GATEWAYS: &[u8] = b"gateway/";
/// The first key after every gateway's.
pub(crate) const GATEWAYS_END: &[u8] = b"gateway0";

/// A node that serves Redis clients, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gateway {
    node: NodeId,
    addr: SocketAddr,
    /// What it is called where its certificate names no address.
    host: Option<HostName>,
}

impl Gateway {
    /// `node` serves Redis clients at `addr`.
    #[must_use]
    pub const fn new(node: NodeId, addr: SocketAddr) -> Self {
        Self {
            node,
            addr,
            host: None,
        }
    }

    /// The same, which clients are to reach by the name `host`, if it has one.
    #[must_use]
    pub fn called(self, host: Option<HostName>) -> Self {
        Self { host, ..self }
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
        Self::new(node, addr)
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

    /// The name that clients are to reach it by, if it has one.
    #[must_use]
    pub const fn host(&self) -> Option<&HostName> {
        self.host.as_ref()
    }

    /// The key of its record.
    pub(crate) fn key(&self) -> Vec<u8> {
        [GATEWAYS, &self.node.get().to_be_bytes()].concat()
    }

    /// The value of its record: where it listens, and its name.
    pub(crate) fn value(&self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        self.put_place(&mut out)?;
        Ok(out)
    }

    /// Writes where it is reached as `addr | name`, where no name is an empty
    /// one.
    fn put_place(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_addr(out, self.addr);
        let host = self.host.as_ref().map_or("", HostName::as_str);
        put_bytes(out, host.as_bytes())
    }

    /// `node` where the front of `reader` says that it is reached.
    fn read_place(node: NodeId, reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let gateway = Self::new(node, reader.read::<SocketAddr>()?);
        let host = match reader.bytes()? {
            [] => None,
            host => {
                let host = str::from_utf8(host).ok().and_then(|host| host.parse().ok());
                Some(host.ok_or(DecodeError::Invalid)?)
            }
        };
        Ok(gateway.called(host))
    }

    /// The gateway the record `key`, `value` holds.
    pub(crate) fn from_record(key: &[u8], value: &[u8]) -> Result<Self, DecodeError> {
        let id = key.strip_prefix(GATEWAYS).ok_or(DecodeError::Invalid)?;
        let id: [u8; 8] = id.try_into().map_err(|_| DecodeError::Invalid)?;
        let mut reader = Reader::new(value);
        let gateway = Self::read_place(NodeId::new(u64::from_be_bytes(id)), &mut reader)?;
        reader.finish()?;
        Ok(gateway)
    }

    /// Writes it as `node u64 | addr | name`.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.node.get().to_le_bytes());
        self.put_place(out)
    }

    /// Reads what [`Gateway::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let node = NodeId::new(reader.read()?);
        Self::read_place(node, reader)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::net::{IpAddr, SocketAddr};

    use oleaph_codec::{DecodeError, Reader};
    use oleaph_consensus::NodeId;
    use proptest::prelude::*;

    use super::{GATEWAYS, GATEWAYS_END, Gateway, HostName, NoHostName};

    #[test]
    fn a_host_has_a_name_of_plain_words() {
        let long = "a".repeat(63);
        let longest = [long.as_str(), &long, &long, &"b".repeat(61)].join(".");
        assert_eq!(longest.len(), 253);
        for name in ["db", "n1.db.example", "0-a.b--c", &long, &longest] {
            let host: HostName = name.parse().unwrap();
            assert_eq!(host.to_string(), name);
        }
        let past = format!("{longest}b");
        let wide = format!("{long}a");
        for none in [
            "", ".", "a.", ".a", "a..b", "-a", "a-", "a.b-", "a b", "a:1", "a_b", "\u{e9}", &wide,
            &past,
        ] {
            assert_eq!(none.parse::<HostName>(), Err(NoHostName), "{none}");
        }
    }

    #[test]
    fn a_record_with_no_name_of_a_host_is_none() {
        let gateway = Gateway::new(NodeId::new(2), "127.0.0.1:6380".parse().unwrap());
        let named = gateway.clone().called(Some("db".parse().unwrap()));
        assert_eq!(named.host().map(HostName::as_str), Some("db"));
        assert_ne!(named.value().unwrap(), gateway.value().unwrap());
        let mut value = named.value().unwrap();
        *value.last_mut().unwrap() = b' ';
        assert_eq!(
            Gateway::from_record(&named.key(), &value),
            Err(DecodeError::Invalid)
        );
    }

    pub(crate) fn gateways() -> impl Strategy<Value = Gateway> {
        // An address as a node listens at: no IPv6 scope or flow.
        let addr = (any::<IpAddr>(), any::<u16>()).prop_map(SocketAddr::from);
        let host = proptest::option::of("[a-z0-9]{1,9}(\\.[a-z][a-z-]{0,8}[a-z]){0,3}");
        (any::<u64>(), addr, host).prop_map(|(node, addr, host)| {
            let host = host.map(|host| host.parse().unwrap());
            Gateway::new(NodeId::new(node), addr).called(host)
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
        let value = gateway.value().unwrap();
        assert_eq!(gateway.key(), b"gateway/\0\0\0\0\0\0\0\x02");
        assert!(gateway.key().as_slice() >= GATEWAYS && gateway.key().as_slice() < GATEWAYS_END);
        assert_eq!(gateway.node(), NodeId::new(2));
        assert_eq!(gateway.addr().port(), 6380);
        assert_eq!(
            Gateway::from_record(&gateway.key(), &value),
            Ok(gateway.clone())
        );
        assert_eq!(
            Gateway::from_record(b"gateway/\x02", &value),
            Err(DecodeError::Invalid),
            "a short id"
        );
        assert_eq!(
            Gateway::from_record(b"shard/\0\0\0\0\0\0\0\x02", &value),
            Err(DecodeError::Invalid),
            "another record"
        );
        let longer = [value.as_slice(), &[0]].concat();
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
            gateway.encode(&mut out).unwrap();
            let value = gateway.value().unwrap();
            let mut reader = Reader::new(&out);
            prop_assert_eq!(Gateway::decode(&mut reader), Ok(gateway.clone()));
            prop_assert_eq!(reader.finish(), Ok(()));
            prop_assert_eq!(Gateway::from_record(&gateway.key(), &value), Ok(gateway));
        }
    }
}
