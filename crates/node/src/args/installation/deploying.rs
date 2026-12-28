//! An app that is to be put in place with its files, as a command line names
//! it.

use std::net::IpAddr;
use std::path::{Path, PathBuf};

use hyper::Uri;
use oleaph_jobs::PublisherId;
use oleaph_meta::SpaceName;
use oleaph_storage::{AppName, Debut};

use crate::args::{Joining, Joins, Taken, UsageError, read};

/// Where a build leaves an app and its files, unless told.
const BUILT: &str = "dist/oleaph";

/// How an app gets to its space.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Way {
    /// Whoever puts it there joins the space's cluster, as one of its
    /// controllers.
    Joining(Joining),
    /// A CI job asks a node, as a publisher of the app.
    Job(Job),
}

/// A CI job that puts versions of an app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    node: String,
    space: SpaceName,
    publisher: PublisherId,
    doing: Doing,
}

/// What a job does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Doing {
    /// It puts the version.
    Putting,
    /// It tells the audience of the token that the next job is to have, which
    /// puts the version.
    Telling,
}

impl Job {
    /// Where the node that it asks answers.
    #[must_use]
    pub fn node(&self) -> &str {
        &self.node
    }

    /// The space.
    #[must_use]
    pub const fn space(&self) -> &SpaceName {
        &self.space
    }

    /// The number of the publisher whose job it is.
    #[must_use]
    pub const fn publisher(&self) -> PublisherId {
        self.publisher
    }

    /// What it does.
    #[must_use]
    pub const fn doing(&self) -> Doing {
        self.doing
    }
}

/// The origin that `text` is, unless a token sent there would travel in the
/// clear: a server on the same machine alone may do without TLS.
fn origin(text: &str) -> Option<String> {
    let uri: Uri = text.parse().ok()?;
    let host = uri.host()?.trim_matches(['[', ']']);
    let here = host == "localhost" || host.parse().is_ok_and(|ip: IpAddr| ip.is_loopback());
    let safe = uri.scheme_str() == Some("https") || (here && uri.scheme_str() == Some("http"));
    let bare = matches!(uri.path(), "" | "/") && uri.query().is_none();
    (safe && bare).then(|| text.trim_end_matches('/').to_owned())
}

/// An app that is to be put in place with its files, from the folder that a
/// build left, and how.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deploying {
    way: Way,
    app: AppName,
    debut: Debut,
    folder: PathBuf,
}

impl Deploying {
    /// Reads the arguments after `deploy`.
    pub(in crate::args) fn parse(
        mut args: impl Iterator<Item = String>,
    ) -> Result<Self, UsageError> {
        let app = args.next().ok_or(UsageError::Missing("deploy <app>"))?;
        let app = read("deploy", &app, |name| name.parse().ok())?;
        let mut joins = Joins::default();
        let (mut node, mut publisher, mut doing) = (None, None, None);
        let (mut debut, mut folder) = (Debut::Live, PathBuf::from(BUILT));
        while let Some(arg) = args.next() {
            if joins.take(&arg, &mut args)? == Taken::Taken {
                continue;
            }
            match arg.as_str() {
                "--preview" => debut = Debut::Trial,
                "--from" => {
                    let from = args.next().ok_or(UsageError::Missing("--from"))?;
                    folder = PathBuf::from(from);
                }
                "--to" => {
                    let to = args.next().ok_or(UsageError::Missing("--to"))?;
                    node = Some(read("--to", &to, origin)?);
                }
                "--publisher" => {
                    let id = args.next().ok_or(UsageError::Missing("--publisher"))?;
                    publisher = Some(read("--publisher", &id, |id| id.parse().ok())?);
                }
                "--audience" => doing = Some(Doing::Telling),
                _ => return Err(UsageError::Option(arg)),
            }
        }
        let way = match (node, publisher) {
            (None, None) if doing.is_some() => {
                return Err(UsageError::Without("--audience", "--publisher"));
            }
            (None, None) => Way::Joining(joins.joining()?),
            (Some(_), None) => return Err(UsageError::Without("--to", "--publisher")),
            (None, Some(_)) => return Err(UsageError::Without("--publisher", "--to")),
            (Some(node), Some(publisher)) => Way::Job(Job {
                node,
                space: joins.space_alone("--publisher")?,
                publisher,
                doing: doing.unwrap_or(Doing::Putting),
            }),
        };
        Ok(Self {
            way,
            app,
            debut,
            folder,
        })
    }

    /// How it gets there.
    #[must_use]
    pub const fn way(&self) -> &Way {
        &self.way
    }

    /// The app.
    #[must_use]
    pub const fn app(&self) -> &AppName {
        &self.app
    }

    /// Whether the version is to run, or to be tried beside the one that
    /// does.
    #[must_use]
    pub const fn debut(&self) -> Debut {
        self.debut
    }

    /// Where the build left it.
    #[must_use]
    pub fn folder(&self) -> &Path {
        &self.folder
    }
}
