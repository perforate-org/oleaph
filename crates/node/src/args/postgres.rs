//! How a node answers the clients of `PostgreSQL`, by the options that ask
//! it to.

use std::collections::BTreeSet;
use std::io;
use std::net::SocketAddr;
use std::path::PathBuf;

use oleaph_crypto::Principal;
use oleaph_meta::NamespaceName;
use oleaph_postgres::{Guests, Known, Tls};
use zeroize::Zeroizing;

use super::{UsageError, addr, read};

/// The options that say who is let in.
const ANYONE: &str = "--postgres-anyone";
const WRITER: &str = "--postgres-writer";
const OPEN: &str = "--postgres-open";

/// Those that say what proves who the node is.
const CERTIFICATE: &str = "--postgres-cert";
const KEY: &str = "--postgres-key";

/// How a node answers the clients of `PostgreSQL`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Postgres {
    addr: SocketAddr,
    guests: Guests,
    certificate: Option<Certificate>,
}

impl Postgres {
    /// Where it answers them.
    #[must_use]
    pub const fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Whom it lets in.
    #[must_use]
    pub const fn guests(&self) -> &Guests {
        &self.guests
    }

    /// What it encrypts with, if it does.
    #[must_use]
    pub const fn certificate(&self) -> Option<&Certificate> {
        self.certificate.as_ref()
    }
}

/// The files of a certificate and its key, which others may replace while
/// the node runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Certificate {
    chain: PathBuf,
    key: PathBuf,
}

/// What the files of a [`Certificate`] held once.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Held {
    chain: Vec<u8>,
    key: Zeroizing<Vec<u8>>,
}

impl Certificate {
    /// The one in the file `chain`, whose key is in another.
    pub(crate) const fn new(chain: PathBuf, key: PathBuf) -> Self {
        Self { chain, key }
    }

    /// What the files hold now.
    pub(crate) fn held(&self) -> io::Result<Held> {
        let read = |path: &PathBuf| {
            let told = |error| io::Error::other(format!("{}: {error}", path.display()));
            std::fs::read(path).map_err(told)
        };
        Ok(Held {
            chain: read(&self.chain)?,
            key: read(&self.key)?.into(),
        })
    }
}

impl Held {
    /// How to encrypt with it.
    pub(crate) fn tls(&self) -> io::Result<Tls> {
        Tls::new(&self.chain, &self.key).map_err(io::Error::other)
    }

    /// Has `tls` go by it from now on.
    pub(crate) fn renew(&self, tls: &Tls) -> io::Result<()> {
        tls.renew(&self.chain, &self.key).map_err(io::Error::other)
    }
}

/// What the options read so far ask, in whatever order they come.
#[derive(Debug, Default)]
pub(super) struct Asked {
    addr: Option<SocketAddr>,
    anyone: Option<Guests>,
    writers: BTreeSet<Principal>,
    open: BTreeSet<String>,
    chain: Option<PathBuf>,
    key: Option<PathBuf>,
}

impl Asked {
    /// Takes `option`, and its `value` if it has one. It is one of those
    /// that start with `--postgres`, or unknown.
    pub(super) fn note(
        &mut self,
        option: &str,
        mut value: impl FnMut(&'static str) -> Result<String, UsageError>,
    ) -> Result<(), UsageError> {
        match option {
            "--postgres" => self.addr = Some(read("--postgres", &value("--postgres")?, addr)?),
            ANYONE => self.anyone = Some(Guests::Anyone),
            WRITER => {
                let writer: Principal = read(WRITER, &value(WRITER)?, |text| text.parse().ok())?;
                self.writers.extend([writer]);
            }
            OPEN => {
                let name: NamespaceName = read(OPEN, &value(OPEN)?, |text| text.parse().ok())?;
                self.open.extend([name.to_string()]);
            }
            CERTIFICATE => self.chain = Some(value(CERTIFICATE)?.into()),
            KEY => self.key = Some(value(KEY)?.into()),
            _ => return Err(UsageError::Option(option.to_owned())),
        }
        Ok(())
    }

    /// All that they ask: nothing without `--postgres`, beside which alone
    /// the others mean something.
    ///
    /// Who is let in is to be said: that anyone may change everything is
    /// nothing to find out later.
    pub(super) fn settled(self) -> Result<Option<Postgres>, UsageError> {
        let given = [
            (ANYONE, self.anyone.is_some()),
            (WRITER, !self.writers.is_empty()),
            (OPEN, !self.open.is_empty()),
            (CERTIFICATE, self.chain.is_some()),
            (KEY, self.key.is_some()),
        ];
        let mut given = given.into_iter().filter(|(_, is_given)| *is_given);
        let Some(addr) = self.addr else {
            let lost = given.next();
            return lost.map_or(Ok(None), |(flag, _)| {
                Err(UsageError::Without(flag, "--postgres"))
            });
        };
        let guests = match (self.anyone, self.writers, self.open) {
            (Some(_), writers, _) if !writers.is_empty() => {
                return Err(UsageError::Both(ANYONE, WRITER));
            }
            (Some(_), _, open) if !open.is_empty() => return Err(UsageError::Both(ANYONE, OPEN)),
            (Some(anyone), ..) => anyone,
            (None, writers, open) if writers.is_empty() && open.is_empty() => {
                let who = "--postgres-writer, --postgres-open or --postgres-anyone";
                return Err(UsageError::Without("--postgres", who));
            }
            (None, writers, open) => Guests::Known(Known::new(writers, open)),
        };
        let certificate = match (self.chain, self.key) {
            (Some(chain), Some(key)) => Some(Certificate::new(chain, key)),
            (None, None) => None,
            (Some(_), None) => return Err(UsageError::Without(CERTIFICATE, KEY)),
            (None, Some(_)) => return Err(UsageError::Without(KEY, CERTIFICATE)),
        };
        Ok(Some(Postgres {
            addr,
            guests,
            certificate,
        }))
    }
}

#[cfg(test)]
mod tests {
    use oleaph_crypto::Principal;
    use oleaph_postgres::{Guests, Known};

    use super::Postgres;
    use crate::args::{Invocation, UsageError, parse};

    /// How a node told `options` answers the clients of `PostgreSQL`.
    fn told(options: &str) -> Result<Option<Postgres>, UsageError> {
        let line = format!("run --id 4 --dir d --listen [::1]:1 {options}");
        let told = parse(line.split_whitespace().map(str::to_owned))?;
        Ok(if let Invocation::Run(settings) = told {
            settings.postgres().cloned()
        } else {
            None
        })
    }

    /// How one that answers them does, told `options` as well.
    fn answered(options: &str) -> Result<Postgres, UsageError> {
        told(&format!("--postgres 127.0.0.1:5432 {options}")).map(|told| told.expect("it answers"))
    }

    #[test]
    fn it_answers_where_it_says_and_only_once_it_is_said_whom() {
        assert_eq!(told(""), Ok(None));
        let anyone = answered("--postgres-anyone").unwrap();
        assert_eq!(anyone.addr(), "127.0.0.1:5432".parse().unwrap());
        assert_eq!(anyone.guests(), &Guests::Anyone);
        assert_eq!(anyone.certificate(), None);
        assert!(matches!(
            answered(""),
            Err(UsageError::Without("--postgres", _))
        ));
        assert!(matches!(
            told("--postgres here --postgres-anyone"),
            Err(UsageError::Value { option: "--postgres", value }) if value == "here"
        ));
        assert_eq!(
            answered("--postgres-all"),
            Err(UsageError::Option("--postgres-all".to_owned()))
        );
    }

    #[test]
    fn it_knows_who_writes_and_what_is_open() {
        let who = [Principal::from_bytes(&[1]), Principal::from_bytes(&[2])].map(Option::unwrap);
        let [one, other] = who;
        let options = format!(
            "--postgres-writer {one} --postgres-open notes --postgres-writer {other} \
             --postgres-open games"
        );
        let known = Known::new(who.into(), ["notes", "games"].map(str::to_owned).into());
        assert_eq!(answered(&options).unwrap().guests(), &Guests::Known(known));
        for (alone, writers, open) in [
            (format!("--postgres-writer {one}"), vec![one], vec![]),
            (
                "--postgres-open notes".to_owned(),
                vec![],
                vec!["notes".to_owned()],
            ),
        ] {
            let only = Known::new(writers.into_iter().collect(), open.into_iter().collect());
            assert_eq!(answered(&alone).unwrap().guests(), &Guests::Known(only));
            let flag = alone.split(' ').next().unwrap();
            assert!(matches!(
                answered(&format!("--postgres-anyone {alone}")),
                Err(UsageError::Both("--postgres-anyone", with)) if with == flag
            ));
        }
        for (flag, wrong) in [("--postgres-writer", "me"), ("--postgres-open", "/")] {
            assert!(matches!(
                answered(&format!("{flag} {wrong}")),
                Err(UsageError::Value { option, .. }) if option == flag
            ));
        }
    }

    #[test]
    fn a_certificate_goes_with_its_key() {
        let both = "--postgres-anyone --postgres-cert c --postgres-key k";
        assert!(answered(both).unwrap().certificate().is_some());
        for (one, other) in [
            ("--postgres-cert", "--postgres-key"),
            ("--postgres-key", "--postgres-cert"),
        ] {
            let alone = answered(&format!("--postgres-anyone {one} x"));
            assert_eq!(alone, Err(UsageError::Without(one, other)));
        }
    }

    #[test]
    fn nothing_is_said_of_it_where_it_does_not_answer() {
        for (option, flag) in [
            ("--postgres-anyone", "--postgres-anyone"),
            ("--postgres-writer 2vxsx-fae", "--postgres-writer"),
            ("--postgres-open notes", "--postgres-open"),
            ("--postgres-cert c", "--postgres-cert"),
            ("--postgres-key k", "--postgres-key"),
        ] {
            assert_eq!(told(option), Err(UsageError::Without(flag, "--postgres")));
        }
    }
}
