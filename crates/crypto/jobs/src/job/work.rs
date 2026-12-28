//! What a version is built from, as a service vouches for its job or as a
//! machine says of itself.

use super::{Job, Trigger};

/// What was built.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Work {
    repository: String,
    code: Trigger,
    commit: String,
}

/// A part of what a machine built has no name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a version is built from a repository, a branch or tag, and a commit, each with a name")]
#[non_exhaustive]
pub struct Unnamed;

impl Work {
    /// The commit `commit` of `code`, in the repository that is called
    /// `repository`.
    ///
    /// # Errors
    ///
    /// When one of them is empty.
    pub fn new(repository: String, code: Trigger, commit: String) -> Result<Self, Unnamed> {
        let named = match &code {
            Trigger::Branch(name) | Trigger::Tag(name) | Trigger::Merged(name) => !name.is_empty(),
            Trigger::PullRequest(_) => true,
        };
        if repository.is_empty() || commit.is_empty() || !named {
            return Err(Unnamed);
        }
        Ok(Self {
            repository,
            code,
            commit,
        })
    }

    /// What `job` built.
    pub(crate) fn of(job: &Job) -> Self {
        Self {
            repository: job.repository().name().to_owned(),
            code: job.trigger().clone(),
            commit: job.commit().to_owned(),
        }
    }

    /// What the repository is called.
    #[must_use]
    pub fn repository(&self) -> &str {
        &self.repository
    }

    /// Whose code it is.
    #[must_use]
    pub const fn code(&self) -> &Trigger {
        &self.code
    }

    /// The commit.
    #[must_use]
    pub fn commit(&self) -> &str {
        &self.commit
    }
}
