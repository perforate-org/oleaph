//! Where clients come from, and what those from one place took together.

use std::collections::BTreeMap;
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

/// How much those from each network took of something, those from this
/// machine together.
#[derive(Debug, Default)]
pub(crate) struct Taken(BTreeMap<Option<Network>, usize>);

impl Taken {
    /// How much those from `network` took.
    pub(crate) fn by(&self, network: Option<Network>) -> usize {
        self.0.get(&network).copied().unwrap_or(0)
    }

    /// Those from `network` take `more`.
    pub(crate) fn add(&mut self, network: Option<Network>, more: usize) {
        let taken = self.0.entry(network).or_default();
        *taken = taken.saturating_add(more);
    }

    /// Those from `network` give `less` back.
    pub(crate) fn remove(&mut self, network: Option<Network>, less: usize) {
        let left = self
            .0
            .remove(&network)
            .and_then(|all| all.checked_sub(less));
        if let Some(left) = left.filter(|left| *left > 0) {
            let _none = self.0.insert(network, left);
        }
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::Network;

    //= docs/protection.md#connections
    //# An IPv4 address, or an IPv6 network (`/64`), has at most an eighth of
    //# those connections: 32 at least and 1,024 at most.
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
