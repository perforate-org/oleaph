//! Where a version of an app came from, to be told later.

use std::fmt;
use std::str::FromStr;

use oleaph_crypto::Principal;

use crate::job::number;
use crate::token::Says;
use crate::word::{Issuing, KEY, Ran, Word, issuer, name, principal as principal_of, ran};
use crate::{Issuer, Vouched, Work};

mod json;

/// Who put a version of an app, and what it was built from.
///
/// For a job it is what its service told, and for a machine with a key of its
/// own what that said. It names nobody but by a number: a service's token may
/// say more of whoever started the job, which is not kept.
///
/// Its text form is a line:
///
/// ```text
/// <service> <issuer> <repository> <name> <code> <commit> <run> <actor>
/// key <principal> <name> <code> <commit>
/// service = github | gitlab
/// code    = branch:<name> | tag:<name> | pr | pr:<number> | merged:<branch>
/// ```
///
/// where names are written as those of a [`Publisher`](crate::Publisher) are.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Origin {
    by: By,
    work: Work,
}

/// Who put it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum By {
    /// The job of this run, or pipeline, of the repository with this number,
    /// which the account with the number `actor` started.
    Job {
        issuer: Issuer,
        repository: u64,
        run: u64,
        actor: u64,
    },
    /// A machine with a key of its own, which this principal is of.
    Machine(Principal),
}

/// The text tells of no job and of no machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not where a version came from")]
#[non_exhaustive]
pub struct BadOrigin;

impl Origin {
    /// That of what is done by the token that `vouched` is of.
    #[must_use]
    pub fn of(vouched: &Vouched) -> Self {
        match vouched.says() {
            Says::Job(issuer, job) => Self {
                by: By::Job {
                    issuer: issuer.clone(),
                    repository: job.repository().id(),
                    run: job.run(),
                    actor: job.actor(),
                },
                work: Work::of(job),
            },
            Says::Machine(principal, work) => Self {
                by: By::Machine(*principal),
                work: work.clone(),
            },
        }
    }

    /// What the version was built from.
    #[must_use]
    pub const fn work(&self) -> &Work {
        &self.work
    }
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let work = Words(&self.work);
        match &self.by {
            By::Job {
                issuer,
                repository,
                run,
                actor,
            } => {
                let issuer = Issuing::of(issuer);
                write!(f, "{issuer} {repository} {work} {run} {actor}")
            }
            By::Machine(principal) => write!(f, "{KEY} {principal} {work}"),
        }
    }
}

/// What was built, in three words: the repository, whose code it is, and the
/// commit.
struct Words<'work>(&'work Work);

impl fmt::Display for Words<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self(work) = self;
        let (repository, commit) = (Word::of(work.repository()), Word::of(work.commit()));
        write!(f, "{repository} {} {commit}", Ran::of(work.code()))
    }
}

/// The work that three words write as they are written.
fn work([repository, code, commit]: [&str; 3]) -> Option<Work> {
    Work::new(name(repository)?, ran(code)?, name(commit)?).ok()
}

impl FromStr for Origin {
    type Err = BadOrigin;

    fn from_str(text: &str) -> Result<Self, BadOrigin> {
        let words: Vec<&str> = text.split(' ').collect();
        let origin = || match *words {
            [KEY, principal, called, ran, commit] => Some(Self {
                by: By::Machine(principal_of(principal)?),
                work: work([called, ran, commit])?,
            }),
            [service, url, repository, called, ran, commit, run, actor] => Some(Self {
                by: By::Job {
                    issuer: issuer(service, url)?,
                    repository: number(repository)?,
                    run: number(run)?,
                    actor: number(actor)?,
                },
                work: work([called, ran, commit])?,
            }),
            _ => None,
        };
        origin().ok_or(BadOrigin)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::Trigger;

    fn codes() -> impl Strategy<Value = Trigger> {
        prop_oneof![
            ".{1,8}".prop_map(Trigger::Branch),
            ".{1,8}".prop_map(Trigger::Tag),
            any::<Option<u64>>().prop_map(Trigger::PullRequest),
            ".{1,8}".prop_map(Trigger::Merged),
        ]
    }

    proptest! {
        #[test]
        fn an_origin_reads_as_it_is_written(
            (name, commit, code) in (".{1,12}", ".{1,12}", codes()),
            (repository, run, actor) in any::<(u64, u64, u64)>(),
        ) {
            let issuer = Issuer::github();
            let machine = By::Machine(Principal::from_bytes(&actor.to_be_bytes()).unwrap());
            let work = Work::new(name, code, commit).unwrap();
            for (by, words) in [(By::Job { issuer, repository, run, actor }, 8), (machine, 5)] {
                let origin = Origin { by, work: work.clone() };
                let text = origin.to_string();
                prop_assert_eq!(text.split_whitespace().count(), words, "{}", text);
                prop_assert_eq!(text.parse(), Ok(origin));
            }
        }
    }

    #[test]
    fn an_origin_is_a_line() {
        let text = "gitlab https://gitlab.com 20 acme/shop branch:release%201 \
                    72e129e4 4711 65";
        let origin: Origin = text.parse().unwrap();
        let work = origin.work();
        assert_eq!(work.repository(), "acme/shop");
        assert_eq!(*work.code(), Trigger::Branch("release 1".to_owned()));
        assert_eq!(work.commit(), "72e129e4");
        assert_eq!(origin.to_string(), text);
        for (from, to) in [
            ("gitlab ", "forge "),
            (" 20", " 020"),
            ("branch:", "twig:"),
            ("branch:release%201", "branch"),
            (" 65", ""),
            (" 65", " 65 1"),
            (" 65", " x"),
            (" 4711", " -1"),
        ] {
            let bad = text.replacen(from, to, 1);
            assert_eq!(bad.parse::<Origin>(), Err(BadOrigin), "{bad}");
        }
        for bad in [
            "key 2VXSX-FAE shop branch:main 72e129e4",
            "key 2vxsx-fae shop branch:main",
            "seal 2vxsx-fae shop branch:main 72e129e4",
        ] {
            assert_eq!(bad.parse::<Origin>(), Err(BadOrigin), "{bad}");
        }
    }
}
