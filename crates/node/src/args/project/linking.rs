//! A repository whose CI jobs are to deploy an app, as a command line names it.

use std::path::{Path, PathBuf};

use oleaph_jobs::PublisherId;
use oleaph_link::{Branch, Publishing, Repository, Wish};
use oleaph_meta::SpaceName;
use oleaph_storage::{AppName, BucketName};

use crate::args::project::job::Origin;
use crate::args::project::settings::Settings;
use crate::args::{Joining, Joins, Taken, UsageError, read};

/// A repository whose CI jobs are to deploy an app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Linking {
    space: SpaceName,
    app: AppName,
    node: Origin,
    repository: Option<Repository>,
    branch: Option<Branch>,
    publishing: Option<Publishing>,
    bucket: Option<BucketName>,
    build: Option<String>,
    authority: Option<PathBuf>,
}

impl Linking {
    /// Reads the arguments after `link`: how to join the cluster of the app's
    /// space, too.
    pub(in crate::args) fn parse(
        mut args: impl Iterator<Item = String>,
    ) -> Result<(Joining, Self), UsageError> {
        let app = args.next().ok_or(UsageError::Missing("link <app>"))?;
        let app = read("link", &app, |name| name.parse().ok())?;
        let mut joins = Joins::default();
        let (mut node, mut repository, mut branch) = (None, None, None);
        let (mut bucket, mut build, mut authority) = (None, None, None);
        let mut publishing = None;
        while let Some(arg) = args.next() {
            if joins.take(&arg, &mut args)? == Taken::Taken {
                continue;
            }
            let mut value = |option| args.next().ok_or(UsageError::Missing(option));
            match arg.as_str() {
                "--to" => node = Some(read("--to", &value("--to")?, |to| to.parse().ok())?),
                "--repository" => {
                    let url = value("--repository")?;
                    repository = Some(read("--repository", &url, |url| url.parse().ok())?);
                }
                "--branch" => {
                    let name = value("--branch")?;
                    branch = Some(read("--branch", &name, |name| name.parse().ok())?);
                }
                "--bucket" => {
                    let name = value("--bucket")?;
                    bucket = Some(read("--bucket", &name, |name| name.parse().ok())?);
                }
                "--candidate" => publishing = Some(Publishing::Candidate),
                "--live" => publishing = Some(Publishing::Live),
                "--build" => build = Some(value("--build")?),
                "--ca" => authority = Some(PathBuf::from(value("--ca")?)),
                _ => return Err(UsageError::Option(arg)),
            }
        }
        let node = node.ok_or(UsageError::Missing("--to"))?;
        let joining = joins.joining()?;
        let linking = Self {
            node,
            space: joining.space().clone(),
            app,
            repository,
            branch,
            publishing,
            bucket,
            build,
            authority,
        };
        Ok((joining, linking))
    }

    /// What the settings of the project are to say of the app, for its branch
    /// and its pull requests to have the publishers `ids`.
    #[must_use]
    pub fn section(&self, ids: [PublisherId; 2]) -> String {
        Settings::section(&self.app, (&self.node, &self.space), ids)
    }

    /// What is asked for, of the repository that `origin` tells unless another
    /// is named. The versions of the branch come to what is `usual` in the
    /// space, unless something else is asked for.
    ///
    /// # Errors
    ///
    /// Those of `origin`.
    pub fn wish<E>(
        &self,
        origin: impl FnOnce() -> Result<Repository, E>,
        usual: Publishing,
    ) -> Result<Wish, E> {
        let repository = self.repository.clone().map_or_else(origin, Ok)?;
        let mut wish = Wish::new(self.app.clone(), repository);
        wish.branch.clone_from(&self.branch);
        wish.publishing = self.publishing.unwrap_or(usual);
        wish.bucket.clone_from(&self.bucket);
        if let Some(build) = &self.build {
            wish.build.clone_from(build);
        }
        Ok(wish)
    }

    /// The file with the certificate of the authority that vouches for the
    /// service, if it is not one that everyone trusts.
    #[must_use]
    pub fn authority(&self) -> Option<&Path> {
        self.authority.as_deref()
    }
}
