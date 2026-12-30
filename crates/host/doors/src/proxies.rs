//! The proxies in front of this process, by whom clients come in that they
//! say the addresses of.

use std::net::IpAddr;
use std::str::FromStr;
use std::sync::{Arc, OnceLock};

use crate::Network;

/// Those of this process.
static HERE: OnceLock<Proxies> = OnceLock::new();

/// The addresses of the proxies in front of a process, which are believed
/// when they say whom a request comes from: none, unless an operator says so.
///
/// Whoever is there speaks for others, so what is meant for one client, such
/// as how many connections it may have, is not for them.
///
/// ```
/// let proxies: oleaph_doors::Proxies = "127.0.0.1,10.0.0.0/8".parse().unwrap();
/// // The client put the first address there itself.
/// let whom = proxies.sender([10, 0, 0, 1].into(), ["198.51.100.1", "203.0.113.7"].into_iter());
/// assert_eq!(whom.to_string(), "203.0.113.7");
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Proxies(Arc<[Block]>);

/// The addresses that begin alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Block {
    /// The bits of one of them, as [`bits`] has them.
    of: u128,
    /// The bits that may differ.
    differing: u32,
}

/// What does not say which addresses are meant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Unaddressed;

/// The bits of `address`: those of one of the internet protocol's fourth
/// version lie among the sixth's.
const fn bits(address: IpAddr) -> u128 {
    match address {
        IpAddr::V4(address) => address.to_ipv6_mapped().to_bits(),
        IpAddr::V6(address) => address.to_bits(),
    }
}

impl Block {
    fn has(self, address: IpAddr) -> bool {
        let differs = self.of ^ bits(address);
        // All of them may, or those that may not are the same.
        differs.checked_shr(self.differing).unwrap_or(0) == 0
    }
}

impl FromStr for Block {
    type Err = Unaddressed;

    /// Reads an address, or a block such as `10.0.0.0/8`.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (address, alike) = text
            .split_once('/')
            .map_or((text, None), |(address, alike)| (address, Some(alike)));
        let address: IpAddr = address.parse().map_err(|_| Unaddressed)?;
        let long: u32 = if address.is_ipv4() { 32 } else { 128 };
        let alike = alike.map_or(Ok(long), str::parse);
        let differing = long.checked_sub(alike.map_err(|_| Unaddressed)?);
        Ok(Self {
            of: bits(address),
            differing: differing.ok_or(Unaddressed)?,
        })
    }
}

impl FromStr for Proxies {
    type Err = Unaddressed;

    /// Reads addresses and blocks of them, with commas between.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.split(',')
            .map(str::parse)
            .collect::<Result<_, _>>()
            .map(Self)
    }
}

impl Proxies {
    /// Those in front of this process.
    #[must_use]
    pub fn here() -> Self {
        HERE.get().cloned().unwrap_or_default()
    }

    /// Has these be in front of this process, for each door that it opens from
    /// now on. The first that are said to be there are.
    pub fn stand_here(self) {
        let _first = HERE.set(self);
    }

    /// Whether there are none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether one of them is at `address`.
    #[must_use]
    pub fn have(&self, address: IpAddr) -> bool {
        self.0.iter().any(|block| block.has(address))
    }

    /// The network that who comes from `address` is of: none for one of these,
    /// which speaks for many, as what is on this machine may.
    pub(crate) fn network(&self, address: IpAddr) -> Option<Network> {
        if self.have(address) {
            None
        } else {
            Network::of(address)
        }
    }

    /// Whom a request comes from that `peer` sent, and that says to be
    /// `forwarded` for these, each added by whoever had it from the one
    /// before (`X-Forwarded-For`).
    ///
    /// A client may say anything there, so this goes back from `peer` for as
    /// long as a proxy says it: up to the first that is none.
    #[must_use]
    pub fn sender<'said>(
        &self,
        peer: IpAddr,
        forwarded: impl DoubleEndedIterator<Item = &'said str>,
    ) -> IpAddr {
        let mut whom = peer;
        let mut before = forwarded.rev();
        while self.have(whom) {
            let Some(address) = before.next().and_then(said) else {
                break;
            };
            whom = address;
        }
        whom
    }
}

/// The address that `text` is, as proxies write them: some say the port too.
fn said(text: &str) -> Option<IpAddr> {
    let text = text.trim();
    let alone = text
        .strip_prefix('[')
        .and_then(|text| text.strip_suffix(']'))
        .unwrap_or(text);
    let address = alone.parse::<IpAddr>().ok();
    let with_port = || Some(text.parse::<std::net::SocketAddr>().ok()?.ip());
    Some(address.or_else(with_port)?.to_canonical())
}

#[cfg(test)]
mod tests {
    use super::{Network, Proxies, Unaddressed};

    fn of(text: &str) -> Proxies {
        text.parse().unwrap()
    }

    #[test]
    fn a_block_has_the_addresses_that_begin_alike() {
        let proxies = of("127.0.0.1,10.1.2.3/8,2001:db8::/33");
        for (address, is_one) in [
            ("127.0.0.1", true),
            ("127.0.0.2", false),
            ("::ffff:127.0.0.1", true),
            ("10.255.0.9", true),
            ("11.0.0.0", false),
            ("2001:db8:7fff::1", true),
            ("2001:db8:8000::1", false),
            ("::1", false),
        ] {
            assert_eq!(proxies.have(address.parse().unwrap()), is_one, "{address}");
        }
        assert!(of("0.0.0.0/0").have([9, 9, 9, 9].into()));
        assert!(!of("0.0.0.0/0").have("2001:db8::1".parse().unwrap()));
        assert!(of("::/0").have("2001:db8::1".parse().unwrap()));
        assert!(!Proxies::default().have([127, 0, 0, 1].into()));
        assert!(Proxies::default().is_empty() && !proxies.is_empty());
    }

    //= docs/protection.md#behind-a-proxy
    //# The number of connections from one address is not limited for a proxy on
    //# the list.
    #[test]
    fn a_proxy_is_of_no_network() {
        let proxies = of("10.0.0.0/8");
        assert_eq!(proxies.network([10, 0, 0, 1].into()), None);
        let other = [192, 0, 2, 1].into();
        assert_eq!(proxies.network(other), Network::of(other));
    }

    #[test]
    fn those_of_this_process_are_known_to_all_of_it() {
        of("192.0.2.99").stand_here();
        assert_eq!(Proxies::here(), of("192.0.2.99"));
    }

    #[test]
    fn what_names_no_address_is_none() {
        for text in [
            "",
            "a",
            "10.0.0.0/33",
            "::/129",
            "10.0.0.0/",
            "10.0.0.0/-1",
            "::1,",
        ] {
            assert_eq!(text.parse::<Proxies>(), Err(Unaddressed), "{text}");
        }
    }

    //= docs/protection.md#behind-a-proxy
    //# It goes back from the last address in `X-Forwarded-For`, past those of
    //# proxies on the list, and takes the first that is not on it.
    #[test]
    fn a_request_is_from_the_last_who_is_no_proxy() {
        let proxies = of("127.0.0.1,10.0.0.0/8");
        let sender = |peer: &str, forwarded: &str| {
            let whom = proxies.sender(peer.parse().unwrap(), forwarded.split(','));
            whom.to_string()
        };
        let known = "203.0.113.7";
        assert_eq!(sender(known, "198.51.100.1"), known, "it is none itself");
        assert_eq!(sender("127.0.0.1", known), known);
        assert_eq!(sender("127.0.0.1", "198.51.100.1, 203.0.113.7"), known);
        assert_eq!(sender("127.0.0.1", "203.0.113.7,10.0.0.9"), known);
        assert_eq!(sender("127.0.0.1", ""), "127.0.0.1", "it says nobody");
        assert_eq!(sender("127.0.0.1", "10.0.0.8,10.0.0.9"), "10.0.0.8");
        for nobody in ["unknown", "203.0.113.7,", "203.0.113.7,a"] {
            assert_eq!(sender("127.0.0.1", nobody), "127.0.0.1", "{nobody}");
        }
        for written in [
            "203.0.113.7:80",
            "::ffff:203.0.113.7",
            "[::ffff:203.0.113.7]:9",
        ] {
            assert_eq!(sender("127.0.0.1", written), known, "{written}");
        }
        for written in ["2001:db8::1", "[2001:db8::1]", "[2001:db8::1]:80"] {
            assert_eq!(sender("10.0.0.1", written), "2001:db8::1", "{written}");
        }
    }
}
