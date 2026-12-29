//! A machine that puts what a branch of a git repository holds in place, as a
//! command line names it.

use std::ffi::OsString;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use oleaph_jobs::Right;

use crate::args::keeping::{Pace, every};
use crate::args::project::deploying::Deploying;
use crate::args::project::unattended::{Command, Unattended};
use crate::args::{UsageError, read};

/// What puts an app in place each time a branch of a git repository is at
/// another commit, which it looks for itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Following {
    by: Unattended,
    repository: String,
    folder: PathBuf,
    signers: Option<PathBuf>,
    pace: Pace,
}

const COMMAND: Command = Command::new("follow", "follow <app>", "-- <program>");

const REPOSITORY: &str = "--repository";
const FOLDER: &str = "--folder";
const SIGNERS: &str = "--signers";
const EVERY: &str = "--every";

impl Following {
    /// Reads the arguments after `follow`.
    pub(in crate::args) fn parse(args: impl Iterator<Item = String>) -> Result<Self, UsageError> {
        let (mut repository, mut folder, mut signers) = (None, None, None);
        let mut pace = None;
        let by = Unattended::parse(COMMAND, args, |arg, value| {
            match arg {
                REPOSITORY => repository = Some(value(REPOSITORY)?),
                FOLDER => folder = Some(PathBuf::from(value(FOLDER)?)),
                SIGNERS => signers = Some(PathBuf::from(value(SIGNERS)?)),
                "--once" if pace.is_none() => pace = Some(Pace::Once),
                EVERY if pace.is_none() => {
                    let minutes = read(EVERY, &value(EVERY)?, |text| text.parse().ok())?;
                    pace = Some(every(minutes));
                }
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        Ok(Self {
            by,
            repository: repository.ok_or(UsageError::Missing(REPOSITORY))?,
            folder: folder.ok_or(UsageError::Missing(FOLDER))?,
            signers,
            pace: pace.unwrap_or_else(|| every(NonZeroU32::MIN)),
        })
    }

    /// The program that builds, with its arguments.
    #[must_use]
    pub fn builder(&self) -> &[OsString] {
        self.by.builder()
    }

    /// The repository's URL.
    #[must_use]
    pub fn repository(&self) -> &str {
        &self.repository
    }

    /// The branch that is followed, unless it is the repository's main one.
    #[must_use]
    pub fn branch(&self) -> Option<&str> {
        self.by.branch()
    }

    /// Where the machine keeps what it has of the repository.
    #[must_use]
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// The file that lists who may sign what is put in place, if only that
    /// is.
    #[must_use]
    pub fn signers(&self) -> Option<&Path> {
        self.signers.as_deref()
    }

    /// How often the branch is looked at.
    #[must_use]
    pub const fn pace(&self) -> Pace {
        self.pace
    }

    /// The file that says where the app goes, unless the repository does.
    #[must_use]
    pub fn settings(&self) -> Option<&Path> {
        self.by.settings()
    }

    /// What puts the app in place, and what it is to do there.
    #[must_use]
    pub fn deploying(&self) -> (Deploying, Right) {
        let right = self.by.merged();
        (self.by.deploying(right), right)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn read_line(line: &str) -> Result<Following, UsageError> {
        Following::parse(line.split(' ').map(str::to_owned))
    }

    #[test]
    fn a_line_names_what_is_followed_and_how_often() {
        let line = "shop --key ci --repository https://git.example/shop --folder f";
        let plain = read_line(&format!("{line} -- npm run build --once")).unwrap();
        assert_eq!(plain.builder(), ["npm", "run", "build", "--once"]);
        assert_eq!(plain.repository(), "https://git.example/shop");
        assert_eq!(plain.folder(), Path::new("f"));
        assert_eq!(plain.pace(), Pace::Every(Duration::from_mins(1)));
        assert_eq!(plain.deploying().1, Right::Live);
        let unsaid = (plain.branch(), plain.signers(), plain.settings());
        assert_eq!(unsaid, (None, None, None));

        let options = "--every 5 --branch stable --signers who --settings s.toml --preview";
        let told = read_line(&format!("{line} {options} -- make")).unwrap();
        assert_eq!(told.pace(), Pace::Every(Duration::from_mins(5)));
        assert_eq!(told.branch(), Some("stable"));
        assert_eq!(told.signers(), Some(Path::new("who")));
        assert_eq!(told.settings(), Some(Path::new("s.toml")));
        assert_eq!(told.deploying().1, Right::Candidate);
        let once = read_line(&format!("{line} --once -- make")).unwrap();
        assert_eq!(once.pace(), Pace::Once);
    }

    #[test]
    fn a_line_says_all_that_is_needed() {
        for (line, error) in [
            (
                "shop --repository u --folder f -- b",
                UsageError::Missing("--key"),
            ),
            (
                "shop --key k --folder f -- b",
                UsageError::Missing("--repository"),
            ),
            (
                "shop --key k --repository u -- b",
                UsageError::Missing("--folder"),
            ),
            (
                "shop --key k --repository u --folder f",
                UsageError::Missing("-- <program>"),
            ),
            ("shop --repository", UsageError::Missing("--repository")),
            ("shop --folder", UsageError::Missing("--folder")),
            ("shop --signers", UsageError::Missing("--signers")),
            ("shop --every", UsageError::Missing("--every")),
            (
                "shop --once --every 5",
                UsageError::Option("--every".to_owned()),
            ),
            (
                "shop --every 5 --once",
                UsageError::Option("--once".to_owned()),
            ),
        ] {
            assert_eq!(read_line(line), Err(error), "{line}");
        }
        let never = read_line("shop --every 0");
        assert!(matches!(never, Err(UsageError::Value { .. })), "{never:?}");
        let none = Following::parse(std::iter::empty());
        assert_eq!(none, Err(UsageError::Missing("follow <app>")));
    }
}
