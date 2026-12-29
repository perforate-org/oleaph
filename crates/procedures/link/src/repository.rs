//! A repository at GitHub or a GitLab.

use std::fmt;
use std::str::FromStr;

use oleaph_jobs::{Grant, Incomplete, Issuer, Publisher, Service};
use serde::Deserialize;

const GITHUB: &str = "github.com";

/// A repository at GitHub or a GitLab, by its name there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repository {
    /// `github.com`, or where a GitLab is, with its port if it has another.
    host: String,
    /// Such as `octocat/shop`.
    path: String,
    issuer: Issuer,
}

/// The text names no [`Repository`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "a repository is written `https://<host>/<owner>/<name>` or `git@<host>:<owner>/<name>`, at \
     github.com or a GitLab"
)]
#[non_exhaustive]
pub struct NoRepository;

/// What a service says of a repository.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Facts {
    /// The number that it keeps when it is renamed.
    pub repository: u64,
    /// That of the account or group it belongs to.
    pub owner: u64,
    /// Its main branch, unless it is empty.
    pub branch: Option<String>,
}

/// A service told nothing of a repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unanswered {
    /// It has none of the name, or does not say so to whoever asked.
    #[error(
        "there is no such repository, or it is private: set GITHUB_TOKEN, or GITLAB_TOKEN and \
         GITLAB_HOST, to a token that may read it and where it goes"
    )]
    Unknown,
    /// It has another name now.
    #[error("the repository was renamed or moved: name it as it is called now")]
    Moved,
    /// It answered with this status.
    #[error("the service answered {0}")]
    Status(u16),
    /// Its answer does not say the numbers.
    #[error("the service's answer does not say the numbers of the repository and its owner")]
    Illegible,
}

/// The part of either service's answer that counts.
#[derive(Deserialize)]
struct Told {
    id: u64,
    /// GitLab calls it the namespace.
    #[serde(alias = "namespace")]
    owner: Numbered,
    default_branch: Option<String>,
}

#[derive(Deserialize)]
struct Numbered {
    id: u64,
}

impl FromStr for Repository {
    type Err = NoRepository;

    /// Reads the URL of its page, or one that git fetches it from.
    fn from_str(text: &str) -> Result<Self, NoRepository> {
        let (host, path) = if let Some(rest) = text.strip_prefix("https://") {
            rest.split_once('/').ok_or(NoRepository)?
        } else if let Some(rest) = text.strip_prefix("ssh://git@") {
            let (host, path) = rest.split_once('/').ok_or(NoRepository)?;
            // The port is that of SSH.
            (host.split_once(':').map_or(host, |(host, _)| host), path)
        } else {
            let rest = text.strip_prefix("git@").ok_or(NoRepository)?;
            rest.split_once(':').ok_or(NoRepository)?
        };
        let path = path.trim_end_matches('/');
        let path = path.strip_suffix(".git").unwrap_or(path);
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
        let is_name = |part: &str| {
            !matches!(part, "" | "." | "..") && !part.starts_with('-') && part.chars().all(plain)
        };
        let depth = path.split('/').count();
        let (issuer, fits) = if host == GITHUB {
            (Issuer::github(), depth == 2)
        } else {
            let issuer = Issuer::new(&format!("https://{host}"), Service::GitLab);
            (issuer.map_err(|_| NoRepository)?, depth >= 2)
        };
        if !fits || !path.split('/').all(is_name) {
            return Err(NoRepository);
        }
        Ok(Self {
            host: host.to_owned(),
            path: path.to_owned(),
            issuer,
        })
    }
}

impl fmt::Display for Repository {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "https://{}/{}", self.host, self.path)
    }
}

impl Repository {
    /// The service that it is at.
    #[must_use]
    pub const fn service(&self) -> Service {
        self.issuer.service()
    }

    /// Its name, after that of its owner.
    pub(crate) fn path(&self) -> &str {
        &self.path
    }

    /// Its jobs that `workflow` tells what to do and that `grant` is for, while
    /// it has the numbers that `facts` say.
    ///
    /// # Errors
    ///
    /// When `workflow`, or a name in `grant`, is empty.
    pub fn publisher(
        &self,
        facts: &Facts,
        (workflow, grant): (String, Grant),
    ) -> Result<Publisher, Incomplete> {
        let issuer = self.issuer.clone();
        Publisher::new(issuer, facts.repository, facts.owner, workflow, grant)
    }

    /// The token to ask its service with, by the variables that `said` tells.
    /// One for a GitLab goes to gitlab.com alone, or to the one that
    /// `GITLAB_HOST` names as GitLab's own command has it: a remote may be
    /// anywhere.
    pub fn token(&self, said: impl Fn(&str) -> Option<String>) -> Option<String> {
        let its = match self.service() {
            Service::GitLab => {
                let host = said("GITLAB_HOST").unwrap_or_else(|| "gitlab.com".to_owned());
                let host = host.strip_prefix("https://").unwrap_or(&host);
                let url = format!("https://{}", host.trim_end_matches('/'));
                (url == self.issuer.url()).then_some("GITLAB_TOKEN")
            }
            Service::GitHub | _ => Some("GITHUB_TOKEN"),
        };
        said(its?).filter(|token| !token.is_empty())
    }

    /// The URL to `GET` what [`Repository::told`] reads, as JSON. The bearer
    /// of a token of the service may ask about a private one.
    #[must_use]
    pub fn question(&self) -> String {
        match self.service() {
            Service::GitLab => {
                let path = self.path.replace('/', "%2F");
                format!("https://{}/api/v4/projects/{path}", self.host)
            }
            Service::GitHub | _ => format!("https://api.{}/repos/{}", self.host, self.path),
        }
    }

    /// What the service says, by the status and the body of its answer to
    /// [`Repository::question`].
    ///
    /// # Errors
    ///
    /// When it says nothing of the repository.
    pub fn told(&self, status: u16, body: &[u8]) -> Result<Facts, Unanswered> {
        match status {
            200 => {}
            // GitLab asks who it is before it says that there is none.
            401 | 403 | 404 => return Err(Unanswered::Unknown),
            301 | 302 | 307 | 308 => return Err(Unanswered::Moved),
            other => return Err(Unanswered::Status(other)),
        }
        let told: Told = serde_json::from_slice(body).map_err(|_| Unanswered::Illegible)?;
        Ok(Facts {
            repository: told.id,
            owner: told.owner.id,
            branch: told.default_branch,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repository_is_named_as_its_page_or_as_git_has_it() {
        for (text, page, question) in [
            (
                "https://github.com/octocat/shop",
                "https://github.com/octocat/shop",
                "https://api.github.com/repos/octocat/shop",
            ),
            (
                "git@github.com:octocat/shop.git",
                "https://github.com/octocat/shop",
                "https://api.github.com/repos/octocat/shop",
            ),
            (
                "https://gitlab.example:8443/group/sub/shop.git/",
                "https://gitlab.example:8443/group/sub/shop",
                "https://gitlab.example:8443/api/v4/projects/group%2Fsub%2Fshop",
            ),
            (
                "ssh://git@gitlab.example:2222/group/shop.git",
                "https://gitlab.example/group/shop",
                "https://gitlab.example/api/v4/projects/group%2Fshop",
            ),
        ] {
            let repository: Repository = text.parse().unwrap();
            assert_eq!(repository.to_string(), page);
            assert_eq!(repository.question(), question);
        }
        let of = |text: &str| text.parse::<Repository>().unwrap().issuer;
        assert_eq!(of("https://github.com/octocat/shop"), Issuer::github());
        let own = Issuer::new("https://gitlab.example", Service::GitLab).unwrap();
        assert_eq!(of("https://gitlab.example/group/shop"), own);
    }

    #[test]
    fn nothing_else_is_a_repository() {
        for text in [
            "",
            "octocat/shop",
            "http://github.com/octocat/shop",
            "https://github.com",
            "https://github.com/octocat",
            "https://github.com/octocat/shop/issues",
            "https://github.com/octocat/..",
            "https://github.com/octocat/-shop",
            "https://github.com/octocat/shop?tab=readme",
            "https://user@gitlab.example/group/shop",
            "https://gitlab.example/shop",
            "https://gitlab.example/group//shop",
            "git@github.com/octocat/shop",
        ] {
            assert_eq!(text.parse::<Repository>(), Err(NoRepository), "{text}");
        }
    }

    #[test]
    fn each_service_tells_the_numbers_in_its_own_words() {
        let shop: Repository = "https://github.com/octocat/shop".parse().unwrap();
        let facts = |branch: Option<&str>| Facts {
            repository: 1,
            owner: 2,
            branch: branch.map(str::to_owned),
        };
        let github = br#"{"id": 1, "name": "shop", "owner": {"id": 2}, "default_branch": "main"}"#;
        assert_eq!(shop.told(200, github), Ok(facts(Some("main"))));
        let gitlab =
            br#"{"id": 1, "namespace": {"id": 2, "kind": "group"}, "default_branch": null}"#;
        assert_eq!(shop.told(200, gitlab), Ok(facts(None)));
        assert_eq!(shop.told(200, b"{}"), Err(Unanswered::Illegible));
        for (status, why) in [
            (401, Unanswered::Unknown),
            (404, Unanswered::Unknown),
            (301, Unanswered::Moved),
            (500, Unanswered::Status(500)),
        ] {
            assert_eq!(shop.told(status, github), Err(why), "{status}");
        }
    }

    #[test]
    fn a_token_goes_nowhere_but_to_its_service() {
        let token = |url: &str, host: Option<&str>| {
            let repository: Repository = url.parse().unwrap();
            repository.token(|name| match name {
                "GITLAB_HOST" => host.map(str::to_owned),
                "GITHUB_TOKEN" | "GITLAB_TOKEN" => Some(name.to_owned()),
                _ => None,
            })
        };
        let hub = "https://github.com/octocat/shop";
        let (lab, own) = ("https://gitlab.com/a/b", "https://gitlab.example/a/b");
        let its = Some("GITLAB_TOKEN".to_owned());
        assert_eq!(token(hub, None).as_deref(), Some("GITHUB_TOKEN"));
        assert_eq!(token(lab, None), its);
        assert_eq!(token(own, None), None);
        assert_eq!(token(own, Some("gitlab.example")), its);
        assert_eq!(token(own, Some("https://gitlab.example/")), its);
        assert_eq!(token(lab, Some("gitlab.example")), None);
        let empty = hub.parse::<Repository>().unwrap();
        assert_eq!(empty.token(|_| Some(String::new())), None);
    }
}
