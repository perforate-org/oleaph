//! Where a browser opens the console.

use std::fmt;
use std::net::SocketAddr;
use std::str::FromStr;

use hyper::Uri;

use crate::Invitation;

/// An origin where a browser lets a page make keys and sign: one at `https`,
/// or on the machine itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin(String);

/// An address is no origin the console can be opened at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "browsers sign requests only at an https:// origin or at http://localhost: \
     name one, without a path"
)]
#[non_exhaustive]
pub struct BadOrigin;

impl Origin {
    /// The origin of a console that listens at `addr`, from the machine it
    /// runs on: `None` if this machine reaches it by no name of its own.
    #[must_use]
    pub fn here(addr: SocketAddr) -> Option<Self> {
        let ip = addr.ip().to_canonical();
        let port = addr.port();
        (ip.is_loopback() || ip.is_unspecified()).then(|| Self(format!("http://localhost:{port}")))
    }

    /// The link that opens the console here and hands `invitation` in.
    #[must_use]
    pub fn inviting(&self, invitation: &Invitation) -> String {
        format!("{self}/#invite={invitation}")
    }
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for Origin {
    type Err = BadOrigin;

    fn from_str(text: &str) -> Result<Self, BadOrigin> {
        let uri: Uri = text.parse().map_err(|_| BadOrigin)?;
        let authority = uri.authority().ok_or(BadOrigin)?;
        let is_local = matches!(authority.host(), "localhost" | "127.0.0.1" | "[::1]");
        let is_secure = match uri.scheme_str() {
            Some("https") => true,
            Some("http") => is_local,
            Some(_) | None => false,
        };
        let is_whole = uri.path() == "/" && uri.query().is_none();
        if !is_secure || !is_whole || authority.as_str().contains('@') {
            return Err(BadOrigin);
        }
        Ok(Self(text.trim_end_matches('/').to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::{BadOrigin, Origin};
    use crate::Invitation;

    //= docs/browser.md#from-another-machine
    //# Browsers sign only on `localhost` or over HTTPS.
    #[test]
    fn a_console_is_opened_where_a_browser_signs() {
        for (text, origin) in [
            ("https://db.example", "https://db.example"),
            ("https://db.example:8443/", "https://db.example:8443"),
            ("http://localhost:7500", "http://localhost:7500"),
            ("http://127.0.0.1:7500", "http://127.0.0.1:7500"),
            ("http://[::1]:7500", "http://[::1]:7500"),
        ] {
            let read: Origin = text.parse().unwrap();
            assert_eq!(read.to_string(), origin);
        }
        for bad in [
            "",
            "db.example",
            "http://db.example",
            "ftp://localhost",
            "https://db.example/console",
            "https://db.example/?a",
            "https://me@db.example",
        ] {
            assert_eq!(bad.parse::<Origin>(), Err(BadOrigin), "{bad}");
        }
    }

    #[test]
    fn a_machine_names_only_a_console_it_reaches_by_its_own_name() {
        let here = |addr: &str| Origin::here(addr.parse().unwrap()).map(|here| here.to_string());
        for addr in ["127.0.0.1:75", "[::1]:75", "0.0.0.0:75", "[::]:75"] {
            assert_eq!(here(addr).as_deref(), Some("http://localhost:75"), "{addr}");
        }
        assert_eq!(here("10.0.0.7:75"), None);
    }

    #[test]
    fn a_link_keeps_its_secret_from_servers() {
        let invitation = Invitation::draw().unwrap();
        let origin: Origin = "https://db.example/".parse().unwrap();
        assert_eq!(
            origin.inviting(&invitation),
            format!("https://db.example/#invite={invitation}")
        );
    }
}
