//! An app that is to be put in place with its files, as a command line names
//! it.

use std::path::{Path, PathBuf};

use oleaph_jobs::Right;
use oleaph_storage::{AppName, Config, Debut};

use crate::args::project::job::{Doing, Job};
use crate::args::project::keyed::{self, Keyed};
use crate::args::project::settings::{Place, Settings, Unsettled};
use crate::args::{Joining, Joins, Taken, UsageError, read};

/// Where a build leaves an app and its files, unless told.
const BUILT: &str = "dist/oleaph";

/// How an app gets to its space.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Way {
    /// Whoever puts it there joins the space's cluster, as one of its
    /// controllers, and has it run or tried beside the one that does.
    Joining(Joining, Debut),
    /// A CI job asks a node, as a publisher of the app.
    Job(Job),
}

/// How an app gets to its space, as far as a command line says.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Told {
    /// All of it.
    Way(Way),
    /// What a CI job does, and asks for. The project's settings say the rest.
    Job(Doing, Right),
}

/// An app that is to be put in place with its files, as a command line says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deploying {
    told: Told,
    app: AppName,
    folder: Option<PathBuf>,
    machine: Option<Keyed>,
}

/// An app that is to be put in place with its files, from the folder that a
/// build left, and how.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deployment {
    way: Way,
    app: AppName,
    folder: PathBuf,
    setup: Config,
    machine: Option<Keyed>,
}

impl Deploying {
    /// `machine` putting `app` where the project's settings say, to do what
    /// `right` says.
    pub(super) const fn by(machine: Keyed, app: AppName, right: Right) -> Self {
        Self {
            told: Told::Job(Doing::Putting, right),
            app,
            folder: None,
            machine: Some(machine),
        }
    }

    /// Reads the arguments after `deploy`.
    pub(in crate::args) fn parse(
        mut args: impl Iterator<Item = String>,
    ) -> Result<Self, UsageError> {
        let app = args.next().ok_or(UsageError::Missing("deploy <app>"))?;
        let app = read("deploy", &app, |name| name.parse().ok())?;
        let mut joins = Joins::default();
        let (mut node, mut publisher, mut doing) = (None, None, None);
        let (mut debut, mut folder) = (None, None);
        let (mut pull, mut close) = (None, None);
        let mut machine = keyed::Told::default();
        while let Some(arg) = args.next() {
            if joins.take(&arg, &mut args)? == Taken::Taken || machine.take(&arg, &mut args)? {
                continue;
            }
            match arg.as_str() {
                "--preview" => debut = Some(Debut::Trial),
                "--from" => {
                    let from = args.next().ok_or(UsageError::Missing("--from"))?;
                    folder = Some(PathBuf::from(from));
                }
                "--to" => {
                    let to = args.next().ok_or(UsageError::Missing("--to"))?;
                    node = Some(read("--to", &to, |to| to.parse().ok())?);
                }
                "--publisher" => {
                    let id = args.next().ok_or(UsageError::Missing("--publisher"))?;
                    publisher = Some(read("--publisher", &id, |id| id.parse().ok())?);
                }
                "--audience" => doing = Some(Doing::Telling),
                "--pr" => {
                    let number = args.next().ok_or(UsageError::Missing("--pr"))?;
                    pull = Some(read("--pr", &number, |number| number.parse().ok())?);
                }
                "--close" => close = Some(Right::Closing),
                _ => return Err(UsageError::Option(arg)),
            }
        }
        let right = match (pull, close, debut) {
            (Some(_), _, Some(_)) => return Err(UsageError::Both("--pr", "--preview")),
            (Some(number), Some(closing), None) => closing(number),
            (Some(number), None, None) => Right::PullRequest(number),
            (None, Some(_), _) => return Err(UsageError::Without("--close", "--pr")),
            (None, None, Some(Debut::Trial)) => Right::Candidate,
            (None, None, Some(Debut::Live) | None) => Right::Live,
        };
        let machine = machine.machine()?;
        if machine.is_some() && doing.is_some() {
            return Err(UsageError::Both(keyed::KEY, "--audience"));
        }
        let told = match (node, publisher) {
            (None, None) => match (joins.named(), doing, pull) {
                (None, doing, _) => Told::Job(doing.unwrap_or(Doing::Putting), right),
                (Some(_), None, None) => {
                    let debut = debut.unwrap_or(Debut::Live);
                    let joining = joins.joining()?;
                    if machine.is_some() {
                        return Err(UsageError::Both(keyed::KEY, "--dir"));
                    }
                    Told::Way(Way::Joining(joining, debut))
                }
                (Some(_), Some(_), _) => {
                    return Err(UsageError::Without("--audience", "--publisher"));
                }
                (Some(_), None, Some(_)) => {
                    return Err(UsageError::Without("--pr", "--publisher"));
                }
            },
            (Some(_), None) => return Err(UsageError::Without("--to", "--publisher")),
            (None, Some(_)) => return Err(UsageError::Without("--publisher", "--to")),
            (Some(node), Some(publisher)) => {
                let space = joins.space_alone("--publisher")?;
                let asked = (doing.unwrap_or(Doing::Putting), right);
                Told::Way(Way::Job(Job::new(node, (space, publisher), asked)))
            }
        };
        Ok(Self {
            told,
            app,
            folder,
            machine,
        })
    }

    /// With what the project's settings in `file` say of the app, where the
    /// command line says nothing.
    ///
    /// # Errors
    ///
    /// When the settings cannot be told, or neither says how it gets there.
    pub fn settle(self, file: &Path) -> Result<Deployment, Unsettled> {
        let mut settings = Settings::read(file)?;
        let place = settings.take(&self.app);
        let from = self.folder.or_else(|| place.as_ref()?.folder());
        let setup = place.as_ref().map(Place::setup).unwrap_or_default();
        let way = match (self.told, place) {
            (Told::Way(way), _) => way,
            (Told::Job(doing, right), Some(place)) => {
                Way::Job(place.job(&self.app, (doing, right))?)
            }
            (Told::Job(..), None) => return Err(Unsettled::Nowhere(self.app)),
        };
        Ok(Deployment {
            way,
            app: self.app,
            folder: from.unwrap_or_else(|| PathBuf::from(BUILT)),
            setup,
            machine: self.machine,
        })
    }
}

impl Deployment {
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

    /// What its setup is told, if it is not installed yet.
    #[must_use]
    pub const fn setup(&self) -> &Config {
        &self.setup
    }

    /// The machine that puts it there with a key of its own, if one does.
    #[must_use]
    pub const fn machine(&self) -> Option<&Keyed> {
        self.machine.as_ref()
    }

    /// The same, of a project in `base` rather than where the command is run.
    #[must_use]
    pub fn within(self, base: &Path) -> Self {
        let folder = base.join(self.folder);
        Self { folder, ..self }
    }

    /// Where the build left it.
    #[must_use]
    pub fn folder(&self) -> &Path {
        &self.folder
    }
}
