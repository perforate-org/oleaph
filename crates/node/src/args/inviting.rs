//! The link that has a browser operate a node.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::time::SystemTime;

use oleaph_console::{Folder, Origin};
use oleaph_storage::Deadline;
use tokio::net::TcpStream;

use super::{UsageError, read};

/// The option that says where a browser elsewhere opens the console.
const ORIGIN: &str = "--at";

/// A link to be made, to the console of the node of a directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inviting {
    dir: PathBuf,
    origin: Option<Origin>,
}

impl Inviting {
    /// Reads the arguments after `console`.
    pub(super) fn parse(mut args: impl Iterator<Item = String>) -> Result<Self, UsageError> {
        let dir = args.next().ok_or(UsageError::Missing("console"))?.into();
        let mut inviting = Self { dir, origin: None };
        while let Some(option) = args.next() {
            if option != ORIGIN {
                return Err(UsageError::Option(option));
            }
            let told = args.next().ok_or(UsageError::Missing(ORIGIN))?;
            inviting.origin = Some(read(ORIGIN, &told, |text| text.parse().ok())?);
        }
        Ok(inviting)
    }

    /// Makes it: the link, and how long it is good for.
    ///
    /// # Errors
    ///
    /// When the node of the directory serves no console, or a browser on
    /// this machine reaches it by no name it signs at, or the directory
    /// cannot be written.
    pub async fn invite(&self) -> io::Result<String> {
        let folder = Folder::of(&self.dir);
        let unserved = || io::Error::other("the node serves no console: run it with `--console`");
        let addr = folder.address()?.ok_or_else(unserved)?;
        let _open = TcpStream::connect(reached(addr))
            .await
            .map_err(|_| unserved())?;
        let nowhere =
            || io::Error::other(format!("name the https:// origin of {addr} with {ORIGIN}"));
        let here = || Origin::here(addr);
        let origin = self.origin.clone().or_else(here).ok_or_else(nowhere)?;
        let invitation = folder.invite(Deadline::of(SystemTime::now()))?;
        Ok(format!(
            "{}\ngood once, in the next ten minutes",
            origin.inviting(&invitation)
        ))
    }
}

/// Where this machine reaches what listens at `addr`.
const fn reached(addr: SocketAddr) -> SocketAddr {
    let ip = match addr.ip() {
        IpAddr::V4(Ipv4Addr::UNSPECIFIED) => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(Ipv6Addr::UNSPECIFIED) => IpAddr::V6(Ipv6Addr::LOCALHOST),
        named @ (IpAddr::V4(_) | IpAddr::V6(_)) => named,
    };
    SocketAddr::new(ip, addr.port())
}

#[cfg(test)]
mod tests {
    use oleaph_console::Folder;

    use super::{Inviting, UsageError, reached};

    fn parse(line: &str) -> Result<Inviting, UsageError> {
        Inviting::parse(line.split_whitespace().map(str::to_owned))
    }

    #[test]
    fn a_link_is_to_the_console_of_a_directory() {
        let plain = parse("n1").unwrap();
        assert_eq!((plain.dir.to_str(), plain.origin), (Some("n1"), None));
        let elsewhere = parse("n1 --at https://db.example").unwrap();
        let origin = elsewhere.origin.map(|origin| origin.to_string());
        assert_eq!(origin.as_deref(), Some("https://db.example"));
        assert_eq!(parse(""), Err(UsageError::Missing("console")));
        assert_eq!(parse("n1 --at"), Err(UsageError::Missing("--at")));
        assert_eq!(parse("n1 n2"), Err(UsageError::Option("n2".to_owned())));
        assert!(matches!(
            parse("n1 --at http://db.example"),
            Err(UsageError::Value { .. })
        ));
    }

    #[test]
    fn a_machine_reaches_what_listens_everywhere_on_itself() {
        for (listens, reaches) in [
            ("0.0.0.0:75", "127.0.0.1:75"),
            ("[::]:75", "[::1]:75"),
            ("10.0.0.7:75", "10.0.0.7:75"),
        ] {
            let addr = listens.parse().unwrap();
            assert_eq!(reached(addr), reaches.parse().unwrap(), "{listens}");
        }
    }

    #[tokio::test]
    async fn a_link_is_made_only_while_the_console_is_served() {
        let dir = tempfile::tempdir().unwrap();
        let inviting = parse(dir.path().to_str().unwrap()).unwrap();
        let refused = inviting.invite().await.unwrap_err().to_string();
        assert!(refused.contains("--console"), "never served: {refused}");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        Folder::of(dir.path()).listens_at(addr).unwrap();
        let made = inviting.invite().await.unwrap();
        let link = format!("http://localhost:{}/#invite=", addr.port());
        assert!(made.starts_with(&link), "{made}");
        drop(listener);
        let stopped = inviting.invite().await.unwrap_err().to_string();
        assert!(stopped.contains("--console"), "stopped: {stopped}");
    }
}
