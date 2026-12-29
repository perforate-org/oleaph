//! Linking a repository to an app for an operator in the browser, as `oleaph
//! link` does for a controller in a checkout of it.

use std::fmt;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use oleaph_crypto::Principal;
use oleaph_fetch::Authorities;
use oleaph_link::{Branch, Page, Pipeline, Publishing, Repository, Wish};
use oleaph_meta::{Meta, SpaceName};
use oleaph_net::{Quic, Replica};
use oleaph_storage::{AppName, BucketName};
use serde::{Deserialize, Deserializer, Serialize};

use super::github::{Errand, Ran, Sources};
use crate::NodeError;
use crate::args::project::job::Origin;
use crate::args::project::settings::Settings;
use crate::chores::install::asked::Operated;
use crate::client::installing::SETTINGS;

/// How long an operator waits: a shard with no majority adds nothing.
const PATIENCE: Duration = Duration::from_secs(30);

/// What an operator is told who waited that long.
const LATE: &str = "it took too long: try again";

/// What an operator asks for.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Link {
    #[serde(deserialize_with = "spelled")]
    space: SpaceName,
    #[serde(deserialize_with = "spelled")]
    app: AppName,
    /// Where the jobs ask for it.
    #[serde(deserialize_with = "spelled")]
    node: Origin,
    #[serde(deserialize_with = "spelled")]
    repository: Repository,
    #[serde(default, deserialize_with = "spelled_or_none")]
    branch: Option<Branch>,
    #[serde(default)]
    publishing: Come,
    #[serde(default, deserialize_with = "spelled_or_none")]
    bucket: Option<BucketName>,
    build: Option<String>,
    /// What the repository's service is asked with. It is kept nowhere.
    token: Option<String>,
}

/// What the versions of the branch come to.
#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Come {
    #[default]
    Live,
    Candidate,
}

/// What came of it.
#[derive(Debug, Serialize)]
pub struct Linked {
    publishers: Numbers,
    /// What is left to commit to the repository.
    files: Vec<File>,
}

/// The numbers of the publishers that the repository's jobs are.
#[derive(Debug, Serialize)]
struct Numbers {
    branch: String,
    pulls: String,
}

/// What the repository is to have in a file.
#[derive(Debug, Serialize)]
struct File {
    path: String,
    text: String,
    place: Place,
}

/// Where the text of a file goes.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
enum Place {
    /// It is all of a new file.
    New,
    /// It is added to what the file says, if there is one.
    Added,
}

// The token is not told.
impl fmt::Debug for Link {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Link")
            .field("space", &self.space)
            .field("app", &self.app)
            .field("repository", &self.repository)
            .finish_non_exhaustive()
    }
}

/// A value as its text form says it.
pub(super) fn spelled<'de, D: Deserializer<'de>, T: FromStr<Err: fmt::Display>>(
    deserializer: D,
) -> Result<T, D::Error> {
    let text = String::deserialize(deserializer)?;
    let read = text.parse();
    read.map_err(|error| serde::de::Error::custom(format!("{text:?}: {error}")))
}

/// The same, which may be left out.
pub(super) fn spelled_or_none<'de, D: Deserializer<'de>, T: FromStr<Err: fmt::Display>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    spelled(deserializer).map(Some)
}

/// What links repositories to apps for the operators of a node.
#[derive(Debug)]
pub(super) struct Linker {
    quic: Quic,
    authorities: Authorities,
    sources: Sources,
}

impl Linker {
    /// One that reaches the leader of the meta shard through `quic`, and the
    /// services that `authorities` vouch for. Private repositories at GitHub
    /// are told of by the app that `sources` keep.
    pub(super) const fn new(quic: Quic, authorities: Authorities, sources: Sources) -> Self {
        Self {
            quic,
            authorities,
            sources,
        }
    }

    /// Does the `errand` of the operator `by` at GitHub.
    pub(super) async fn github(&self, by: &Principal, errand: Errand) -> Result<Ran, String> {
        let running = tokio::time::timeout(PATIENCE, self.sources.run(by, errand));
        running.await.map_err(|_late| LATE.to_owned())?
    }

    /// Does what `link` says, by `meta`, the node's replica of the meta shard,
    /// if it has one.
    pub(super) async fn link(
        &self,
        meta: Option<Arc<Replica>>,
        link: Link,
    ) -> Result<Linked, String> {
        let meta = meta.ok_or("this node holds no replica of the meta shard: ask one that does")?;
        let linking = tokio::time::timeout(PATIENCE, self.linked(&meta, link));
        let linked = linking.await;
        let linked = linked.map_err(|_late| LATE.to_owned())?;
        linked.map_err(|error| error.to_string())
    }

    async fn linked(&self, meta: &Replica, link: Link) -> Result<Linked, NodeError> {
        let mut wish = Wish::new(link.app, link.repository);
        wish.branch = link.branch;
        wish.publishing = match link.publishing {
            Come::Live => Publishing::Live,
            Come::Candidate => Publishing::Candidate,
        };
        wish.bucket = link.bucket;
        wish.build = link.build.unwrap_or(wish.build);
        let token = match link.token.filter(|token| !token.is_empty()) {
            Some(token) => Some(token),
            // What GitHub tells to all needs none, so an app that fails is as
            // good as none.
            None => self.sources.token(&wish.repository).await.ok().flatten(),
        };
        let pipeline = wish.pipeline(self.authorities.clone(), token).await?;
        let roll = Operated::new(Meta::new(meta, &self.quic), link.space.clone());
        let ids = wish.enrol(&pipeline, &roll).await?;
        let section = Settings::section(&wish.app, (&link.node, &link.space), ids);
        let [branch, pulls] = ids.map(|id| id.to_string());
        Ok(Linked {
            publishers: Numbers { branch, pulls },
            files: files(section, &pipeline),
        })
    }
}

/// What the repository is to have: `section` in its settings, and what has the
/// jobs of `pipeline` run.
fn files(section: String, pipeline: &Pipeline) -> Vec<File> {
    let settings = Page::new(SETTINGS.to_owned(), section);
    let mut files = vec![
        File::of(settings, Place::Added),
        File::of(pipeline.jobs(), Place::New),
    ];
    files.extend(
        pipeline
            .include()
            .map(|include| File::of(include, Place::Added)),
    );
    files
}

impl File {
    fn of(page: Page, place: Place) -> Self {
        Self {
            path: page.path,
            text: page.text,
            place,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_that_is_shown_keeps_its_token() {
        let asked = r#"{"space":"default","app":"shop","node":"https://db.example","repository":"https://github.com/octocat/shop","token":"ghp_kept"}"#;
        let shown = format!("{:?}", serde_json::from_str::<Link>(asked).unwrap());
        assert!(
            shown.contains("octocat") && !shown.contains("ghp_"),
            "{shown}"
        );
    }
}
