//! How a node answers HTTP requests, by the options that ask it to.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::path::PathBuf;

use oleaph_crypto::ic::RootKey;
use oleaph_crypto::{Callers, Trust};
use oleaph_http::{Door, Hosting, Keeping};
use oleaph_meta::NamespaceName;

use crate::args::{Certificate, UsageError, addr, read};

/// The option that has it answer them as they come.
const PLAIN: &str = "--http";
/// The one that says of which algorithms callers' keys may be.
const CALLERS: &str = "--http-callers";
/// The one that names the Internet Computer to trust.
const ROOT_KEY: &str = "--http-ic-root-key";
/// The one that gives each app an origin of its own.
const APPS: &str = "--http-apps";
/// The one that names who says which app a domain is of.
const DOMAINS: &str = "--http-domains";
/// The one that says how much it keeps of the pages its apps draw.
const PAGES: &str = "--http-pages";
/// Those that open a namespace.
const QUERIES: &str = "--http-gql";
const SEARCHES: &str = "--http-search";

/// Those that have it end what is encrypted itself.
const SECURE: &str = "--https";
const CERTIFICATE: &str = "--https-cert";
const KEY: &str = "--https-key";

/// Where a node answers HTTP requests.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Entrances {
    /// As they come: something in front ends what is encrypted, or they
    /// come from the machine itself.
    Plain(SocketAddr),
    /// Over TLS, as the edge browsers reach.
    Edge {
        /// Where.
        addr: SocketAddr,
        /// What it encrypts with.
        certificate: Certificate,
        /// Where it sends those who come without to `addr`, if it does.
        plain: Option<SocketAddr>,
    },
}

/// How much a node keeps of the pages its apps draw, in MiB: what
/// `--http-pages` gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pages {
    memory: usize,
    disk: usize,
}

impl Pages {
    /// Reads `<memory>,<disk>`.
    fn read(text: &str) -> Option<Self> {
        let bytes = |mib: &str| mib.parse::<usize>().ok()?.checked_mul(1 << 20);
        let (memory, disk) = text.split_once(',')?;
        Some(Self {
            memory: bytes(memory)?,
            disk: bytes(disk)?,
        })
    }

    /// How it keeps them, those on disk below `dir`.
    #[must_use]
    pub fn keeping(self, dir: PathBuf) -> Keeping {
        let keeping = Keeping::in_memory(self.memory);
        if self.disk == 0 {
            keeping
        } else {
            keeping.on_disk(dir, self.disk)
        }
    }
}

impl Default for Pages {
    /// 64 MiB in memory, and 1 GiB on disk.
    fn default() -> Self {
        Self {
            memory: 64 << 20,
            disk: 1 << 30,
        }
    }
}

/// How a node answers HTTP requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Http {
    entrances: Entrances,
    trust: Trust,
    apps: Option<Hosting>,
    domains: Option<SocketAddr>,
    pages: Pages,
    open: BTreeSet<(Door, NamespaceName)>,
}

impl Http {
    /// Where it answers them.
    #[must_use]
    pub const fn entrances(&self) -> &Entrances {
        &self.entrances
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

    /// How much it keeps of the pages its apps draw.
    #[must_use]
    pub const fn pages(&self) -> Pages {
        self.pages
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
        Door::Queries => QUERIES,
        Door::Searches => SEARCHES,
    }
}

/// What the options read so far ask, in whatever order they come.
#[derive(Debug, Default)]
pub(in crate::args) struct Asked {
    addr: Option<SocketAddr>,
    secure: Option<SocketAddr>,
    chain: Option<PathBuf>,
    key: Option<PathBuf>,
    callers: Option<Callers>,
    root_key: Option<RootKey>,
    apps: Option<Hosting>,
    domains: Option<SocketAddr>,
    pages: Option<Pages>,
    open: BTreeSet<(Door, NamespaceName)>,
}

impl Asked {
    /// Takes `option`, one of those that start with `--http`, or unknown, and
    /// its `value`.
    pub(in crate::args) fn note(
        &mut self,
        option: &str,
        mut value: impl FnMut(&'static str) -> Result<String, UsageError>,
    ) -> Result<(), UsageError> {
        match option {
            PLAIN => self.addr = Some(read(PLAIN, &value(PLAIN)?, addr)?),
            SECURE => self.secure = Some(read(SECURE, &value(SECURE)?, addr)?),
            CERTIFICATE => self.chain = Some(value(CERTIFICATE)?.into()),
            KEY => self.key = Some(value(KEY)?.into()),
            // `classical` lets callers' keys be of any algorithm.
            CALLERS => {
                let classical =
                    |named: &str| (named == "classical").then_some(Callers::AnyAlgorithm);
                self.callers = Some(read(CALLERS, &value(CALLERS)?, classical)?);
            }
            // `mainnet`, or a key's DER in hex.
            ROOT_KEY => {
                self.root_key = Some(read(ROOT_KEY, &value(ROOT_KEY)?, |text| text.parse().ok())?);
            }
            APPS => self.apps = Some(read(APPS, &value(APPS)?, |text| text.parse().ok())?),
            DOMAINS => self.domains = Some(read(DOMAINS, &value(DOMAINS)?, addr)?),
            PAGES => self.pages = Some(read(PAGES, &value(PAGES)?, Pages::read)?),
            QUERIES => self.open(Door::Queries, &value(QUERIES)?)?,
            SEARCHES => self.open(Door::Searches, &value(SEARCHES)?)?,
            _ => return Err(UsageError::Option(option.to_owned())),
        }
        Ok(())
    }

    /// Takes one more namespace that the option of a `door` opens.
    fn open(&mut self, door: Door, text: &str) -> Result<(), UsageError> {
        let named = read(opening(door), text, |text| text.parse().ok())?;
        self.open.extend([(door, named)]);
        Ok(())
    }

    /// Where it answers: nowhere without `--http` or `--https`.
    fn entrances(&mut self) -> Result<Option<Entrances>, UsageError> {
        let certificate =
            Certificate::given((CERTIFICATE, self.chain.take()), (KEY, self.key.take()))?;
        match (self.secure, certificate) {
            (Some(addr), Some(certificate)) => Ok(Some(Entrances::Edge {
                addr,
                certificate,
                plain: self.addr,
            })),
            (Some(_), None) => Err(UsageError::Without(SECURE, CERTIFICATE)),
            (None, Some(_)) => Err(UsageError::Without(CERTIFICATE, SECURE)),
            (None, None) => Ok(self.addr.map(Entrances::Plain)),
        }
    }

    /// All that they ask: nothing without `--http` or `--https`, beside which
    /// alone the others mean something.
    pub(in crate::args) fn settled(mut self) -> Result<Option<Http>, UsageError> {
        let Some(entrances) = self.entrances()? else {
            let given = [
                (CALLERS, self.callers.is_some()),
                (ROOT_KEY, self.root_key.is_some()),
                (APPS, self.apps.is_some()),
                (DOMAINS, self.domains.is_some()),
                (PAGES, self.pages.is_some()),
            ];
            let given = given.into_iter().filter(|(_, is_given)| *is_given);
            let opened = self.open.iter().map(|(door, _)| opening(*door));
            let first = given.map(|(flag, _)| flag).chain(opened).next();
            return first.map_or(Ok(None), |flag| Err(UsageError::Without(flag, PLAIN)));
        };
        // A domain stands for the origin of its app.
        if self.domains.is_some() && self.apps.is_none() {
            return Err(UsageError::Without(DOMAINS, APPS));
        }
        // Browsers would ask for what is not there.
        let insecure = self.apps.as_ref().is_some_and(|apps| !apps.is_secure());
        if insecure && matches!(entrances, Entrances::Edge { .. }) {
            return Err(UsageError::Both(SECURE, "--http-apps http://"));
        }
        let trust = match (self.callers.unwrap_or_default(), self.root_key) {
            (Callers::AnyAlgorithm, Some(root)) => Trust::internet_computer(root),
            (_, Some(_)) => {
                return Err(UsageError::Without(ROOT_KEY, "--http-callers classical"));
            }
            (callers, None) => Trust::keys_only().with(callers),
        };
        Ok(Some(Http {
            entrances,
            trust,
            apps: self.apps,
            domains: self.domains,
            pages: self.pages.unwrap_or_default(),
            open: self.open,
        }))
    }
}

#[cfg(test)]
mod tests {
    use oleaph_crypto::ic::RootKey;
    use oleaph_crypto::{Callers, Trust};
    use oleaph_http::Keeping;

    use super::{Certificate, Entrances, Http};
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
        assert_eq!(
            plain.entrances(),
            &Entrances::Plain("127.0.0.1:8080".parse().unwrap())
        );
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
    fn a_node_is_the_edge_itself_where_it_has_a_certificate() {
        let edge = "--https [::]:443 --https-cert c.pem --https-key k.pem";
        let told = |plain: Option<&str>| Entrances::Edge {
            addr: "[::]:443".parse().unwrap(),
            certificate: Certificate::new("c.pem".into(), "k.pem".into()),
            plain: plain.map(|plain| plain.parse().unwrap()),
        };
        let entrances = |options: &str| http(options).unwrap().unwrap().entrances().clone();
        assert_eq!(entrances(edge), told(None));
        let both = format!("{edge} --http [::]:80 --http-apps https://apps.example");
        assert_eq!(entrances(&both), told(Some("[::]:80")));
        for (options, lost, other) in [
            ("--https [::]:443", "--https", "--https-cert"),
            (
                "--https [::]:443 --https-cert c",
                "--https-cert",
                "--https-key",
            ),
            (
                "--https [::]:443 --https-key k",
                "--https-key",
                "--https-cert",
            ),
            (
                "--http [::]:80 --https-cert c --https-key k",
                "--https-cert",
                "--https",
            ),
        ] {
            assert_eq!(
                http(options),
                Err(UsageError::Without(lost, other)),
                "{options}"
            );
        }
        assert_eq!(
            http(&format!("{edge} --http-apps http://apps.example")),
            Err(UsageError::Both("--https", "--http-apps http://"))
        );
        let unknown = http(&format!("{edge} --https-port 443"));
        assert_eq!(unknown, Err(UsageError::Option("--https-port".to_owned())));
    }

    #[test]
    fn a_node_keeps_as_many_pages_as_it_is_told() {
        let keeping = |options| answered(options).pages().keeping("d/pages".into());
        let mib = 1 << 20;
        let unless = Keeping::in_memory(64 * mib).on_disk("d/pages".into(), 1024 * mib);
        assert_eq!(keeping(""), unless);
        let both = Keeping::in_memory(3 * mib).on_disk("d/pages".into(), mib);
        assert_eq!(keeping("--http-pages 3,1"), both);
        assert_eq!(keeping("--http-pages 0,0"), Keeping::in_memory(0));
        assert_eq!(
            http("--http-pages 3,1"),
            Err(UsageError::Without("--http-pages", "--http"))
        );
        for unread in ["3", "3,", "3,1,1", "-1,1", "3,18446744073709551615"] {
            let told = http(&format!("--http 127.0.0.1:8080 --http-pages {unread}"));
            assert!(matches!(told, Err(UsageError::Value { .. })), "{unread}");
        }
        let other = http("--http 127.0.0.1:8080 --http-page 3,1");
        assert_eq!(other, Err(UsageError::Option("--http-page".to_owned())));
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
