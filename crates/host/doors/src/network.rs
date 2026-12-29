//! Where clients come from.

use std::fmt;
use std::net::{IpAddr, Ipv6Addr};

/// Where a client comes from, as far as its address tells: an address of the
/// fourth version of the internet protocol, or the network of one of the
/// sixth, all of whose addresses are usually one party's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Network(Ipv6Addr);

impl Network {
    /// That of `address`, unless it is this machine's: what something here
    /// passes on may come from anywhere.
    #[must_use]
    pub fn of(address: IpAddr) -> Option<Self> {
        /// The bits that name a network.
        const NAMING: u128 = u128::MAX << 64;
        match address.to_canonical() {
            local if local.is_loopback() => None,
            IpAddr::V4(address) => Some(Self(address.to_ipv6_mapped())),
            IpAddr::V6(address) => Some(Self((address.to_bits() & NAMING).into())),
        }
    }
}

impl fmt::Display for Network {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0.to_ipv4_mapped() {
            Some(address) => address.fmt(f),
            None => write!(f, "{}/64", self.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Network;

    #[test]
    fn a_network_reads_as_its_address() {
        for (address, named) in [
            ("192.0.2.1", "192.0.2.1"),
            ("::ffff:192.0.2.1", "192.0.2.1"),
            ("2001:db8:0:1::1", "2001:db8:0:1::/64"),
        ] {
            let network = Network::of(address.parse().unwrap()).unwrap();
            assert_eq!(network.to_string(), named);
        }
    }

    //= docs/protection.md#connections
    //# An IPv4 address, or an IPv6 network (`/64`), has at most an eighth of
    //# those connections: 32 at least and 1,024 at most.
    //= docs/shared-shards.md#set-it-up
    //# One IPv4 address, or one IPv6 /64, gets 32 connections and 64 MiB.
    #[test]
    fn those_of_one_network_are_from_one_place() {
        let network = |address: &str| Network::of(address.parse().unwrap());
        assert_eq!(network("192.0.2.1"), network("::ffff:192.0.2.1"), "mapped");
        assert_ne!(network("192.0.2.1"), network("192.0.2.2"));
        assert_eq!(network("2001:db8:0:1::1"), network("2001:db8:0:1:f::2"));
        assert_ne!(network("2001:db8:0:1::1"), network("2001:db8:0:2::1"));
        for local in ["127.0.0.1", "::1", "::ffff:127.0.0.1"] {
            assert_eq!(network(local), None, "{local} is anyone's");
        }
    }
}
