//! A machine that puts versions of an app with a key of its own, as a command
//! line names it.

use std::path::{Path, PathBuf};

use oleaph_jobs::{Right, Trigger, Unnamed, Work};

use crate::args::UsageError;

/// Where a machine has its key, and what it says that it built, as far as the
/// command line does.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Told {
    dir: Option<PathBuf>,
    repository: Option<String>,
    branch: Option<String>,
}

/// A machine with a key of its own, and what it says that it built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keyed {
    dir: PathBuf,
    repository: Option<String>,
    branch: Option<String>,
}

/// What the checkout tells that a machine built.
pub(crate) trait Checkout {
    /// Why it does not tell.
    type Error: From<Unnamed>;

    /// What its repository is called.
    fn repository(&self) -> Result<String, Self::Error>;

    /// The branch or tag that is checked out.
    fn code(&self) -> Result<Trigger, Self::Error>;

    /// The commit.
    fn commit(&self) -> Result<String, Self::Error>;
}

impl Told {
    /// Takes `option` with the value that `args` go on with, if it is one of a
    /// machine's: whether it is.
    pub(super) fn take(
        &mut self,
        option: &str,
        args: &mut impl Iterator<Item = String>,
    ) -> Result<bool, UsageError> {
        let mut value = |named| args.next().ok_or(UsageError::Missing(named));
        match option {
            KEY => self.dir = Some(value(KEY)?.into()),
            REPOSITORY => self.repository = Some(value(REPOSITORY)?),
            BRANCH => self.branch = Some(value(BRANCH)?),
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// The machine, if there is one.
    pub(super) fn machine(self) -> Result<Option<Keyed>, UsageError> {
        let Self {
            dir,
            repository,
            branch,
        } = self;
        match (dir, &repository, &branch) {
            (Some(dir), _, _) => Ok(Some(Keyed {
                dir,
                repository,
                branch,
            })),
            (None, Some(_), _) => Err(UsageError::Without(REPOSITORY, KEY)),
            (None, None, Some(_)) => Err(UsageError::Without(BRANCH, KEY)),
            (None, None, None) => Ok(None),
        }
    }
}

pub(super) const KEY: &str = "--key";
const REPOSITORY: &str = "--repository";
pub(super) const BRANCH: &str = "--branch";

impl Keyed {
    /// The one with its key in `dir`, whose checkout tells the rest.
    pub(super) const fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            repository: None,
            branch: None,
        }
    }

    /// The directory of its key.
    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    /// What it built for `right`: what the command line does not say,
    /// `checkout` tells.
    ///
    /// # Errors
    ///
    /// When neither does.
    pub(crate) fn work<C: Checkout>(&self, right: Right, checkout: &C) -> Result<Work, C::Error> {
        let code = match (right, &self.branch) {
            (Right::PullRequest(number) | Right::Closing(number), _) => {
                Trigger::PullRequest(Some(number))
            }
            (_, Some(branch)) => Trigger::Branch(branch.clone()),
            (_, None) => checkout.code()?,
        };
        let repository = match &self.repository {
            Some(repository) => repository.clone(),
            None => checkout.repository()?,
        };
        Ok(Work::new(repository, code, checkout.commit()?)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A checkout of a tag.
    struct Tag;

    impl Checkout for Tag {
        type Error = Unnamed;

        fn repository(&self) -> Result<String, Unnamed> {
            Ok("https://git.example/shop".to_owned())
        }

        fn code(&self) -> Result<Trigger, Unnamed> {
            Ok(Trigger::Tag("v1".to_owned()))
        }

        fn commit(&self) -> Result<String, Unnamed> {
            Ok("72e129e4".to_owned())
        }
    }

    /// The machine that `line` tells of.
    fn machine(line: &str) -> Result<Option<Keyed>, UsageError> {
        let mut told = Told::default();
        let mut words = line.split(' ').map(str::to_owned);
        while let Some(word) = words.next() {
            if !told.take(&word, &mut words)? {
                return Err(UsageError::Option(word));
            }
        }
        told.machine()
    }

    //= docs/apps.md#publish-from-a-machine-of-your-own
    //# It reads them from the checkout that it runs in, or takes them from
    //# `--repository <name>` and `--branch <name>`.
    #[test]
    fn a_machine_says_what_it_built_or_the_checkout_does() {
        let work = |line: &str, right| {
            let work = machine(line).unwrap().unwrap().work(right, &Tag).unwrap();
            (work.repository().to_owned(), work.code().clone())
        };
        let here = "https://git.example/shop".to_owned();
        let tag = Trigger::Tag("v1".to_owned());
        assert_eq!(work("--key ci", Right::Live), (here.clone(), tag));
        let main = Trigger::Branch("main".to_owned());
        assert_eq!(
            work(
                "--key ci --repository rad:z1 --branch main",
                Right::Candidate
            ),
            ("rad:z1".to_owned(), main)
        );
        let pull = Trigger::PullRequest(Some(7));
        for right in [Right::PullRequest(7), Right::Closing(7)] {
            let built = work("--key ci --branch main", right);
            assert_eq!(built, (here.clone(), pull.clone()));
        }
        let unnamed = machine("--key ci --branch ").unwrap().unwrap();
        assert!(unnamed.work(Right::Live, &Tag).is_err());
    }

    #[test]
    fn only_a_machine_says_what_it_built() {
        assert_eq!(Told::default().machine(), Ok(None));
        for (line, error) in [
            ("--key", UsageError::Missing("--key")),
            ("--branch main", UsageError::Without("--branch", "--key")),
            (
                "--repository rad:z1",
                UsageError::Without("--repository", "--key"),
            ),
        ] {
            assert_eq!(machine(line), Err(error), "{line}");
        }
        let mut told = Told::default();
        assert_eq!(told.take("--to", &mut std::iter::empty()), Ok(false));
    }
}
