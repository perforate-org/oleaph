//! How a node answers HTTP requests, by the options that ask it to.

use std::collections::BTreeSet;
use std::net::SocketAddr;

use oleaph_crypto::ic::RootKey;
use oleaph_crypto::{Callers, Trust};
use oleaph_http::{Door, Hosting};
use oleaph_meta::NamespaceName;

use super::{UsageError, addr, read};

/// The option that names the Internet Computer to trust.
const ROOT_KEY: &str = "--http-ic-root-key";

/// How a node answers HTTP requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Http {
    addr: SocketAddr,
    trust: Trust,
    apps: Option<Hosting>,
    domains: Option<SocketAddr>,
    open: BTreeSet<(Door, NamespaceName)>,
}

impl Http {
    /// Where it answers them.
    #[must_use]
    pub const fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// What it checks the chains of the callers that sign them with.
    #[must_use]
    pub const fn trust(&self) -> &Trust {
        &self.trust
    }

    /// Where it serves each app at an origin of its own, if it does.
    #[must_use]
    pub const fn apps(&self) -> Option<&Hosting> {
        self.apps.as_ref()
    }

    /// The name server that tells it which app a domain is of, if it serves
    /// apps at domains of their own.
    #[must_use]
    pub const fn domains(&self) -> Option<SocketAddr> {
        self.domains
    }

    /// The namespaces that anyone who reaches it may read, and how.
    #[must_use]
    pub const fn open(&self) -> &BTreeSet<(Door, NamespaceName)> {
        &self.open
    }
}

/// The option that opens a namespace through a `door`.
const fn opening(door: Door) -> &'static str {
    match door {
        Door::Queries => "--http-gql",
        Door::Searches => "--http-search",
    }
}

/// What the options read so far ask, in whatever order they come.
#[derive(Debug, Default)]
pub(super) struct Asked {
    addr: Option<SocketAddr>,
    callers: Option<Callers>,
    root_key: Option<RootKey>,
    apps: Option<Hosting>,
    domains: Option<SocketAddr>,
    open: BTreeSet<(Door, NamespaceName)>,
}

impl Asked {
    /// Takes the address `--http` gives.
    pub(super) fn at(&mut self, text: &str) -> Result<(), UsageError> {
        self.addr = Some(read("--http", text, addr)?);
        Ok(())
    }

    /// Takes the algorithms `--http-callers` lets callers' keys be of:
    /// `classical` lets any.
    pub(super) fn callers(&mut self, text: &str) -> Result<(), UsageError> {
        let classical = |named: &str| (named == "classical").then_some(Callers::AnyAlgorithm);
        self.callers = Some(read("--http-callers", text, classical)?);
        Ok(())
    }

    /// Takes the root key of the Internet Computer `--http-ic-root-key`
    /// trusts: `mainnet`, or a key's DER in hex.
    pub(super) fn root_key(&mut self, text: &str) -> Result<(), UsageError> {
        self.root_key = Some(read(ROOT_KEY, text, |text| text.parse().ok())?);
        Ok(())
    }

    /// Takes the origin under which `--http-apps` gives each app its own.
    pub(super) fn apps(&mut self, text: &str) -> Result<(), UsageError> {
        self.apps = Some(read("--http-apps", text, |text| text.parse().ok())?);
        Ok(())
    }

    /// Takes the name server `--http-domains` has say which app a domain is
    /// of.
    pub(super) fn domains(&mut self, text: &str) -> Result<(), UsageError> {
        self.domains = Some(read("--http-domains", text, addr)?);
        Ok(())
    }

    /// Takes one more namespace that the option of a `door` opens.
    pub(super) fn open(&mut self, door: Door, text: &str) -> Result<(), UsageError> {
        let named = read(opening(door), text, |text| text.parse().ok())?;
        self.open.extend([(door, named)]);
        Ok(())
    }

    /// All that they ask: nothing without `--http`, beside which alone the
    /// others mean something.
    pub(super) fn settled(self) -> Result<Option<Http>, UsageError> {
        let Some(addr) = self.addr else {
            let given = [
                ("--http-callers", self.callers.is_some()),
                (ROOT_KEY, self.root_key.is_some()),
                ("--http-apps", self.apps.is_some()),
                ("--http-domains", self.domains.is_some()),
            ];
            let given = given.into_iter().filter(|(_, is_given)| *is_given);
            let opened = self.open.iter().map(|(door, _)| opening(*door));
            let first = given.map(|(flag, _)| flag).chain(opened).next();
            return first.map_or(Ok(None), |flag| Err(UsageError::Without(flag, "--http")));
        };
        // A domain stands for the origin of its app.
        if self.domains.is_some() && self.apps.is_none() {
            return Err(UsageError::Without("--http-domains", "--http-apps"));
        }
        let trust = match (self.callers.unwrap_or_default(), self.root_key) {
            (Callers::AnyAlgorithm, Some(root)) => Trust::internet_computer(root),
            (_, Some(_)) => {
                return Err(UsageError::Without(ROOT_KEY, "--http-callers classical"));
            }
            (callers, None) => Trust::keys_only().with(callers),
        };
        Ok(Some(Http {
            addr,
            trust,
            apps: self.apps,
            domains: self.domains,
            open: self.open,
        }))
    }
}

#[cfg(test)]
mod tests {
    use oleaph_crypto::ic::RootKey;
    use oleaph_crypto::{Callers, Trust};

    use super::Http;
    use crate::args::{Invocation, UsageError, parse};

    /// What a node told `options` does with HTTP.
    fn http(options: &str) -> Result<Option<Http>, UsageError> {
        let line = format!("run --id 4 --dir d --listen [::1]:1 {options}");
        let told = parse(line.split_whitespace().map(str::to_owned))?;
        Ok(if let Invocation::Run(settings) = told {
            settings.http().cloned()
        } else {
            None
        })
    }

    /// What a node that answers it, told `options` as well, does with HTTP.
    fn answered(options: &str) -> Http {
        let told = http(&format!("--http 127.0.0.1:8080 {options}"));
        told.unwrap().expect("it answers")
    }

    #[test]
    fn a_node_answers_http_requests_that_call_apps() {
        let plain = answered("");
        assert_eq!(plain.addr(), "127.0.0.1:8080".parse().unwrap());
        assert_eq!(plain.trust(), &Trust::keys_only());
        assert_eq!(http(""), Ok(None), "none unless asked");
        let classical = answered("--http-callers classical");
        assert_eq!(
            classical.trust(),
            &Trust::keys_only().with(Callers::AnyAlgorithm)
        );
        assert_eq!(
            http("--http-callers classical"),
            Err(UsageError::Without("--http-callers", "--http"))
        );
        for unread in ["--http 127.0.0.1:8080 --http-callers any", "--http here"] {
            assert!(
                matches!(http(unread), Err(UsageError::Value { .. })),
                "{unread}"
            );
        }
    }

    #[test]
    fn a_node_may_trust_the_internet_computer() {
        let named = RootKey::mainnet().to_string();
        for key in ["mainnet", &named] {
            let told = answered(&format!(
                "--http-ic-root-key {key} --http-callers classical"
            ));
            assert_eq!(
                told.trust(),
                &Trust::internet_computer(RootKey::mainnet()),
                "{key}"
            );
        }
        assert_eq!(
            http("--http 127.0.0.1:8080 --http-ic-root-key mainnet"),
            Err(UsageError::Without(
                "--http-ic-root-key",
                "--http-callers classical"
            )),
            "Internet Identity signs classically"
        );
        assert_eq!(
            http("--http-ic-root-key mainnet"),
            Err(UsageError::Without("--http-ic-root-key", "--http"))
        );
        assert!(matches!(
            http("--http 127.0.0.1:8080 --http-callers classical --http-ic-root-key 00"),
            Err(UsageError::Value { .. })
        ));
    }

    #[test]
    fn a_node_lets_anyone_read_the_namespaces_it_is_told_as_it_is_told() {
        let told = answered("--http-gql notes --http-search notes --http-gql games");
        let open: Vec<_> = told
            .open()
            .iter()
            .map(|(door, name)| format!("{name} to {door}"))
            .collect();
        assert_eq!(
            open,
            ["games to queries", "notes to queries", "notes to searches"]
        );
        assert!(answered("").open().is_empty(), "none unless asked");
        for flag in ["--http-gql", "--http-search"] {
            assert_eq!(
                http(&format!("{flag} notes")),
                Err(UsageError::Without(flag, "--http"))
            );
            assert!(matches!(
                http(&format!("--http 127.0.0.1:8080 {flag} /")),
                Err(UsageError::Value { option, .. }) if option == flag
            ));
        }
    }

    #[test]
    fn a_node_gives_each_app_an_origin_under_the_one_it_is_told() {
        let hosted = answered("--http-apps https://apps.example");
        assert_eq!(
            hosted.apps().map(ToString::to_string).as_deref(),
            Some("https://apps.example")
        );
        assert!(answered("").apps().is_none(), "none unless asked");
        assert_eq!(
            http("--http-apps https://apps.example"),
            Err(UsageError::Without("--http-apps", "--http"))
        );
        assert!(matches!(
            http("--http 127.0.0.1:8080 --http-apps apps.example"),
            Err(UsageError::Value { .. })
        ));
    }
    #[test]
    fn a_node_serves_domains_beside_the_origins_of_apps() {
        let both = answered("--http-apps https://apps.example --http-domains 127.0.0.53:53");
        assert_eq!(both.domains(), "127.0.0.53:53".parse().ok());
        assert!(answered("").domains().is_none(), "none unless asked");
        assert_eq!(
            http("--http-domains 127.0.0.53:53"),
            Err(UsageError::Without("--http-domains", "--http"))
        );
        assert_eq!(
            http("--http 127.0.0.1:8080 --http-domains 127.0.0.53:53"),
            Err(UsageError::Without("--http-domains", "--http-apps"))
        );
    }
}
