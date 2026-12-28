//! Which jobs may put versions of an app.
//!
//! `specs/publish/publish.qnt` is of what is done with the answer.

use std::future::Future;

use crate::{Issuer, Job, Protection, ServiceKey, Token, Trigger, Untrusted, Vouched};

mod json;
mod text;

pub use self::text::{BadPublisher, BadRight};

/// What a job asks to do with a version of an app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Right {
    /// Put it in the app's stand-in for the pull request with this number,
    /// which has data of its own.
    PullRequest(u64),
    /// Remove the app's stand-in for the pull request with this number, with
    /// its data. This is of no version.
    Closing(u64),
    /// Put it next to the live one, for a controller to make live.
    Candidate,
    /// Make it live.
    Live,
}

/// Which code of a repository that has been taken is meant.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Source {
    /// That of one branch.
    Branch(String),
    /// That of any tag.
    Tags,
    /// That of whatever branch or tag the service lets into this environment.
    Environment(String),
}

/// What the jobs of a publisher may do, by whose code they run. There is no
/// way to say that a pull request's code, which nobody has taken yet, may run
/// on the live version's data.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Grant {
    /// Those of pull requests put versions of the app's stand-ins.
    PullRequests,
    /// Those of this code put candidates.
    Candidates(Source),
    /// Those of this code make versions live, and put candidates.
    Live(Source),
}

/// A workflow of a repository whose jobs may put versions of an app.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Publisher {
    issuer: Issuer,
    repository: u64,
    owner: u64,
    workflow: String,
    grant: Grant,
}

/// What a publisher is known by was left empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a publisher needs its workflow's file, and the name of its branch or environment")]
#[non_exhaustive]
pub struct Incomplete;

/// Why a job may not do what it asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Refused {
    /// Another service vouches for it.
    #[error("a job of another service")]
    Issuer,
    /// It is of another repository, or the repository has another owner now.
    #[error("a job of another repository or owner")]
    Repository,
    /// Another file says what it does.
    #[error("a job of another workflow")]
    Workflow,
    /// It runs code that this publisher is not for.
    #[error("a job that runs code the publisher is not for")]
    Source,
    /// Its branch or tag is one that anyone who writes to the repository may
    /// change, so it makes nothing live.
    #[error("a job of a branch or tag that is not protected")]
    Unprotected,
    /// It is of another pull request than it asks for.
    #[error("a job of another pull request")]
    PullRequest,
    /// The publisher may not do that.
    #[error("the publisher has no right to that")]
    Right,
}

impl Source {
    const fn is_named(&self) -> bool {
        match self {
            Self::Branch(name) | Self::Environment(name) => !name.is_empty(),
            Self::Tags => true,
        }
    }

    /// Whether `job` runs this code.
    fn runs_in(&self, job: &Job) -> bool {
        match (self, job.trigger()) {
            (Self::Branch(meant), Trigger::Branch(branch)) => meant == branch,
            (Self::Tags, Trigger::Tag(_)) => true,
            (Self::Environment(meant), Trigger::Branch(_) | Trigger::Tag(_)) => {
                job.environment() == Some(meant)
            }
            (_, Trigger::PullRequest(_) | Trigger::Merged(_))
            | (Self::Branch(_), Trigger::Tag(_))
            | (Self::Tags, Trigger::Branch(_)) => false,
        }
    }
}

impl Grant {
    /// Whether what `job` runs is what this is for.
    fn is_for(&self, job: &Job) -> bool {
        match self {
            Self::PullRequests => {
                matches!(job.trigger(), Trigger::PullRequest(_) | Trigger::Merged(_))
            }
            Self::Candidates(source) | Self::Live(source) => source.runs_in(job),
        }
    }

    /// Whether this holds `right`.
    const fn holds(&self, right: Right) -> bool {
        match self {
            Self::PullRequests => matches!(right, Right::PullRequest(_) | Right::Closing(_)),
            Self::Candidates(_) => matches!(right, Right::Candidate),
            Self::Live(_) => matches!(right, Right::Candidate | Right::Live),
        }
    }
}

/// Whether `job` is known to be of another pull request than `right` names.
/// Where its service does not say which it is of, the job's word is taken: it
/// could as well be one of a pull request that its author opened besides. One
/// that was merged is over, whichever it was, and has nothing more to put.
const fn of_another(job: &Job, right: Right) -> bool {
    match (job.trigger(), right) {
        (Trigger::PullRequest(Some(of)), Right::PullRequest(named) | Right::Closing(named)) => {
            *of != named
        }
        (Trigger::Merged(_), Right::PullRequest(_)) => true,
        _ => false,
    }
}

/// Where the keys of services are found.
pub trait Keyring: Sync {
    /// Why a service's keys are not to be had.
    type Error: Send;

    /// The key that `issuer` calls `id`, if it has one.
    fn key(
        &self,
        issuer: &Issuer,
        id: &str,
    ) -> impl Future<Output = Result<Option<ServiceKey>, Self::Error>> + Send;
}

/// Why no service vouches for a job by its token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unvouched<E> {
    /// The keys of the service are not to be had.
    #[error("{0}")]
    Unlisted(E),
    /// The service has no such key.
    #[error("its CI service has no key of that name")]
    Unnamed,
    /// The token is not believed.
    #[error(transparent)]
    Untrusted(#[from] Untrusted),
}

impl Publisher {
    /// The jobs that the file `workflow` tells what to do, in the repository
    /// with the number `repository` while the account or group with the
    /// number `owner` has it.
    ///
    /// # Errors
    ///
    /// When a name is empty.
    pub fn new(
        issuer: Issuer,
        repository: u64,
        owner: u64,
        workflow: String,
        grant: Grant,
    ) -> Result<Self, Incomplete> {
        let named = match &grant {
            Grant::PullRequests => true,
            Grant::Candidates(source) | Grant::Live(source) => source.is_named(),
        };
        if workflow.is_empty() || !named {
            return Err(Incomplete);
        }
        Ok(Self {
            issuer,
            repository,
            owner,
            workflow,
            grant,
        })
    }

    /// What its jobs may do.
    #[must_use]
    pub const fn grant(&self) -> &Grant {
        &self.grant
    }

    /// What the service that vouches for its jobs says by `token`, if it signed
    /// that with one of `keys`.
    ///
    /// # Errors
    ///
    /// When the keys are not to be had, or the token is not believed.
    pub async fn vouched<K: Keyring>(
        &self,
        token: &Token,
        keys: &K,
    ) -> Result<Vouched, Unvouched<K::Error>> {
        let key = keys.key(&self.issuer, token.key_id()).await;
        let key = key.map_err(Unvouched::Unlisted)?;
        let key = key.ok_or(Unvouched::Unnamed)?;
        Ok(token.check(&self.issuer, &key)?)
    }

    /// Whether the job that `vouched` tells of may do what `right` says.
    ///
    /// # Errors
    ///
    /// When it may not, with the first reason why.
    pub fn admits(&self, vouched: &Vouched, right: Right) -> Result<(), Refused> {
        let job = vouched.job();
        let repository = job.repository();
        let open = job.protection() == Protection::Open;
        let checks = [
            (*vouched.issuer() == self.issuer, Refused::Issuer),
            (
                (repository.id(), repository.owner()) == (self.repository, self.owner),
                Refused::Repository,
            ),
            (job.workflow() == self.workflow, Refused::Workflow),
            (self.grant.is_for(job), Refused::Source),
            (self.grant.holds(right), Refused::Right),
            (!of_another(job, right), Refused::PullRequest),
            (!(right == Right::Live && open), Refused::Unprotected),
        ];
        checks
            .into_iter()
            .find(|(holds, _why)| !holds)
            .map_or(Ok(()), |(_not, why)| Err(why))
    }
}
