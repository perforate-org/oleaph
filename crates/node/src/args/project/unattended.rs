//! A machine that puts an app in place whenever there is new code, as a
//! command line names it.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use oleaph_jobs::Right;
use oleaph_storage::AppName;

use crate::args::project::deploying::Deploying;
use crate::args::project::keyed::{self, Keyed};
use crate::args::{UsageError, read};

/// What puts an app in place by itself: the machine's key, the branch whose
/// code goes there, the program that builds it, and what is done with what
/// that leaves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Unattended {
    app: AppName,
    key: PathBuf,
    settings: Option<PathBuf>,
    branch: Option<String>,
    merged: Right,
    builder: Vec<OsString>,
}

/// How the command is called whose line is read, for what is wrong with it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Command {
    name: &'static str,
    app: &'static str,
    builder: &'static str,
}

impl Command {
    /// The one called `name`, or `app` with its app, whose line ends in
    /// `builder`.
    pub(super) const fn new(name: &'static str, app: &'static str, builder: &'static str) -> Self {
        Self { name, app, builder }
    }
}

/// Takes the value of the option that it is given the name of.
pub(super) type Value<'a> = dyn FnMut(&'static str) -> Result<String, UsageError> + 'a;

impl Unattended {
    /// Reads the arguments of `command`. Those that others do not take go to
    /// `own`, which says whether it knows one.
    pub(super) fn parse(
        command: Command,
        mut args: impl Iterator<Item = String>,
        mut own: impl FnMut(&str, &mut Value<'_>) -> Result<bool, UsageError>,
    ) -> Result<Self, UsageError> {
        let app = args.next().ok_or(UsageError::Missing(command.app))?;
        let app = read(command.name, &app, |name| name.parse().ok())?;
        let (mut key, mut settings, mut branch) = (None, None, None);
        let mut merged = Right::Live;
        while let Some(arg) = args.next() {
            let mut value = |named| args.next().ok_or(UsageError::Missing(named));
            match arg.as_str() {
                keyed::KEY => key = Some(PathBuf::from(value(keyed::KEY)?)),
                SETTINGS => settings = Some(PathBuf::from(value(SETTINGS)?)),
                keyed::BRANCH => branch = Some(value(keyed::BRANCH)?),
                "--preview" => merged = Right::Candidate,
                "--" => break,
                other if own(other, &mut value)? => {}
                _ => return Err(UsageError::Option(arg)),
            }
        }
        let builder: Vec<OsString> = args.map(OsString::from).collect();
        if builder.is_empty() {
            return Err(UsageError::Missing(command.builder));
        }
        Ok(Self {
            app,
            key: key.ok_or(UsageError::Missing(keyed::KEY))?,
            settings,
            branch,
            merged,
            builder,
        })
    }

    /// The program that builds, with its arguments.
    pub(super) fn builder(&self) -> &[OsString] {
        &self.builder
    }

    /// The branch whose code goes to the app, if the line says so.
    pub(super) fn branch(&self) -> Option<&str> {
        self.branch.as_deref()
    }

    /// What is done with that code.
    pub(super) const fn merged(&self) -> Right {
        self.merged
    }

    /// The file that says where the app goes, if the line names one.
    pub(super) fn settings(&self) -> Option<&Path> {
        self.settings.as_deref()
    }

    /// What puts the app in place to do what `right` says.
    pub(super) fn deploying(&self, right: Right) -> Deploying {
        let machine = Keyed::new(self.key.clone());
        Deploying::by(machine, self.app.clone(), right)
    }
}

/// Names the file that says where the app goes.
pub(super) const SETTINGS: &str = "--settings";
