//! Where a version of an app came from, to be told later.

use std::fmt;
use std::str::FromStr;

use crate::job::number;
use crate::word::{Issuing, Word, issuer, name};
use crate::{Issuer, Trigger, Vouched};

mod json;

/// The job that put a version of an app, and the commit that it ran on, as its
/// service told of them.
///
/// It names nobody but by a number: a service's token may say more of whoever
/// started the job, which is not kept.
///
/// Its text form is a line:
///
/// ```text
/// <service> <issuer> <repository> <name> <code> <commit> <run> <actor>
/// service = github | gitlab
/// code    = branch:<name> | tag:<name> | pr | pr:<number> | merged:<branch>
/// ```
///
/// where names are written as those of a [`Publisher`](crate::Publisher) are.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Origin {
    issuer: Issuer,
    repository: u64,
    name: String,
    code: Trigger,
    commit: String,
    run: u64,
    actor: u64,
}

/// The text tells of no job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not where a version came from")]
#[non_exhaustive]
pub struct BadOrigin;

const BRANCH: &str = "branch";
const TAG: &str = "tag";
const PULL_REQUEST: &str = "pr";
const MERGED: &str = "merged";

impl Origin {
    /// That of what the job does that `vouched` is of.
    #[must_use]
    pub fn of(vouched: &Vouched) -> Self {
        let job = vouched.job();
        Self {
            issuer: vouched.issuer().clone(),
            repository: job.repository().id(),
            name: job.repository().name().to_owned(),
            code: job.trigger().clone(),
            commit: job.commit().to_owned(),
            run: job.run(),
            actor: job.actor(),
        }
    }

    /// The service that vouched for the job.
    #[must_use]
    pub const fn issuer(&self) -> &Issuer {
        &self.issuer
    }

    /// The number of the repository.
    #[must_use]
    pub const fn repository(&self) -> u64 {
        self.repository
    }

    /// What the repository was called then.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whose code the job ran.
    #[must_use]
    pub const fn code(&self) -> &Trigger {
        &self.code
    }

    /// The commit it ran on.
    #[must_use]
    pub fn commit(&self) -> &str {
        &self.commit
    }

    /// The number of the run, or pipeline, that the job was part of.
    #[must_use]
    pub const fn run(&self) -> u64 {
        self.run
    }

    /// The number of the account that started it.
    #[must_use]
    pub const fn actor(&self) -> u64 {
        self.actor
    }
}

/// Whose code ran, as a word.
struct Code<'code>(&'code Trigger);

impl fmt::Display for Code<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Trigger::Branch(name) => write!(f, "{BRANCH}:{}", Word::of(name)),
            Trigger::Tag(name) => write!(f, "{TAG}:{}", Word::of(name)),
            Trigger::PullRequest(None) => f.write_str(PULL_REQUEST),
            Trigger::PullRequest(Some(number)) => write!(f, "{PULL_REQUEST}:{number}"),
            Trigger::Merged(branch) => write!(f, "{MERGED}:{}", Word::of(branch)),
        }
    }
}

/// What `word` writes as [`Code`] does.
fn code(word: &str) -> Option<Trigger> {
    let Some((kind, of)) = word.split_once(':') else {
        return (word == PULL_REQUEST).then_some(Trigger::PullRequest(None));
    };
    match kind {
        BRANCH => name(of).map(Trigger::Branch),
        TAG => name(of).map(Trigger::Tag),
        PULL_REQUEST => number(of).map(|number| Trigger::PullRequest(Some(number))),
        MERGED => name(of).map(Trigger::Merged),
        _ => None,
    }
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {} {} {} {} {} {}",
            Issuing::of(&self.issuer),
            self.repository,
            Word::of(&self.name),
            Code(&self.code),
            Word::of(&self.commit),
            self.run,
            self.actor
        )
    }
}

impl FromStr for Origin {
    type Err = BadOrigin;

    fn from_str(text: &str) -> Result<Self, BadOrigin> {
        let words: Vec<&str> = text.split(' ').collect();
        let [service, url, repository, called, ran, commit, run, actor] = *words else {
            return Err(BadOrigin);
        };
        let origin = || {
            Some(Self {
                issuer: issuer(service, url)?,
                repository: number(repository)?,
                name: name(called)?,
                code: code(ran)?,
                commit: name(commit)?,
                run: number(run)?,
                actor: number(actor)?,
            })
        };
        origin().ok_or(BadOrigin)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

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
            let origin = Origin { issuer, repository, name, code, commit, run, actor };
            let text = origin.to_string();
            prop_assert_eq!(text.split_whitespace().count(), 8, "{}", text);
            prop_assert_eq!(text.parse(), Ok(origin));
        }
    }

    #[test]
    fn an_origin_is_a_line() {
        let text = "gitlab https://gitlab.com 20 acme/shop branch:release%201 \
                    72e129e4 4711 65";
        let origin: Origin = text.parse().unwrap();
        assert_eq!(origin.issuer().url(), "https://gitlab.com");
        assert_eq!((origin.repository(), origin.name()), (20, "acme/shop"));
        assert_eq!(*origin.code(), Trigger::Branch("release 1".to_owned()));
        assert_eq!(origin.commit(), "72e129e4");
        assert_eq!((origin.run(), origin.actor()), (4711, 65));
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
    }
}
