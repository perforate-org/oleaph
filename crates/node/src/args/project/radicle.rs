//! A machine that puts what a Radicle repository holds in place, as a command
//! line names it.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use oleaph_jobs::Right;

use crate::args::UsageError;
use crate::args::project::deploying::Deploying;
use crate::args::project::unattended::{Command, SETTINGS, Unattended};

/// What puts an app in place each time a Radicle node's CI broker tells of
/// new code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Radicle {
    by: Unattended,
    settings: PathBuf,
    storage: Option<PathBuf>,
}

const COMMAND: Command = Command::new("radicle", "radicle <app>", "-- <adapter>");

const STORAGE: &str = "--storage";

impl Radicle {
    /// Reads the arguments after `radicle`.
    pub(in crate::args) fn parse(args: impl Iterator<Item = String>) -> Result<Self, UsageError> {
        let mut storage = None;
        let by = Unattended::parse(COMMAND, args, |arg, value| {
            if arg == STORAGE {
                storage = Some(PathBuf::from(value(STORAGE)?));
            }
            Ok(arg == STORAGE)
        })?;
        let settings = by.settings().ok_or(UsageError::Missing(SETTINGS))?;
        Ok(Self {
            settings: settings.to_owned(),
            by,
            storage,
        })
    }

    /// The program that builds, with its arguments.
    #[must_use]
    pub fn builder(&self) -> &[OsString] {
        self.by.builder()
    }

    /// The branch whose code goes to the app, where the repository's own is
    /// `main`, and what is done with it there.
    pub(crate) fn merged<'a>(&'a self, main: &'a str) -> (&'a str, Right) {
        (self.by.branch().unwrap_or(main), self.by.merged())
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
        (&self.settings, self.by.deploying(right))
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
