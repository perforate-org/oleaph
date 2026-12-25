//! How a node answers HTTP requests, by the options that ask it to.

use std::collections::BTreeSet;
use std::net::SocketAddr;

use oleaph_crypto::ic::RootKey;
use oleaph_crypto::{Callers, Trust};
use oleaph_http::Hosting;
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
    gql: BTreeSet<NamespaceName>,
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

    /// The namespaces whose graphs anyone who reaches it may query.
    #[must_use]
    pub const fn gql(&self) -> &BTreeSet<NamespaceName> {
        &self.gql
    }
}

/// What the options read so far ask, in whatever order they come.
#[derive(Debug, Default)]
pub(super) struct Asked {
    addr: Option<SocketAddr>,
    callers: Option<Callers>,
    root_key: Option<RootKey>,
    apps: Option<Hosting>,
    gql: BTreeSet<NamespaceName>,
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

    /// Takes one more namespace that `--http-gql` opens to queries.
    pub(super) fn gql(&mut self, text: &str) -> Result<(), UsageError> {
        let named = read("--http-gql", text, |text| text.parse().ok())?;
        self.gql.extend([named]);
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
                ("--http-gql", !self.gql.is_empty()),
            ];
            return match given.into_iter().find(|(_, is_given)| *is_given) {
                Some((flag, _)) => Err(UsageError::Without(flag, "--http")),
                None => Ok(None),
            };
        };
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
            gql: self.gql,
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
        for unread in [
            "--http 127.0.0.1:8080 --http-callers any",
            "--http 127.0.0.1:8080 --http-gql /",
            "--http here",
        ] {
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
    fn a_node_answers_the_queries_of_the_namespaces_it_is_told() {
        let open = answered("--http-gql notes --http-gql games");
        let named: Vec<_> = open.gql().iter().map(ToString::to_string).collect();
        assert_eq!(named, ["games", "notes"]);
        assert!(answered("").gql().is_empty(), "none unless asked");
        assert_eq!(
            http("--http-gql notes"),
            Err(UsageError::Without("--http-gql", "--http"))
        );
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
}
