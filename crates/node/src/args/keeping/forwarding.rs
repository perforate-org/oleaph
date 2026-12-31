//! Where the logs of a space are sent on to, as the command line says it.

use std::collections::BTreeSet;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use oleaph_keeper::Files;
use oleaph_objects::PlaceName;
use oleaph_otlp::{Collector, Headers};

use super::{Row, listed};
use crate::args::archival::{access, files};
use crate::args::looking::Source;
use crate::args::{Joining, Joins, Taken, UsageError, read};

/// What the address of a collector begins with, before its URL.
const COLLECTOR: &str = "otlp+";

/// How long logs are put together for one file unless told.
const TOGETHER: Duration = Duration::from_secs(5 * 60);

/// Where logs are sent.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Outlet {
    /// To what takes them in at once.
    Collector(Arc<Collector>),
    /// To files, each with what came in the period of these.
    Files(Files),
}

/// Where logs are sent, and what that is called.
#[derive(Debug, Clone)]
pub struct Destination {
    name: PlaceName,
    outlet: Outlet,
}

impl Destination {
    /// The one that `row` says.
    fn open(row: &Row<'_>) -> io::Result<Self> {
        let name = row.name.clone();
        let outlet = match row.address.strip_prefix(COLLECTOR) {
            Some(_) if row.period.is_some() => {
                return Err(io::Error::other(
                    "a collector is sent what is new at once: leave out `every`",
                ));
            }
            Some(url) => {
                let headers = row.keys.map(access::<Headers>).transpose()?;
                let collector = Collector::new(url, headers.unwrap_or_default())?;
                Outlet::Collector(Arc::new(collector))
            }
            None if row.address.starts_with(oleaph_filecoin::Site::SCHEME) => {
                return Err(io::Error::other(
                    "logs are many short files, each of which costs a fee on Filecoin",
                ));
            }
            None => {
                let files = files(name.clone(), row.address, row.keys)?;
                Outlet::Files(files.every(row.period.unwrap_or(TOGETHER)))
            }
        };
        Ok(Self { name, outlet })
    }

    /// What it is called.
    #[must_use]
    pub const fn name(&self) -> &PlaceName {
        &self.name
    }

    /// Where it is.
    #[must_use]
    pub const fn outlet(&self) -> &Outlet {
        &self.outlet
    }
}

/// The file that says where logs are sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Destinations(PathBuf);

impl Destinations {
    /// Each, as the file says it.
    ///
    /// # Errors
    ///
    /// When it does not read, or names something that is no such place.
    pub fn open(&self) -> io::Result<Vec<Destination>> {
        listed(&self.0, Destination::open)
    }
}

/// How long the logs are sent on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Lasting {
    /// Until what there is was sent.
    Once,
    /// As they come, until the process ends.
    On,
}

/// Which logs of a space are sent on, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Forwarding {
    joining: Joining,
    destinations: Destinations,
    sources: BTreeSet<Source>,
    lasting: Lasting,
}

impl Forwarding {
    /// Reads the arguments after `forward`.
    pub(in crate::args) fn parse(
        mut args: impl Iterator<Item = String>,
    ) -> Result<Self, UsageError> {
        let list = args.next().ok_or(UsageError::Missing("<places>"))?;
        let (mut joins, mut sources) = (Joins::default(), BTreeSet::new());
        let mut lasting = Lasting::On;
        while let Some(arg) = args.next() {
            if joins.take(&arg, &mut args)? == Taken::Taken {
                continue;
            }
            match arg.as_str() {
                "--once" => lasting = Lasting::Once,
                option if option.starts_with('-') => return Err(UsageError::Option(arg)),
                name => {
                    // Whoever controls a space sees nothing of the nodes.
                    let of_space = |text: &str| text.parse().ok().filter(|of| *of != Source::Node);
                    let _new = sources.insert(read("forward", name, of_space)?);
                }
            }
        }
        Ok(Self {
            joining: joins.joining()?,
            destinations: Destinations(list.into()),
            sources,
            lasting,
        })
    }

    /// How a controller of the space joins its cluster.
    #[must_use]
    pub const fn joining(&self) -> &Joining {
        &self.joining
    }

    /// What logged them: everything in the space if it names nothing.
    #[must_use]
    pub const fn sources(&self) -> &BTreeSet<Source> {
        &self.sources
    }

    /// How long it lasts.
    #[must_use]
    pub const fn lasting(&self) -> Lasting {
        self.lasting
    }

    /// Where they are sent.
    #[must_use]
    pub const fn destinations(&self) -> &Destinations {
        &self.destinations
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::PathBuf;
    use std::time::Duration;
    use std::{fs, io};

    use super::{Destination, Destinations, Forwarding, Lasting, Outlet, Source};
    use crate::args::UsageError;

    /// Those that the file at `path` says, once it is `text`.
    pub(crate) fn opened(path: PathBuf, text: &str) -> io::Result<Vec<Destination>> {
        fs::write(&path, text)?;
        Destinations(path).open()
    }

    fn parse(words: &str) -> Result<Forwarding, UsageError> {
        Forwarding::parse(words.split_whitespace().map(str::to_owned))
    }

    #[test]
    fn it_is_told_what_to_send_and_how_long() {
        let joins = "--dir d --charter c";
        let all = parse(&format!("places {joins}")).unwrap();
        assert!(all.sources().is_empty());
        assert_eq!(all.lasting(), Lasting::On);
        assert_eq!(all.joining().space().as_str(), "default");
        let some = parse(&format!("places shop @database {joins} --once")).unwrap();
        let named = ["shop".parse().unwrap(), Source::Database];
        assert!(some.sources().iter().eq(&named));
        assert_eq!(some.lasting(), Lasting::Once);
        for bad in ["", "places", "places --dir d"] {
            assert!(matches!(parse(bad), Err(UsageError::Missing(_))), "{bad}");
        }
        for bad in ["@node", "No/App"] {
            assert!(parse(&format!("places {bad} {joins}")).is_err(), "{bad}");
        }
        let unknown = parse(&format!("places --twice {joins}"));
        assert_eq!(unknown, Err(UsageError::Option("--twice".to_owned())));
    }

    #[test]
    fn a_file_says_where_they_go() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
        let forwarding = parse(&format!("{} --dir d --charter c", path("places"))).unwrap();
        let places = Destinations(path("places").into());
        assert_eq!(forwarding.destinations(), &places);
        let open = |text: &str| opened(path("places").into(), text);
        fs::write(path("headers"), "x-key: 1\n").unwrap();
        let headers = path("headers");
        let there = open(&format!(
            "# mine\nseen otlp+https://host/v1/logs {headers}\nopen otlp+http://host/v1/logs\n\
             here {0}\nslow {0} every 60\n",
            path("logs")
        ));
        let there = there.unwrap();
        let names: Vec<_> = there.iter().map(|to| to.name().as_str()).collect();
        assert_eq!(names, ["seen", "open", "here", "slow"]);
        let periods = there.iter().map(|to| match to.outlet() {
            Outlet::Collector(_) => None,
            Outlet::Files(files) => Some(files.period()),
        });
        let of = |minutes: u64| Some(Duration::from_secs(60 * minutes));
        assert_eq!(periods.collect::<Vec<_>>(), [None, None, of(5), of(60)]);
        for bad in [
            "",
            "seen otlp+host",
            "seen otlp+https://host/v1/logs every 5",
            "seen otlp+https://host/v1/logs none",
            "a here\na there",
        ] {
            assert!(open(bad).is_err(), "{bad}");
        }
        let cold = open("cold filecoin://calibration/f01/logs none");
        let why = cold.unwrap_err().to_string();
        assert!(why.contains("costs a fee on Filecoin"), "{why}");
    }
}
