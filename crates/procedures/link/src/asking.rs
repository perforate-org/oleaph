//! Asks a repository's service for its numbers, and has its jobs added to the
//! publishers of a space.

use std::io;

use hyper::Request;
use hyper::body::Bytes;
use oleaph_fetch::{Authorities, Fetcher};
use oleaph_jobs::PublisherId;
use oleaph_meta::{Enrolling, Enrolment, Publishers};
use oleaph_storage::{AppName, BucketName};

use crate::{Branch, Facts, NotPlain, Pipeline, Publishing, Repository, Unanswered};

/// The most of a service's answer that is read, in bytes.
const MOST: usize = 1 << 20;

/// What builds an app, unless told.
const BUILD: &str = "npm ci && npm run build";

/// A repository's jobs cannot be told how to deploy an app.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unlinked {
    /// The service was not asked.
    #[error("{0} could not be asked: {1}")]
    Unasked(Repository, #[source] io::Error),
    /// The service tells nothing of the repository.
    #[error("{0}: {1}")]
    Unanswered(Repository, #[source] Unanswered),
    /// The repository has no branch yet.
    #[error("{0} is empty: name the branch that it will have")]
    Branchless(Repository),
    /// The main branch has a name that is not written into a pipeline.
    #[error(transparent)]
    NotPlain(#[from] NotPlain),
}

/// A repository whose jobs are to deploy an app, as someone asks for it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Wish {
    /// The app.
    pub app: AppName,
    /// The repository.
    pub repository: Repository,
    /// Whose versions go to the app, unless it is the main one.
    pub branch: Option<Branch>,
    /// What those come to.
    pub publishing: Publishing,
    /// Where the files of the versions go, if they have any.
    pub bucket: Option<BucketName>,
    /// The command that builds the app.
    pub build: String,
}

impl Wish {
    /// One for `app` to go live from the main branch of `repository`.
    #[must_use]
    pub fn new(app: AppName, repository: Repository) -> Self {
        Self {
            app,
            repository,
            branch: None,
            publishing: Publishing::Live,
            bucket: None,
            build: BUILD.to_owned(),
        }
    }

    /// The jobs that do so, by what the repository's service says of it when
    /// it is asked with `token`. The service is one that `authorities` vouch
    /// for.
    ///
    /// # Errors
    ///
    /// When it does not tell the numbers of the repository, or the main branch
    /// has to be named.
    pub async fn pipeline(
        &self,
        authorities: Authorities,
        token: Option<String>,
    ) -> Result<Pipeline, Unlinked> {
        let repository = self.repository.clone();
        let facts = facts(&repository, authorities, token).await?;
        let branch = match (&self.branch, &facts.branch) {
            (Some(branch), _) => branch.clone(),
            (None, Some(main)) => main.parse()?,
            (None, None) => return Err(Unlinked::Branchless(repository)),
        };
        let publishing = (branch, self.publishing);
        let (app, build) = (self.app.clone(), self.build.clone());
        Ok(Pipeline::new(app, (repository, facts), publishing, build))
    }

    /// The numbers of the publishers that the jobs of `pipeline` are, of the
    /// branch and of pull requests, in the space whose publishers `roll` keeps:
    /// they are added unless they are there.
    ///
    /// # Errors
    ///
    /// When `roll` does not add them.
    pub async fn enrol<R: Roll>(
        &self,
        pipeline: &Pipeline,
        roll: &R,
    ) -> Result<[PublisherId; 2], R::Error> {
        let publishers = pipeline.publishers().map_err(io::Error::other)?;
        let [branch, pulls] = publishers.map(|publisher| {
            let enrolment = Enrolment::new(self.app.clone(), publisher);
            match &self.bucket {
                Some(bucket) => enrolment.with_files(bucket.clone()),
                None => enrolment,
            }
        });
        Ok([added(roll, branch).await?, added(roll, pulls).await?])
    }
}

/// What keeps the publishers of a space.
pub trait Roll: Sync {
    /// Why it did not do as asked.
    type Error: From<io::Error> + Send;

    /// Does what `enrolling` says to them, and tells which there are then.
    fn enrol(
        &self,
        enrolling: Enrolling,
    ) -> impl Future<Output = Result<Publishers, Self::Error>> + Send;
}

/// The number of the publisher that `enrolment` says, which `roll` adds unless
/// it is there.
async fn added<R: Roll>(roll: &R, enrolment: Enrolment) -> Result<PublisherId, R::Error> {
    if let Some(id) = number(&roll.enrol(Enrolling::List).await?, &enrolment) {
        return Ok(id);
    }
    let mut drawn = [0; 16];
    getrandom::fill(&mut drawn).map_err(io::Error::other)?;
    let adding = Enrolling::Add(PublisherId::new(drawn), enrolment.clone());
    let listed = number(&roll.enrol(adding).await?, &enrolment);
    let gone = || io::Error::other("somebody removed the publisher while it was added");
    Ok(listed.ok_or_else(gone)?)
}

/// The number that `publishers` have `enrolment` by.
fn number(publishers: &Publishers, enrolment: &Enrolment) -> Option<PublisherId> {
    let mut all = publishers.iter();
    let (id, _) = all.find(|(_, other)| *other == enrolment)?;
    Some(id)
}

/// What the service of `repository`, which `authorities` vouch for, says of it
/// to the bearer of `token`.
async fn facts(
    repository: &Repository,
    authorities: Authorities,
    token: Option<String>,
) -> Result<Facts, Unlinked> {
    let url = repository.question();
    let asking = move || {
        let fetcher = Fetcher::trusting("oleaph-link", authorities)?.reading(MOST);
        fetcher.ask(|| {
            let mut request = Request::get(&url)
                .header("accept", "application/json")
                .header("user-agent", "oleaph");
            if let Some(token) = &token {
                request = request.header("authorization", format!("Bearer {token}"));
            }
            request.body(Bytes::new()).map_err(io::Error::other)
        })
    };
    let asked = tokio::task::spawn_blocking(asking).await;
    let asked = asked.map_err(io::Error::other).and_then(|answer| answer);
    let answer = asked.map_err(|error| Unlinked::Unasked(repository.clone(), error))?;
    let told = repository.told(answer.status().as_u16(), answer.body());
    told.map_err(|why| Unlinked::Unanswered(repository.clone(), why))
}
