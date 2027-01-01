//! Apps served each at an origin of its own.
//!
//! A browser keeps what a page stores (`IndexedDB`, cookies, the keys a page
//! makes) per origin, so apps that share one can read or use each other's.
//! A server given a [`Hosting`] serves the HTTP handler of the app `app`
//! of the space `space` at `<app>.<space>.<base>`, mounted at
//! `/`, as the Internet Computer serves each canister at a subdomain of
//! its own. A version of it kept beside the one it runs is served at an
//! origin of its own too, `0<version>-<app>.<space>.<base>`
//! ([`Shown`]), where it only reads. Space and app names are DNS labels already, so they need
//! no encoding.
//!
//! An operator serves `*.<space>.<base>` with a wildcard certificate
//! for each space and lists `<base>` in the Public Suffix List, so
//! that browsers take each app for a site of its own and share no cookies
//! between them. Browsers resolve `*.localhost` to the machine itself, so
//! `http://localhost:<port>` serves each app at
//! `http://<app>.<space>.localhost:<port>` with no DNS or certificate.

use std::fmt;
use std::str::FromStr;

use hyper::Uri;
use hyper::header::HeaderMap;
use oleaph_edge::host;
use oleaph_storage::{Shown, is_label};

/// Where a server serves each app at an origin of its own: a scheme, a
/// base domain and a port, as the origin `<scheme>://<base>[:<port>]`
/// spells them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hosting {
    scheme: Scheme,
    base: String,
    port: Option<u16>,
}

/// The scheme the apps' origins are served over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scheme {
    /// Plain HTTP, as for `localhost`.
    Http,
    /// HTTP over TLS, which the server ends, or a reverse proxy in front.
    Https,
}

/// An origin that is not a [`Hosting`]'s.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "not an origin of apps: `http://` or `https://`, a domain of DNS labels, and an optional port"
)]
#[non_exhaustive]
pub struct NotHosting;

impl FromStr for Hosting {
    type Err = NotHosting;

    fn from_str(origin: &str) -> Result<Self, NotHosting> {
        let (scheme, rest) = if let Some(rest) = origin.strip_prefix("https://") {
            (Scheme::Https, rest)
        } else if let Some(rest) = origin.strip_prefix("http://") {
            (Scheme::Http, rest)
        } else {
            return Err(NotHosting);
        };
        let rest = rest.strip_suffix('/').unwrap_or(rest);
        let (base, port) = match rest.rsplit_once(':') {
            Some((base, port)) => (base, Some(port.parse().map_err(|_| NotHosting)?)),
            None => (rest, None),
        };
        if base.is_empty() || !base.split('.').all(|label| is_label(label.as_bytes())) {
            return Err(NotHosting);
        }
        Ok(Self {
            scheme,
            base: base.to_owned(),
            port,
        })
    }
}

impl Scheme {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Https => "https",
        }
    }
}

impl fmt::Display for Hosting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}://{}", self.scheme.as_str(), self.base)?;
        self.port.map_or(Ok(()), |port| write!(f, ":{port}"))
    }
}

impl Hosting {
    /// The space and the version of an app whose origin a request to
    /// `uri` with `headers` is to, if its host is
    /// `<shown>.<space>.<base>`.
    pub(crate) fn hosted(&self, uri: &Uri, headers: &HeaderMap) -> Option<(String, Shown)> {
        self.at(&host(uri, headers)?.to_ascii_lowercase())
    }

    /// The space and the version of an app whose origin is at `host`, in
    /// lowercase, whatever its port.
    pub(crate) fn at(&self, host: &str) -> Option<(String, Shown)> {
        self.site(host.split(':').next()?)
    }

    /// The space and the version of an app whose origin is at `name`, in
    /// lowercase, if it is `<shown>.<space>.<base>`.
    pub(crate) fn site(&self, name: &str) -> Option<(String, Shown)> {
        let labels = name.strip_suffix(&self.base)?.strip_suffix('.')?;
        let (shown, space) = labels.split_once('.')?;
        if !is_label(space.as_bytes()) {
            return None;
        }
        Some((space.to_owned(), shown.parse().ok()?))
    }

    /// The origin of `shown` of `space`.
    pub(crate) fn origin(&self, space: &str, shown: &Shown) -> String {
        format!("{}://{}", self.scheme.as_str(), self.host(space, shown))
    }

    /// The host of the origin of `shown` of `space`, with its port if
    /// it has one.
    pub(crate) fn host(&self, space: &str, shown: &Shown) -> String {
        let port = self.port.map(|port| format!(":{port}")).unwrap_or_default();
        format!("{shown}.{space}.{}{port}", self.base)
    }

    /// Whether browsers reach the origins over TLS alone.
    #[must_use]
    pub const fn is_secure(&self) -> bool {
        matches!(self.scheme, Scheme::Https)
    }

    /// The port the origins name, if they name one.
    #[must_use]
    pub const fn port(&self) -> Option<u16> {
        self.port
    }

    /// Whether `name`, in lowercase, is the base domain.
    pub(crate) fn is_base(&self, name: &str) -> bool {
        self.base == name
    }

    /// Whether `name`, in lowercase, is the base domain or one below it.
    pub(crate) fn covers(&self, name: &str) -> bool {
        name.strip_suffix(&self.base)
            .is_some_and(|below| below.is_empty() || below.ends_with('.'))
    }
}

#[cfg(test)]
mod tests {
    use hyper::Uri;
    use hyper::header::{HOST, HeaderMap, HeaderValue};

    use super::{Hosting, NotHosting};

    fn asked(host: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        let _none = headers.insert(HOST, HeaderValue::from_str(host).expect("a host"));
        headers
    }

    #[test]
    fn an_origin_of_apps_is_a_scheme_a_domain_and_a_port() {
        for origin in [
            "https://apps.example",
            "http://localhost:18480",
            "https://a.b.example:8443",
        ] {
            let hosting: Hosting = origin.parse().expect("an origin");
            assert_eq!(hosting.to_string(), origin);
        }
        assert_eq!(
            "https://apps.example/"
                .parse::<Hosting>()
                .map(|h| h.to_string()),
            Ok("https://apps.example".to_owned())
        );
        for origin in [
            "apps.example",
            "ftp://apps.example",
            "https://",
            "https://Apps.example",
            "https://apps..example",
            "https://apps.example:port",
            "https://apps.example:70000",
            "https://apps.example/path",
            "https://-apps.example",
        ] {
            assert_eq!(origin.parse::<Hosting>(), Err(NotHosting), "{origin}");
        }
    }

    #[test]
    fn a_host_two_labels_below_the_base_names_an_app_and_its_space() {
        let hosting: Hosting = "http://localhost:18480".parse().expect("an origin");
        let uri = Uri::from_static("/notes/1");
        let hosted = hosting.hosted(&uri, &asked("notes.default.localhost:18480"));
        assert_eq!(
            hosted.map(|(space, app)| (space, app.to_string())),
            Some(("default".to_owned(), "notes".to_owned()))
        );
        let shouted = hosting.hosted(&uri, &asked("Notes.Default.LOCALHOST"));
        assert!(shouted.is_some(), "hosts are not case sensitive");
        for host in [
            "localhost:18480",
            "default.localhost",
            "a.notes.default.localhost",
            "notes.default.localhost.evil",
            "notes.defaultlocalhost",
            "notes.-x.localhost",
            "no_te.default.localhost",
        ] {
            assert_eq!(hosting.hosted(&uri, &asked(host)), None, "{host}");
        }
    }

    #[test]
    fn an_absolute_uri_names_its_host() {
        let hosting: Hosting = "https://apps.example".parse().expect("an origin");
        let uri = Uri::from_static("https://notes.default.apps.example/x");
        let hosted = hosting.hosted(&uri, &asked("other.example"));
        assert_eq!(hosted.map(|(space, _)| space), Some("default".to_owned()));
    }

    #[test]
    fn an_app_has_an_origin_below_the_base() {
        let hosting: Hosting = "http://localhost:18480".parse().expect("an origin");
        let app = "notes".parse().expect("an app's name");
        assert_eq!(
            hosting.origin("default", &app),
            "http://notes.default.localhost:18480"
        );
        let tls: Hosting = "https://apps.example".parse().expect("an origin");
        assert_eq!(
            tls.origin("default", &app),
            "https://notes.default.apps.example"
        );
    }
}
