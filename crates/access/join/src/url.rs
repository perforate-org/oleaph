//! The URL of a cluster.

use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::str::FromStr;

use oleaph_crypto::Principal;
use oleaph_meta::SpaceName;
use tokio::net::lookup_host;

/// What the URL of a cluster starts with.
const SCHEME: &str = "oleaph://";

/// Where a cluster is, and which of its spaces is meant:
/// `oleaph://<id>@<host>:<port>[,<id>@<host>:<port>…][/<space>]`.
///
/// Each `<id>` is the [principal](Principal) of the key that the node there
/// shows as it shakes hands, so that no other can answer in its place. One
/// node that is up is enough: it tells where the others are. The URL holds
/// nothing secret.
///
/// ```
/// use oleaph_join::ClusterUrl;
///
/// let id = "2vxsx-fae";
/// let url: ClusterUrl = format!("oleaph://{id}@db1:7000,{id}@db2:7000/games").parse()?;
/// assert_eq!(url.space().map(|space| space.as_str()), Some("games"));
/// # Ok::<_, oleaph_join::BadUrl>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClusterUrl {
    nodes: Vec<Site>,
    space: Option<SpaceName>,
}

impl ClusterUrl {
    /// The URL of the node at `at`, which `principal` names.
    #[must_use]
    pub fn of_node(principal: Principal, at: HostPort) -> Self {
        Self {
            nodes: vec![Site { principal, at }],
            space: None,
        }
    }

    /// The space it names, if it does.
    #[must_use]
    pub const fn space(&self) -> Option<&SpaceName> {
        self.space.as_ref()
    }

    /// Its nodes.
    pub(crate) fn nodes(&self) -> &[Site] {
        &self.nodes
    }
}

impl fmt::Display for ClusterUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let nodes: Vec<String> = self.nodes.iter().map(Site::to_string).collect();
        write!(f, "{SCHEME}{}", nodes.join(","))?;
        self.space
            .as_ref()
            .map_or(Ok(()), |space| write!(f, "/{space}"))
    }
}

/// Why a text is not the URL of a cluster.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum BadUrl {
    /// It starts otherwise.
    #[error("the URL of a cluster starts with `{SCHEME}`, as in `{SCHEME}<id>@<host>:<port>`")]
    Scheme,
    /// A node is not named as one is.
    #[error("`{0}` names no node: a node is `<id>@<host>:<port>`")]
    Node(String),
    /// What comes before the `@` is no id.
    #[error("`{id}` is no id of a node: {why}")]
    Id {
        /// What is there.
        id: String,
        /// What is wrong with it.
        why: oleaph_crypto::InvalidPrincipal,
    },
    /// What comes after the `/` names no space.
    #[error("`{name}` names no space: {why}")]
    Space {
        /// What is there.
        name: String,
        /// What is wrong with it.
        why: oleaph_meta::BadName,
    },
}

impl FromStr for ClusterUrl {
    type Err = BadUrl;

    fn from_str(text: &str) -> Result<Self, BadUrl> {
        let rest = text.strip_prefix(SCHEME).ok_or(BadUrl::Scheme)?;
        let (nodes, space) = rest.split_once('/').unwrap_or((rest, ""));
        let named = |name: &str| {
            name.parse().map_err(|why| BadUrl::Space {
                name: name.to_owned(),
                why,
            })
        };
        Ok(Self {
            nodes: nodes.split(',').map(str::parse).collect::<Result<_, _>>()?,
            space: Some(space)
                .filter(|space| !space.is_empty())
                .map(named)
                .transpose()?,
        })
    }
}

/// Where a node is: `<host>:<port>`, the host being a name or an address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostPort(String);

/// The error when a text is not `<host>:<port>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("where a node is, is `<host>:<port>`")]
#[non_exhaustive]
pub struct NoHostPort;

impl FromStr for HostPort {
    type Err = NoHostPort;

    fn from_str(text: &str) -> Result<Self, NoHostPort> {
        let (name, port) = text.rsplit_once(':').ok_or(NoHostPort)?;
        // The colons of an address of version 6 are in brackets.
        let bracketed = name.starts_with('[') && name.ends_with(']');
        let bare = name.contains(':') && !bracketed;
        if name.is_empty() || name.contains(['/', ',', '@']) || bare || port.parse::<u16>().is_err()
        {
            return Err(NoHostPort);
        }
        Ok(Self(text.to_owned()))
    }
}

impl From<SocketAddr> for HostPort {
    fn from(addr: SocketAddr) -> Self {
        Self(addr.to_string())
    }
}

impl fmt::Display for HostPort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A node, by its id and where it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Site {
    principal: Principal,
    at: HostPort,
}

impl Site {
    /// The principal of its key.
    pub(crate) const fn principal(&self) -> Principal {
        self.principal
    }

    /// Where it is now, by one family of addresses: a client binds to one.
    ///
    /// # Errors
    ///
    /// When its host has no address.
    pub(crate) async fn addresses(&self) -> io::Result<Vec<SocketAddr>> {
        let unknown = |error| io::Error::new(io::ErrorKind::NotFound, error);
        let HostPort(at) = &self.at;
        let found = lookup_host(at)
            .await
            .map_err(|error| unknown(format!("{at} is not found: {error}")))?;
        let (v4, v6): (Vec<_>, Vec<_>) = found.partition(SocketAddr::is_ipv4);
        Ok(if v4.is_empty() { v6 } else { v4 })
    }
}

impl fmt::Display for Site {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}", self.principal, self.at)
    }
}

impl FromStr for Site {
    type Err = BadUrl;

    fn from_str(text: &str) -> Result<Self, BadUrl> {
        let wrong = || BadUrl::Node(text.to_owned());
        let (id, at) = text.split_once('@').ok_or_else(wrong)?;
        let at = at.parse().map_err(|NoHostPort| wrong())?;
        let principal = id.parse().map_err(|why| BadUrl::Id {
            id: id.to_owned(),
            why,
        })?;
        Ok(Self { principal, at })
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use oleaph_crypto::{KeyPurpose, NodeSecret, Principal};
    use oleaph_meta::SpaceName;
    use proptest::prelude::{any, prop_assert_eq, proptest};

    use super::{BadUrl, ClusterUrl, HostPort, NoHostPort};

    fn id(seed: u8) -> Principal {
        Principal::of(&NodeSecret::from_seed([seed; 32]).public_key(KeyPurpose::Transport))
    }

    #[test]
    fn a_url_names_nodes_and_a_space() {
        let (one, two) = (id(1), id(2));
        for text in [
            format!("oleaph://{one}@127.0.0.1:7000"),
            format!("oleaph://{one}@[::1]:7000/games"),
            format!("oleaph://{one}@db1.example:7000,{two}@db2.example:7001/games"),
        ] {
            let url: ClusterUrl = text.parse().unwrap();
            assert_eq!(url.to_string(), text);
            let space = url.space().map(SpaceName::as_str);
            assert_eq!(space, text.ends_with("/games").then_some("games"));
        }
        let slashed: ClusterUrl = format!("oleaph://{one}@db:7000/").parse().unwrap();
        assert_eq!(slashed.space(), None);
        let of_node = ClusterUrl::of_node(one, "db:7000".parse().unwrap());
        assert_eq!(of_node.to_string(), format!("oleaph://{one}@db:7000"));
        let addr: SocketAddr = "[::1]:7000".parse().unwrap();
        assert_eq!(
            HostPort::from(addr).to_string().parse(),
            Ok(HostPort::from(addr))
        );
        for wrong in [
            "db",
            "db:7000/a",
            "a@db:7000",
            "a:1,b:2",
            "[::1:7000",
            "::1]:7000",
        ] {
            assert_eq!(wrong.parse::<HostPort>(), Err(NoHostPort), "{wrong}");
        }
    }

    #[test]
    fn a_url_that_does_not_read_says_what_is_wrong() {
        let one = id(1);
        let read = |text: &str| text.parse::<ClusterUrl>();
        for scheme in ["", "http://a", &format!("{one}@db:7000")] {
            assert_eq!(read(scheme), Err(BadUrl::Scheme), "{scheme}");
        }
        for node in [
            String::new(),
            "db:7000".to_owned(),
            format!("{one}@db"),
            format!("{one}@:7000"),
            format!("{one}@::1:7000"),
            format!("{one}@db:x"),
        ] {
            let wrong = BadUrl::Node(node.clone());
            assert_eq!(read(&format!("oleaph://{node}")), Err(wrong), "{node}");
        }
        let mistyped = format!("oleaph://a{one}@db:7000");
        assert!(matches!(read(&mistyped), Err(BadUrl::Id { .. })));
        let unnamed = format!("oleaph://{one}@db:7000/no name");
        assert!(matches!(read(&unnamed), Err(BadUrl::Space { .. })));
    }

    proptest! {
        #[test]
        fn a_url_never_panics(text in any::<String>()) {
            let _bare = text.parse::<ClusterUrl>();
            let _read = format!("oleaph://{text}").parse::<ClusterUrl>();
        }

        #[test]
        fn a_url_reads_back(seeds in proptest::collection::vec(any::<u8>(), 1..4), port: u16) {
            let nodes: Vec<String> = seeds.iter().map(|&seed| format!("{}@db:{port}", id(seed))).collect();
            let text = format!("oleaph://{}/a", nodes.join(","));
            prop_assert_eq!(text.parse::<ClusterUrl>().unwrap().to_string(), text);
        }
    }

    #[tokio::test]
    async fn a_host_is_looked_up() {
        let url = format!("oleaph://{}@localhost:7000", id(1));
        let url: ClusterUrl = url.parse().unwrap();
        let [node] = url.nodes() else {
            panic!("{url}");
        };
        let found = node.addresses().await.unwrap();
        assert!(!found.is_empty());
        assert!(
            found
                .iter()
                .all(|addr| addr.ip().is_loopback() && addr.port() == 7000)
        );
    }
}
