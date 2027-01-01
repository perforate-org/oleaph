//! Where a space's apps may call out to.

use std::collections::BTreeSet;
use std::fmt;
use std::net::IpAddr;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::error::{Error, Result};

/// A place an app may call: a host, by name or address, and the port, or
/// any port when none is named. Written `host`, `host:port`, or
/// `[address]:port` for an IPv6 address.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Destination {
    host: Box<str>,
    port: Option<u16>,
}

/// Text that is not a [`Destination`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error(
    "a destination is a lowercase host name or an address, with a port or not: \
     api.example.com, api.example.com:443, 10.0.0.7:8080, [::1]:8080"
)]
pub struct BadDestination;

impl Destination {
    /// Whether it lets an app call `host` on `port`: the same host, by
    /// name or address, and the port it names, if it names one.
    #[must_use]
    pub fn admits(&self, host: &str, port: u16) -> bool {
        self.host
            .eq_ignore_ascii_case(host.trim_start_matches('[').trim_end_matches(']'))
            && self.port.is_none_or(|own| own == port)
    }

    /// The address it names, when its host is one rather than a name:
    /// only such a destination lets an app call an address inside a
    /// private network, which a name could be made to point at.
    #[must_use]
    pub fn address(&self) -> Option<IpAddr> {
        self.host.parse().ok()
    }
}

impl FromStr for Destination {
    type Err = BadDestination;

    fn from_str(text: &str) -> Result<Self, BadDestination> {
        let (host, port) = match text.strip_prefix('[') {
            Some(bracketed) => {
                let (address, rest) = bracketed.split_once(']').ok_or(BadDestination)?;
                let _v6: std::net::Ipv6Addr = address.parse().map_err(|_| BadDestination)?;
                let port = match rest {
                    "" => None,
                    _ => Some(rest.strip_prefix(':').ok_or(BadDestination)?),
                };
                (address, port)
            }
            None => match text.split_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (text, None),
            },
        };
        let port = port
            .map(|port| port.parse::<u16>().map_err(|_| BadDestination))
            .transpose()?;
        let valid = host.parse::<IpAddr>().is_ok() || host.split('.').all(is_host_label);
        if !valid || port == Some(0) {
            return Err(BadDestination);
        }
        Ok(Self {
            host: host.into(),
            port,
        })
    }
}

/// Whether `label` is one part of a host name: 1 to 63 lowercase
/// letters, digits and hyphens, neither first nor last a hyphen.
fn is_host_label(label: &str) -> bool {
    let allowed = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-';
    (1..=63).contains(&label.len())
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label.bytes().all(allowed)
}

impl fmt::Display for Destination {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let v6 = self.host.contains(':');
        match (v6, self.port) {
            (true, Some(port)) => write!(f, "[{}]:{port}", self.host),
            (true, None) => write!(f, "[{}]", self.host),
            (false, Some(port)) => write!(f, "{}:{port}", self.host),
            (false, None) => f.write_str(&self.host),
        }
    }
}

/// Where a space's apps may call out to: no place until the operator
/// names some.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Destinations(BTreeSet<Destination>);

impl Destinations {
    /// No place at all.
    pub const NONE: Self = Self(BTreeSet::new());

    /// The places `destinations` names.
    #[must_use]
    pub fn new(destinations: impl IntoIterator<Item = Destination>) -> Self {
        Self(destinations.into_iter().collect())
    }

    /// The one that lets an app call `host` on `port`, if one does.
    #[must_use]
    pub fn admitting(&self, host: &str, port: u16) -> Option<&Destination> {
        self.0
            .iter()
            .find(|destination| destination.admits(host, port))
    }

    /// Appends `count u32 | destination*`, each as text, length prefixed.
    ///
    /// # Errors
    ///
    /// When there are too many, or one is too long.
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        let count = u32::try_from(self.0.len()).map_err(|_| Error::BatchTooLarge)?;
        out.extend_from_slice(&count.to_le_bytes());
        for destination in &self.0 {
            put_bytes(out, destination.to_string().as_bytes()).map_err(Error::too_large)?;
        }
        Ok(())
    }

    /// Reads what [`Destinations::encode`] wrote off the front of
    /// `reader`.
    ///
    /// # Errors
    ///
    /// When that is not what stands there.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut destinations = BTreeSet::new();
        for _ in 0..reader.read::<u32>()? {
            let text = std::str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)?;
            let destination: Destination = text.parse().map_err(|_| DecodeError::Invalid)?;
            if destinations.last().is_some_and(|last| *last >= destination) {
                return Err(DecodeError::Invalid);
            }
            let _new = destinations.insert(destination);
        }
        Ok(Self(destinations))
    }
}

/// The places separated by spaces, or `none`.
impl fmt::Display for Destinations {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            return f.write_str("none");
        }
        let listed: Vec<String> = self.0.iter().map(ToString::to_string).collect();
        f.write_str(&listed.join(" "))
    }
}

/// Places separated by spaces, or `none` for no place.
impl FromStr for Destinations {
    type Err = BadDestination;

    fn from_str(text: &str) -> Result<Self, BadDestination> {
        if text.trim() == "none" {
            return Ok(Self::NONE);
        }
        let named = text
            .split_whitespace()
            .map(str::parse)
            .collect::<Result<BTreeSet<Destination>, _>>()?;
        if named.is_empty() {
            return Err(BadDestination);
        }
        Ok(Self(named))
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::Reader;

    use super::{BadDestination, Destination, Destinations};

    fn place(text: &str) -> Destination {
        text.parse().unwrap()
    }

    #[test]
    fn destinations_read_as_they_are_written() {
        for text in [
            "api.example.com",
            "api.example.com:443",
            "10.0.0.7:8080",
            "10.0.0.7",
            "[::1]:8080",
            "[fd00::7]",
            "0x7.example",
        ] {
            assert_eq!(place(text).to_string(), text);
        }
        for text in [
            "",
            "API.example.com",
            "api..example.com",
            "-api.example.com",
            "api-.example.com",
            "api.example.com:",
            "api.example.com:0",
            "api.example.com:65536",
            "[::1",
            "[::1]8080",
            "[example.com]:80",
            "https://api.example.com",
            "api.example.com/path",
        ] {
            assert_eq!(text.parse::<Destination>(), Err(BadDestination), "{text:?}");
        }
    }

    #[test]
    fn a_destination_admits_its_host_on_its_port_or_any() {
        assert!(place("api.example.com").admits("api.example.com", 8443));
        assert!(place("api.example.com").admits("API.example.com", 443));
        assert!(place("api.example.com:443").admits("api.example.com", 443));
        assert!(!place("api.example.com:443").admits("api.example.com", 80));
        assert!(!place("api.example.com").admits("example.com", 443));
        assert!(!place("example.com").admits("api.example.com", 443));
        assert!(place("[::1]:8080").admits("[::1]", 8080));
    }

    #[test]
    fn a_destination_names_an_address_only_when_its_host_is_one() {
        assert_eq!(place("api.example.com:443").address(), None);
        assert_eq!(place("[::1]:8080").address(), Some("::1".parse().unwrap()));
        assert_eq!(
            place("10.0.0.7").address(),
            Some("10.0.0.7".parse().unwrap())
        );
    }

    #[test]
    fn destinations_are_a_list_or_none() {
        let listed: Destinations = "b.example.com  a.example.com:443".parse().unwrap();
        assert_eq!(listed.to_string(), "a.example.com:443 b.example.com");
        assert_eq!(
            listed.admitting("b.example.com", 80),
            Some(&place("b.example.com"))
        );
        assert_eq!(listed.admitting("a.example.com", 80), None);
        assert_eq!("none".parse(), Ok(Destinations::NONE));
        assert_eq!(Destinations::NONE.to_string(), "none");
        assert_eq!("".parse::<Destinations>(), Err(BadDestination));
        assert_eq!(
            "a.example.com nope/".parse::<Destinations>(),
            Err(BadDestination)
        );
    }

    #[test]
    fn destinations_round_trip_in_order_only() {
        let listed = Destinations::new([place("b.example.com"), place("a.example.com:443")]);
        let mut out = Vec::new();
        listed.encode(&mut out).unwrap();
        let mut reader = Reader::new(&out);
        assert_eq!(Destinations::decode(&mut reader), Ok(listed));
        assert!(reader.finish().is_ok());
        let wire = |texts: &[&str]| {
            let mut written = u32::try_from(texts.len()).unwrap().to_le_bytes().to_vec();
            for text in texts {
                oleaph_codec::put_bytes(&mut written, text.as_bytes()).unwrap();
            }
            Destinations::decode(&mut Reader::new(&written))
        };
        assert!(wire(&["a.example.com", "b.example.com"]).is_ok());
        assert!(
            wire(&["b.example.com", "a.example.com"]).is_err(),
            "out of order"
        );
        assert!(wire(&["a.example.com", "a.example.com"]).is_err(), "twice");
        assert!(wire(&["a.example.com/"]).is_err(), "not a place");
    }
}
