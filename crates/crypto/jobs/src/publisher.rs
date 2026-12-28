//! Which jobs, and which machines with keys of their own, may put versions of
//! an app.
//!
//! `specs/publish/publish.qnt` is of what is done with the answer.

use std::future::Future;

use oleaph_crypto::{Principal, ResistantKey};

use crate::token::Says;
use crate::{Issuer, Job, Protection, Right, ServiceKey, Token, Trigger, Untrusted, Vouched};

mod json;
mod machine;
mod text;

pub use machine::Machine;

pub use self::text::BadPublisher;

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

/// What a machine with a key of its own may do. No service says whose code it
/// runs, so nothing is said of that.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Reach {
    /// It puts versions of the app's stand-ins for pull requests.
    PullRequests,
    /// It puts candidates.
    Candidates,
    /// It makes versions live, and puts candidates.
    Live,
}

/// Who may put versions of an app: the jobs of a workflow of a repository, or
/// a machine with a key of its own.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Publisher(Who);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Who {
    Jobs(Jobs),
    /// The machine whose key has this principal.
    Machine(Principal, Reach),
}

/// The jobs of a workflow of a repository.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Jobs {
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

/// Why a job, or a machine, may not do what it asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Refused {
    /// Another service vouches for it, or another machine is asking.
    #[error("a job of another service, or another machine")]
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

    /// How far it goes, whoever's code it is.
    const fn reach(&self) -> Reach {
        match self {
            Self::PullRequests => Reach::PullRequests,
            Self::Candidates(_) => Reach::Candidates,
            Self::Live(_) => Reach::Live,
        }
    }
}

impl Reach {
    /// Whether this is for `code`, as the machine tells of it.
    const fn is_for(self, code: &Trigger) -> bool {
        match self {
            Self::PullRequests => matches!(code, Trigger::PullRequest(_) | Trigger::Merged(_)),
            Self::Candidates | Self::Live => matches!(code, Trigger::Branch(_) | Trigger::Tag(_)),
        }
    }

    /// Whether this holds `right`.
    const fn holds(self, right: Right) -> bool {
        match self {
            Self::PullRequests => matches!(right, Right::PullRequest(_) | Right::Closing(_)),
            Self::Candidates => matches!(right, Right::Candidate),
            Self::Live => matches!(right, Right::Candidate | Right::Live),
        }
    }
}

/// Whether what runs `code` is known to be of another pull request than `right`
/// names.
/// Where its service does not say which it is of, the job's word is taken: it
/// could as well be one of a pull request that its author opened besides. One
/// that was merged is over, whichever it was, and has nothing more to put.
const fn of_another(code: &Trigger, right: Right) -> bool {
    match (code, right) {
        (Trigger::PullRequest(Some(of)), Right::PullRequest(named) | Right::Closing(named)) => {
            *of != named
        }
        (Trigger::Merged(_), Right::PullRequest(_)) => true,
        _ => false,
    }
}

/// The key that whoever brings a token is checked with.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum Shown<'key> {
    /// One of the service that vouches for the job.
    Service(&'key ServiceKey),
    /// The machine's own.
    Own(&'key ResistantKey),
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

/// Why nobody vouches for whoever brings a token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unvouched<E> {
    /// The keys of the service are not to be had.
    #[error("{0}")]
    Unlisted(E),
    /// The service has no such key.
    #[error("its CI service has no key of that name")]
    Unnamed,
    /// The machine did not show its key.
    #[error("the machine's key was not shown")]
    Keyless,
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
        Ok(Self(Who::Jobs(Jobs {
            issuer,
            repository,
            owner,
            workflow,
            grant,
        })))
    }

    /// The machine whose key has the principal `principal`.
    #[must_use]
    pub const fn machine(principal: Principal, reach: Reach) -> Self {
        Self(Who::Machine(principal, reach))
    }

    /// The service that vouches for its jobs, unless this is a machine, which
    /// speaks for itself.
    #[must_use]
    pub const fn issuer(&self) -> Option<&Issuer> {
        match &self.0 {
            Who::Jobs(jobs) => Some(&jobs.issuer),
            Who::Machine(..) => None,
        }
    }

    /// How far what it may do goes.
    #[must_use]
    pub const fn reach(&self) -> Reach {
        match &self.0 {
            Who::Jobs(jobs) => jobs.grant.reach(),
            Who::Machine(_, reach) => *reach,
        }
    }

    /// What is said of whoever brings `token`, if the service that vouches for
    /// these jobs signed it with one of `keys`, or the machine this is with its
    /// own key, `shown`.
    ///
    /// # Errors
    ///
    /// When the keys are not to be had, or the token is not believed.
    pub async fn vouched<K: Keyring>(
        &self,
        token: &Token,
        keys: &K,
        shown: Option<&ResistantKey>,
    ) -> Result<Vouched, Unvouched<K::Error>> {
        let Some(issuer) = self.issuer() else {
            let key = shown.ok_or(Unvouched::Keyless)?;
            return Ok(self.believes(token, Shown::Own(key))?);
        };
        let key = keys.key(issuer, token.key_id()).await;
        let key = key.map_err(Unvouched::Unlisted)?;
        let key = key.ok_or(Unvouched::Unnamed)?;
        Ok(self.believes(token, Shown::Service(&key))?)
    }

    /// What is said of whoever brings `token`, if it is signed with `key`,
    /// which is the service's that vouches for these jobs, or is held against
    /// what is known of the machine this is.
    ///
    /// # Errors
    ///
    /// When the token is not believed, or the key is not of the kind that is
    /// asked for.
    pub fn believes(&self, token: &Token, key: Shown<'_>) -> Result<Vouched, Untrusted> {
        match (&self.0, key) {
            (Who::Jobs(jobs), Shown::Service(key)) => token.check(&jobs.issuer, key),
            (Who::Machine(principal, _), Shown::Own(key)) => token.check_own(principal, key),
            (Who::Jobs(_), Shown::Own(_)) | (Who::Machine(..), Shown::Service(_)) => {
                Err(Untrusted::OtherKey)
            }
        }
    }

    /// Whether whoever `vouched` tells of may do what `right` says.
    ///
    /// # Errors
    ///
    /// When it may not, with the first reason why.
    pub fn admits(&self, vouched: &Vouched, right: Right) -> Result<(), Refused> {
        match (&self.0, vouched.says()) {
            (Who::Jobs(jobs), Says::Job(issuer, job)) => jobs.admit((issuer, job), right),
            (Who::Machine(principal, reach), Says::Machine(asking, work)) => first([
                (principal == asking, Refused::Issuer),
                (reach.is_for(work.code()), Refused::Source),
                (reach.holds(right), Refused::Right),
                (!of_another(work.code(), right), Refused::PullRequest),
            ]),
            (Who::Jobs(_), Says::Machine(..)) | (Who::Machine(..), Says::Job(..)) => {
                Err(Refused::Issuer)
            }
        }
    }
}

/// The first of `checks` that does not hold, if any does not.
fn first<const CHECKS: usize>(checks: [(bool, Refused); CHECKS]) -> Result<(), Refused> {
    let mut failed = checks.into_iter().filter(|(holds, _why)| !holds);
    failed.next().map_or(Ok(()), |(_not, why)| Err(why))
}

impl Jobs {
    /// Whether `job`, that `issuer` vouches for, may do what `right` says.
    fn admit(&self, (issuer, job): (&Issuer, &Job), right: Right) -> Result<(), Refused> {
        let repository = job.repository();
        let open = job.protection() == Protection::Open;
        first([
            (*issuer == self.issuer, Refused::Issuer),
            (
                (repository.id(), repository.owner()) == (self.repository, self.owner),
                Refused::Repository,
            ),
            (job.workflow() == self.workflow, Refused::Workflow),
            (self.grant.is_for(job), Refused::Source),
            (self.grant.reach().holds(right), Refused::Right),
            (!of_another(job.trigger(), right), Refused::PullRequest),
            (!(right == Right::Live && open), Refused::Unprotected),
        ])
    }
}
