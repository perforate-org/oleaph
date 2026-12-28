//! The JSON of what several of these tell, for a page to show. A number is a
//! decimal string, as JavaScript's do not hold them all.

use oleaph_crypto::Principal;
use serde::Serialize;

use crate::word::KEY;
use crate::{Issuer, Service, Trigger};

/// The repository of a job, at the service that vouches for it, or the machine
/// with a key of its own that vouches for itself.
#[derive(Serialize)]
pub(crate) struct Home {
    service: &'static str,
    issuer: String,
    /// None is known of a machine's but by what that calls it.
    repository: Option<String>,
}

impl Home {
    /// The repository with the number `repository` at `issuer`.
    pub(crate) fn new(issuer: &Issuer, repository: u64) -> Self {
        Self {
            service: match issuer.service() {
                Service::GitHub => "github",
                Service::GitLab => "gitlab",
            },
            issuer: issuer.url().to_owned(),
            repository: Some(repository.to_string()),
        }
    }

    /// The machine whose key has this principal.
    pub(crate) fn machine(principal: &Principal) -> Self {
        Self {
            service: KEY,
            issuer: principal.to_string(),
            repository: None,
        }
    }
}

/// Whose code a job runs, or is to.
#[derive(Serialize)]
#[serde(rename_all = "lowercase", tag = "kind", content = "name")]
pub(crate) enum Code<'of> {
    /// That of a branch.
    Branch(&'of str),
    /// That of a tag, or of any if it has no name.
    Tag(Option<&'of str>),
    /// That of what the service lets into an environment.
    Environment(&'of str),
    /// That of a pull request, by its number if the service said it.
    Pull(Option<String>),
    /// That of one that was merged into a branch.
    Merged(&'of str),
}

impl<'of> From<&'of Trigger> for Code<'of> {
    fn from(trigger: &'of Trigger) -> Self {
        match trigger {
            Trigger::Branch(name) => Self::Branch(name),
            Trigger::Tag(name) => Self::Tag(Some(name)),
            Trigger::PullRequest(number) => Self::Pull(number.map(|number| number.to_string())),
            Trigger::Merged(branch) => Self::Merged(branch),
        }
    }
}
