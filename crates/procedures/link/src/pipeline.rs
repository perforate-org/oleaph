//! The files that have a service run the jobs that deploy an app.

use std::fmt;
use std::str::FromStr;

use oleaph_jobs::{Grant, Incomplete, Publisher, Service, Source};
use oleaph_storage::AppName;

use crate::{Facts, Repository};

use self::mends::Mends;

mod mends;

/// The branch whose versions go to the app: its name is written as it is into
/// what a service runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Branch(String);

/// A name holds what would have to be quoted in a pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "write the pipeline by hand for a branch with other than letters, digits and ._-/ in its name"
)]
#[non_exhaustive]
pub struct NotPlain;

impl FromStr for Branch {
    type Err = NotPlain;

    fn from_str(name: &str) -> Result<Self, NotPlain> {
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '/');
        if name.starts_with(|c: char| c.is_ascii_alphanumeric()) && name.chars().all(plain) {
            Ok(Self(name.to_owned()))
        } else {
            Err(NotPlain)
        }
    }
}

/// What the version of a branch comes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Publishing {
    /// It runs.
    #[default]
    Live,
    /// It is kept to try, until a controller has it run.
    Candidate,
}

/// The jobs that deploy an app from a repository: those of a branch, and those
/// that show each pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pipeline {
    app: AppName,
    repository: Repository,
    facts: Facts,
    branch: Branch,
    publishing: Publishing,
    build: String,
}

/// A file of the project, or what to add to one that is there.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Page {
    /// Where it is in the project.
    pub path: String,
    /// What it says.
    pub text: String,
}

impl Page {
    /// The file at `path` in the project, which says `text`.
    #[must_use]
    pub const fn new(path: String, text: String) -> Self {
        Self { path, text }
    }
}

/// What every GitLab pipeline is told by.
const GITLAB: &str = ".gitlab-ci.yml";

/// How a job comes by the command. It goes before the repository is there, or
/// away from it: cargo would run what the settings in it say.
const INSTALLS: &str =
    "cargo install --locked --git https://github.com/perforate-org/oleaph oleaph-node";

/// Where the builds leave the app.
const BUILT: &str = "dist/oleaph";

impl Pipeline {
    /// The jobs of `repository`, of which its service said `facts`, that deploy
    /// `app` after the command `build` left it. The version of `branch` comes
    /// to what `publishing` says.
    #[must_use]
    pub fn new(
        app: AppName,
        (repository, facts): (Repository, Facts),
        (branch, publishing): (Branch, Publishing),
        build: String,
    ) -> Self {
        Self {
            app,
            repository,
            facts,
            branch,
            publishing,
            build,
        }
    }

    /// The publishers its jobs are: of the branch, and of pull requests.
    ///
    /// # Errors
    ///
    /// Never, as each has a name.
    pub fn publishers(&self) -> Result<[Publisher; 2], Incomplete> {
        let source = Source::Branch(self.branch.0.clone());
        let of_branch = match self.publishing {
            Publishing::Live => Grant::Live(source),
            Publishing::Candidate => Grant::Candidates(source),
        };
        let publisher = |grant| {
            let workflow = match self.repository.service() {
                Service::GitLab => GITLAB.to_owned(),
                Service::GitHub | _ => self.file(),
            };
            self.repository.publisher(&self.facts, (workflow, grant))
        };
        Ok([publisher(of_branch)?, publisher(Grant::PullRequests)?])
    }

    /// Where the jobs are told.
    fn file(&self) -> String {
        let folder = match self.repository.service() {
            Service::GitLab => ".gitlab",
            Service::GitHub | _ => ".github/workflows",
        };
        format!("{folder}/oleaph-{}.yml", self.app)
    }

    /// The file that tells the jobs, which is the app's alone.
    #[must_use]
    pub fn jobs(&self) -> Page {
        let text = match self.repository.service() {
            Service::GitLab => self.gitlab(),
            Service::GitHub | _ => self.github(),
        };
        let path = self.file();
        Page { path, text }
    }

    /// What another file has to say for the service to find
    /// [`Pipeline::jobs`]: that file is the project's.
    #[must_use]
    pub fn include(&self) -> Option<Page> {
        match self.repository.service() {
            Service::GitLab => Some(Page {
                path: GITLAB.to_owned(),
                text: format!("include:\n  - local: {}\n", self.file()),
            }),
            Service::GitHub | _ => None,
        }
    }

    /// What `oleaph deploy` is told besides the app, for the branch.
    const fn option(&self) -> &'static str {
        match self.publishing {
            Publishing::Live => "",
            Publishing::Candidate => "--preview",
        }
    }

    /// The build, as a string of YAML: one of JSON is.
    fn command(&self) -> impl fmt::Display {
        serde_json::Value::String(self.build.clone())
    }

    fn github(&self) -> String {
        let (app, branch, build) = (&self.app, &self.branch.0, self.command());
        let otherwise = match self.option() {
            "" => String::new(),
            option => format!(" || '{option}'"),
        };
        let mends = Mends::of(&self.app, self.publishing, &self.build);
        let (daily, group) = (mends.trigger(), mends.group());
        let (go, unless) = (mends.toolchain(), mends.unless());
        let (fixes, needs) = (mends.job(), mends.needs());
        let (deploys, mended) = (mends.condition(), mends.deploys());
        format!(
            r#"# Deploys {app}, and shows its pull requests. `oleaph link` wrote it for you to change.
name: oleaph-{app}
on:
  push:
    branches: ["{branch}"]
  pull_request:
    types: [opened, synchronize, reopened, closed]
{daily}permissions:
  contents: read
concurrency: oleaph-{app}-${{{{ {group}github.event.number || github.ref }}}}
jobs:
  build:
    if: {unless}github.event.action != 'closed'
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v6
{go}      - run: {build}
      - uses: actions/upload-artifact@v6
        with:
          name: built
          path: {BUILT}
{fixes}  # It may ask for a token, so it runs nothing of the repository, whose settings
  # cargo would read too. GitHub gives no token to a pull request from a fork.
  deploy:
    needs: {needs}
    if: {deploys}
    runs-on: ubuntu-latest
    permissions:
      contents: read
      id-token: write
    steps:
      - run: {INSTALLS}
      - uses: actions/checkout@v6
      - uses: actions/download-artifact@v7
        with:
          name: built
          path: {BUILT}
{mended}oleaph deploy {app} ${{{{ github.event.number && format('--pr {{0}}', github.event.number){otherwise} }}}}
  close:
    if: github.event.action == 'closed' && github.event.pull_request.head.repo.id == github.event.repository.id
    runs-on: ubuntu-latest
    permissions:
      contents: read
      id-token: write
    steps:
      - run: {INSTALLS}
      - uses: actions/checkout@v6
      - run: oleaph deploy {app} --pr ${{{{ github.event.number }}}} --close
"#
        )
    }

    fn gitlab(&self) -> String {
        let (app, branch, build) = (&self.app, &self.branch.0, self.command());
        let option = self.option();
        format!(
            r#"# Deploys {app}, and shows its merge requests. `oleaph link` wrote it for you to change.
.oleaph-{app}:
  rules:
    - if: $CI_PIPELINE_SOURCE == "merge_request_event"
      variables:
        OLEAPH_OPTIONS: --pr $CI_MERGE_REQUEST_IID
    - if: $CI_COMMIT_BRANCH == "{branch}"
      variables:
        OLEAPH_OPTIONS: "{option}"
oleaph-{app}-build:
  extends: .oleaph-{app}
  stage: build
  image: node:24
  script:
    - {build}
  artifacts:
    paths: [{BUILT}]
# GitLab signs the token of `deploy` before that starts: this tells what for.
oleaph-{app}-audience:
  extends: .oleaph-{app}
  stage: build
  image: rust:1
  needs: [oleaph-{app}-build]
  script:
    - (cd / && {INSTALLS})
    - audience=$(oleaph deploy {app} $OLEAPH_OPTIONS --audience)
    - echo "OLEAPH_AUDIENCE=$audience" > audience.env
  artifacts:
    reports:
      dotenv: audience.env
oleaph-{app}-deploy:
  extends: .oleaph-{app}
  stage: deploy
  image: rust:1
  needs: [oleaph-{app}-build, oleaph-{app}-audience]
  id_tokens:
    OLEAPH_TOKEN:
      aud: $OLEAPH_AUDIENCE
  script:
    - (cd / && {INSTALLS})
    - oleaph deploy {app} $OLEAPH_OPTIONS
"#
        )
    }
}

#[cfg(test)]
mod tests;
