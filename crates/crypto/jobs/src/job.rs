//! The job a token is of.

mod github;
mod gitlab;
mod work;

use crate::{Issuer, Service};

pub use work::{Unnamed, Work};

/// A repository, as its service knows it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Repository {
    id: u64,
    owner: u64,
    name: String,
}

/// Whose code a job runs.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Trigger {
    /// That of a branch: someone who may write to the repository pushed to
    /// it, released it, or started the job by hand.
    Branch(String),
    /// That of a tag, in the same ways.
    Tag(String),
    /// That of a pull request, or merge request, which nobody has taken yet.
    /// GitHub says which one, and GitLab does not.
    PullRequest(Option<u64>),
    /// That of a pull request as it was merged into this branch, of which
    /// GitHub does not say which one it was.
    Merged(String),
}

/// Whether the service guards the branch or tag from most of those who may
/// write to the repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Protection {
    /// It does.
    Protected,
    /// It does not.
    Open,
    /// It does not say.
    Unstated,
}

/// A job, as its service tells of it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Job {
    repository: Repository,
    workflow: String,
    trigger: Trigger,
    protection: Protection,
    environment: Option<String>,
    commit: String,
    run: u64,
    actor: u64,
}

/// Why no job is known from what a token says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Untold {
    /// Something that tells the job is missing, or said in another way.
    #[error("a token that does not tell its job")]
    Unclear,
    /// The job was started by an event that does not tell whose code runs.
    #[error("a job started by an event that is not taken")]
    Event,
}

/// The job that a token of `issuer` with these claims is of.
pub(crate) fn told(issuer: &Issuer, claims: &[u8]) -> Result<Job, Untold> {
    match issuer.service() {
        Service::GitHub => github::job(claims),
        Service::GitLab => gitlab::job(claims),
    }
}

/// A number as the services write it, in a string: with one spelling.
pub(crate) fn number(text: &str) -> Option<u64> {
    text.parse()
        .ok()
        .filter(|number: &u64| number.to_string() == text)
}

/// The branch or tag that `reference` names in full.
fn pushed(reference: &str) -> Option<Trigger> {
    let named = |name: &str| (!name.is_empty()).then(|| name.to_owned());
    let (kind, name) = reference.strip_prefix("refs/")?.split_once('/')?;
    match kind {
        "heads" => named(name).map(Trigger::Branch),
        "tags" => named(name).map(Trigger::Tag),
        _ => None,
    }
}

impl Job {
    /// The repository whose code it runs, and in which it runs.
    #[must_use]
    pub const fn repository(&self) -> &Repository {
        &self.repository
    }

    /// The path of the file in the repository that says what the job does.
    #[must_use]
    pub fn workflow(&self) -> &str {
        &self.workflow
    }

    /// Whose code it runs.
    #[must_use]
    pub const fn trigger(&self) -> &Trigger {
        &self.trigger
    }

    /// Whether its branch or tag is guarded.
    #[must_use]
    pub const fn protection(&self) -> Protection {
        self.protection
    }

    /// The environment it runs in, which may need someone's word first.
    #[must_use]
    pub fn environment(&self) -> Option<&str> {
        self.environment.as_deref()
    }

    /// The commit it runs on.
    #[must_use]
    pub fn commit(&self) -> &str {
        &self.commit
    }

    /// The number of the run, or pipeline, that it is part of.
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

impl Repository {
    /// Its number, which no other gets.
    #[must_use]
    pub const fn id(&self) -> u64 {
        self.id
    }

    /// The number of the account, organization or group that has it.
    #[must_use]
    pub const fn owner(&self) -> u64 {
        self.owner
    }

    /// What it is called now: to show, never to tell it by.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_has_one_spelling() {
        assert_eq!(number("0"), Some(0));
        assert_eq!(number("18446744073709551615"), Some(u64::MAX));
        for other in ["", "+1", "01", "-1", " 1", "1.0", "18446744073709551616"] {
            assert_eq!(number(other), None, "{other}");
        }
    }

    #[test]
    fn a_reference_is_a_branch_or_a_tag_in_full() {
        assert_eq!(
            pushed("refs/heads/a/b"),
            Some(Trigger::Branch("a/b".to_owned()))
        );
        assert_eq!(pushed("refs/tags/v1"), Some(Trigger::Tag("v1".to_owned())));
        for other in ["main", "refs/heads/", "refs/tags/", "refs/pull/1/merge"] {
            assert_eq!(pushed(other), None, "{other}");
        }
    }
}
