//! Where on Filecoin files are, and who may put them there, as texts say it.

use std::fmt;
use std::io;
use std::str::FromStr;

use crate::chain::Network;
use crate::signing::{Address, Signer};

/// Where files are: `filecoin://<network>/<provider>/<name>`.
///
/// ```
/// use oleaph_filecoin::Site;
///
/// let site: Site = "filecoin://mainnet/4/backups".parse()?;
/// assert_eq!(site.to_string(), "filecoin://mainnet/4/backups");
/// assert!("filecoin://mainnet/backups".parse::<Site>().is_err());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Site {
    network: Network,
    /// The provider's number in the registry of the network.
    provider: u64,
    /// What the set of files is called, as whoever pays has more than one.
    name: String,
}

/// A text that is no [`Site`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not `filecoin://<mainnet or calibration>/<number of the provider>/<name>`")]
#[non_exhaustive]
pub struct NotASite;

impl Site {
    /// What the address of one starts with.
    pub const SCHEME: &str = "filecoin://";

    pub(crate) const fn network(&self) -> Network {
        self.network
    }

    pub(crate) const fn provider(&self) -> u64 {
        self.provider
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }
}

impl FromStr for Site {
    type Err = NotASite;

    fn from_str(text: &str) -> Result<Self, NotASite> {
        let mut parts = text.strip_prefix(Self::SCHEME).ok_or(NotASite)?.split('/');
        let (Some(network), Some(provider), Some(name), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(NotASite);
        };
        // The chain keeps no longer value than 128 bytes with a set.
        let plain = |sign: char| sign.is_ascii_alphanumeric() || matches!(sign, '-' | '_' | '.');
        if !(1..=64).contains(&name.len()) || !name.chars().all(plain) {
            return Err(NotASite);
        }
        Ok(Self {
            network: Network::named(network).ok_or(NotASite)?,
            provider: provider.parse().map_err(|_| NotASite)?,
            name: name.to_owned(),
        })
    }
}

impl fmt::Display for Site {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            network,
            provider,
            name,
        } = self;
        write!(f, "{}{}/{provider}/{name}", Self::SCHEME, network.name())
    }
}

/// Whose files are meant, and what puts and removes them in their name.
///
/// Its text is `<address> [<key>] [<node>]`: the account that pays, a key that
/// signs for it, without which files can only be read, and the URL of a node of
/// the chain other than [the usual](Network::node).
#[derive(Debug, Clone)]
pub struct Account {
    payer: Address,
    signer: Option<Signer>,
    node: Option<String>,
}

/// A text that is no [`Account`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not `<address of the payer> [<key>] [<URL of a node>]`")]
#[non_exhaustive]
pub struct NotAnAccount;

impl Account {
    /// Who pays.
    pub(crate) const fn payer(&self) -> Address {
        self.payer
    }

    /// What `by` has signed in their name.
    pub(crate) fn sign<T>(&self, by: impl FnOnce(&Signer) -> T) -> io::Result<T> {
        self.signer.as_ref().map(by).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("no key to put or remove files of {} with", self.payer),
            )
        })
    }

    /// The node to ask about `network`.
    pub(crate) fn node(&self, network: Network) -> &str {
        self.node.as_deref().unwrap_or_else(|| network.node())
    }
}

impl FromStr for Account {
    type Err = NotAnAccount;

    fn from_str(text: &str) -> Result<Self, NotAnAccount> {
        let mut words = text.split_whitespace();
        let payer = words.next().and_then(|word| word.parse().ok());
        let payer = payer.ok_or(NotAnAccount)?;
        let mut words = words.peekable();
        let signer = words.next_if(|word| !word.contains("://"));
        let signer = signer.map(|word| word.parse().map_err(|_| NotAnAccount));
        let node = words.next_if(|word| word.contains("://"));
        match words.next() {
            Some(_) => Err(NotAnAccount),
            None => Ok(Self {
                payer,
                signer: signer.transpose()?,
                node: node.map(str::to_owned),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Account, NotASite, NotAnAccount, Site};
    use crate::chain::Network;

    const PAYER: &str = "0x2e988a386a799f506693793c6a5af6b54dfaabfb";
    const KEY: &str = "1234567890123456789012345678901234567890123456789012345678901234";

    #[test]
    fn a_site_is_read_as_it_is_written() {
        let text = "filecoin://calibration/12/my.files_2-b";
        let site: Site = text.parse().unwrap();
        assert_eq!(site.network(), Network::Calibration);
        assert_eq!((site.provider(), site.name()), (12, "my.files_2-b"));
        assert_eq!(site.to_string(), text);
        let longest = format!("filecoin://mainnet/1/{}", "n".repeat(64));
        assert!(longest.parse::<Site>().is_ok());
        for other in [
            "s3://mainnet/1/a",
            "filecoin://other/1/a",
            "filecoin://mainnet/one/a",
            "filecoin://mainnet/1",
            "filecoin://mainnet/1/",
            "filecoin://mainnet/1/a/b",
            "filecoin://mainnet/1/a b",
            &format!("{longest}n"),
        ] {
            assert_eq!(other.parse::<Site>(), Err(NotASite), "{other}");
        }
    }

    #[test]
    fn an_account_may_have_a_key_and_a_node() {
        let usual = Network::Mainnet.node();
        let node = "http://127.0.0.1:1234/rpc";
        for (text, signs, asked) in [
            (PAYER.to_owned(), false, usual),
            (format!("{PAYER}\n{KEY}\n"), true, usual),
            (format!("{PAYER} {node}"), false, node),
            (format!("{PAYER} 0x{KEY} {node}"), true, node),
        ] {
            let account: Account = text.parse().unwrap();
            assert_eq!(account.payer().to_string(), PAYER);
            assert_eq!(account.sign(|_| ()).is_ok(), signs, "{text}");
            assert_eq!(account.node(Network::Mainnet), asked);
        }
        for text in [
            "",
            KEY,
            &format!("{PAYER} {PAYER}"),
            &format!("{PAYER} {node} {KEY}"),
            &format!("{PAYER} {KEY} {node} {node}"),
        ] {
            assert_eq!(text.parse::<Account>().unwrap_err(), NotAnAccount, "{text}");
        }
    }
}
