//! A machine that puts what a Radicle repository holds in place, as a command
//! line names it.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use oleaph_jobs::Right;
use oleaph_storage::AppName;

use crate::args::project::deploying::Deploying;
use crate::args::project::keyed::{self, Keyed};
use crate::args::{UsageError, read};

/// What puts an app in place each time a Radicle node's CI broker tells of
/// new code: the program that builds it, and what is done with what it leaves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Radicle {
    app: AppName,
    key: PathBuf,
    settings: PathBuf,
    branch: Option<String>,
    merged: Right,
    storage: Option<PathBuf>,
    builder: Vec<OsString>,
}

impl Radicle {
    /// Reads the arguments after `radicle`.
    pub(in crate::args) fn parse(
        mut args: impl Iterator<Item = String>,
    ) -> Result<Self, UsageError> {
        let app = args.next().ok_or(UsageError::Missing("radicle <app>"))?;
        let app = read("radicle", &app, |name| name.parse().ok())?;
        let (mut key, mut settings) = (None, None);
        let (mut branch, mut storage) = (None, None);
        let mut merged = Right::Live;
        while let Some(arg) = args.next() {
            let mut value = |named| args.next().ok_or(UsageError::Missing(named));
            match arg.as_str() {
                keyed::KEY => key = Some(PathBuf::from(value(keyed::KEY)?)),
                "--settings" => settings = Some(PathBuf::from(value("--settings")?)),
                keyed::BRANCH => branch = Some(value(keyed::BRANCH)?),
                "--storage" => storage = Some(PathBuf::from(value("--storage")?)),
                "--preview" => merged = Right::Candidate,
                "--" => break,
                _ => return Err(UsageError::Option(arg)),
            }
        }
        let builder: Vec<OsString> = args.map(OsString::from).collect();
        if builder.is_empty() {
            return Err(UsageError::Missing("-- <adapter>"));
        }
        Ok(Self {
            app,
            key: key.ok_or(UsageError::Missing(keyed::KEY))?,
            settings: settings.ok_or(UsageError::Missing("--settings"))?,
            branch,
            merged,
            storage,
            builder,
        })
    }

    /// The program that builds, with its arguments.
    #[must_use]
    pub fn builder(&self) -> &[OsString] {
        &self.builder
    }

    /// The branch whose code goes to the app, where the repository's own is
    /// `main`, and what is done with it there.
    pub(crate) fn merged<'a>(&'a self, main: &'a str) -> (&'a str, Right) {
        (self.branch.as_deref().unwrap_or(main), self.merged)
    }

    /// Where the Radicle node keeps its repositories, if the line says so.
    #[must_use]
    pub fn storage(&self) -> Option<&Path> {
        self.storage.as_deref()
    }

    /// The file that says where the app goes, and what puts it there to do
    /// what `right` says.
    #[must_use]
    pub fn deploying(&self, right: Right) -> (&Path, Deploying) {
        let machine = Keyed::new(self.key.clone());
        (
            &self.settings,
            Deploying::by(machine, self.app.clone(), right),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_line(line: &str) -> Result<Radicle, UsageError> {
        Radicle::parse(line.split(' ').map(str::to_owned))
    }

    #[test]
    fn a_line_names_what_builds_and_what_becomes_of_it() {
        let line = "shop --key ci --settings shop.toml";
        let plain = read_line(&format!("{line} -- build --key x")).unwrap();
        assert_eq!(plain.builder(), ["build", "--key", "x"]);
        assert_eq!(plain.merged("main"), ("main", Right::Live));
        assert_eq!(plain.storage(), None);
        let (file, _) = plain.deploying(Right::Live);
        assert_eq!(file, Path::new("shop.toml"));
        let options = "--branch stable --preview --storage rad";
        let told = read_line(&format!("{line} {options} -- build")).unwrap();
        assert_eq!(told.merged("main"), ("stable", Right::Candidate));
        assert_eq!(told.storage(), Some(Path::new("rad")));
    }

    #[test]
    fn a_line_says_all_that_is_needed() {
        for (line, error) in [
            ("shop --settings s -- b", UsageError::Missing("--key")),
            ("shop --key k -- b", UsageError::Missing("--settings")),
            (
                "shop --key k --settings s",
                UsageError::Missing("-- <adapter>"),
            ),
            ("shop --key", UsageError::Missing("--key")),
            ("shop --settings", UsageError::Missing("--settings")),
            ("shop --branch", UsageError::Missing("--branch")),
            ("shop --storage", UsageError::Missing("--storage")),
            ("shop build", UsageError::Option("build".to_owned())),
        ] {
            assert_eq!(read_line(line), Err(error), "{line}");
        }
        let none = Radicle::parse(std::iter::empty());
        assert_eq!(none, Err(UsageError::Missing("radicle <app>")));
    }
}
