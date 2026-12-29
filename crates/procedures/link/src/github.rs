//! A GitHub App of an operator's own, by which a node learns of the
//! repositories that the operator picks, private ones too, with no token to
//! type in.
//!
//! All it may do is to read what a repository is called and numbered. Whoever
//! gets at its key learns no more than that: to publish takes a job of the
//! repository.

use std::fmt;
use std::io;
use std::str::FromStr;
use std::time::{Duration, SystemTime};

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::KeyPair;
use aws_lc_rs::signature::RSA_PKCS1_SHA256;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use oleaph_fetch::{Answer, Authorities};
use oleaph_jobs::Service;
use rustls::pki_types::PrivatePkcs1KeyDer;
use rustls::pki_types::pem::PemObject as _;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::Repository;
use crate::service::Question;

/// The most repositories that a page of GitHub's answer has.
const PAGE: usize = 100;

/// The most pages that are read for each account: whoever has more names the
/// repository.
const PAGES: usize = 10;

/// For how long GitHub is told to believe a proof: it takes ten minutes at
/// most, by its own clock.
const PROVEN: Duration = Duration::from_secs(9 * 60);

/// How much a clock may be ahead of GitHub's.
const AHEAD: Duration = Duration::from_secs(60);

/// GitHub did not do as asked.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Refused {
    /// It could not be asked.
    #[error("GitHub could not be asked: {0}")]
    Unasked(#[from] io::Error),
    /// It knows no such app, or no such code of one.
    #[error("GitHub does not know the app: it was deleted there, or made over an hour ago")]
    Unknown,
    /// It answered with this status.
    #[error("GitHub answered {0}")]
    Status(u16),
    /// It answered something else than it says it does.
    #[error("GitHub's answer is not of the form it has")]
    Illegible,
    /// The key of the app signs nothing.
    #[error("the key of the GitHub App is not one of RSA")]
    Key,
}

/// The name of an organization at GitHub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Organization(String);

/// The text is no name of an [`Organization`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("an organization at GitHub is named with letters, digits and hyphens")]
#[non_exhaustive]
pub struct NoOrganization;

impl FromStr for Organization {
    type Err = NoOrganization;

    fn from_str(text: &str) -> Result<Self, NoOrganization> {
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
        if text.is_empty() || !text.chars().all(plain) {
            return Err(NoOrganization);
        }
        Ok(Self(text.to_owned()))
    }
}

/// What a browser posts to GitHub for its user to make an app there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Form {
    /// Where it posts.
    pub action: String,
    /// The one field that it posts, by this name.
    pub manifest: String,
}

impl Form {
    /// One for an app called `name` that belongs to `owner`, or else to the
    /// user. GitHub sends the browser back to the page `back` with a code for
    /// [`GitHub::made`], and with `state`, by which that page knows that it
    /// asked.
    #[must_use]
    pub fn new(name: &str, owner: Option<&Organization>, (back, state): (&str, &str)) -> Self {
        let owner = owner.map_or_else(String::new, |owner| format!("/organizations/{}", owner.0));
        let manifest = json!({
            "name": name,
            "url": back,
            "redirect_url": back,
            "setup_url": back,
            "public": false,
            "default_permissions": { "metadata": "read" },
        });
        Self {
            action: format!("https://github.com{owner}/settings/apps/new?state={state}"),
            manifest: manifest.to_string(),
        }
    }
}

/// An app at GitHub, with the key that proves to be it.
///
/// It is read from what GitHub says of a new one, of which the other secrets
/// are not kept: they are for what the app does not do.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Application {
    slug: String,
    client_id: String,
    pem: String,
}

// The key is not told.
impl fmt::Debug for Application {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Application")
            .field("slug", &self.slug)
            .finish_non_exhaustive()
    }
}

impl Application {
    /// What it is called in the URLs of its pages.
    #[must_use]
    pub fn slug(&self) -> &str {
        &self.slug
    }

    /// The page to pick its repositories at.
    #[must_use]
    pub fn picking(&self) -> String {
        format!("https://github.com/apps/{}/installations/new", self.slug)
    }

    /// A token by which GitHub takes its bearer for the app from `now` on.
    fn proof(&self, now: SystemTime) -> Result<String, Refused> {
        let key = PrivatePkcs1KeyDer::from_pem_slice(self.pem.as_bytes());
        let key = key.map_err(|_| Refused::Key)?;
        let key = KeyPair::from_der(key.secret_pkcs1_der()).map_err(|_| Refused::Key)?;
        let since = now.duration_since(SystemTime::UNIX_EPOCH);
        let since = since.map_err(io::Error::other)?;
        let claims = json!({
            "iss": self.client_id,
            "iat": since.saturating_sub(AHEAD).as_secs(),
            "exp": since.saturating_add(PROVEN).as_secs(),
        });
        let part = |part: String| URL_SAFE_NO_PAD.encode(part);
        let head = json!({ "alg": "RS256", "typ": "JWT" });
        let said = format!("{}.{}", part(head.to_string()), part(claims.to_string()));
        let mut signature = vec![0; key.public_modulus_len()];
        let random = SystemRandom::new();
        key.sign(&RSA_PKCS1_SHA256, &random, said.as_bytes(), &mut signature)
            .map_err(|_| Refused::Key)?;
        Ok(format!("{said}.{}", URL_SAFE_NO_PAD.encode(signature)))
    }
}

/// A repository that an app was given to read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Picked {
    /// Its page, which is how a [`Repository`] is written.
    #[serde(rename(deserialize = "html_url"))]
    pub url: String,
    /// Who sees it.
    pub visibility: Visibility,
}

/// Who sees a repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum Visibility {
    /// All.
    Public,
    /// Those that its owner lets in.
    Private,
    /// The members of its owner's enterprise.
    Internal,
}

/// An account whose owner lets an app read repositories.
#[derive(Deserialize)]
struct Installation {
    id: u64,
}

/// What an app shows to read the repositories of an [`Installation`], for an
/// hour.
#[derive(Deserialize)]
struct Pass {
    token: String,
}

/// A page of the repositories of an [`Installation`].
#[derive(Deserialize)]
struct Listed {
    repositories: Vec<Picked>,
}

/// GitHub, as it is asked for an [`Application`].
#[derive(Debug, Clone)]
pub struct GitHub {
    api: String,
    authorities: Authorities,
}

impl GitHub {
    /// The one that all share, whose servers `authorities` vouch for.
    #[must_use]
    pub fn new(authorities: Authorities) -> Self {
        Self {
            api: "https://api.github.com".to_owned(),
            authorities,
        }
    }

    /// The app that its user made by a [`Form`], for which GitHub gave the
    /// browser `code`. It is told once.
    ///
    /// # Errors
    ///
    /// [`Refused`].
    pub async fn made(&self, code: &str) -> Result<Application, Refused> {
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
        if code.is_empty() || !code.chars().all(plain) {
            return Err(Refused::Unknown);
        }
        let url = format!("{}/app-manifests/{code}/conversions", self.api);
        self.told(Question::post(url, String::new())).await
    }

    /// The repositories that `app` was given to read.
    ///
    /// # Errors
    ///
    /// [`Refused`].
    pub async fn picked(&self, app: &Application) -> Result<Vec<Picked>, Refused> {
        let url = format!("{}/app/installations?per_page={PAGE}", self.api);
        let installations = Question::get(url).by(app.proof(SystemTime::now())?);
        let installations: Vec<Installation> = self.told(installations).await?;
        let mut picked = Vec::new();
        for installation in installations {
            let only = json!({ "permissions": { "metadata": "read" } });
            // An owner may have it suspended, and the others have not.
            let Ok(token) = self.pass(app, &installation, only.to_string()).await else {
                continue;
            };
            picked.extend(self.all(&token).await?);
        }
        Ok(picked)
    }

    /// All the repositories that the bearer of `token` reads.
    async fn all(&self, token: &str) -> Result<Vec<Picked>, Refused> {
        let mut all = Vec::new();
        for page in 1..=PAGES {
            let at = format!("installation/repositories?per_page={PAGE}&page={page}");
            let listing = Question::get(format!("{}/{at}", self.api)).by(token.to_owned());
            let Listed { repositories } = self.told(listing).await?;
            let is_last = repositories.len() < PAGE;
            all.extend(repositories);
            if is_last {
                break;
            }
        }
        Ok(all)
    }

    /// A token to ask about `repository` with, good for an hour and for
    /// nothing else, if `app` was given to read it.
    ///
    /// # Errors
    ///
    /// [`Refused`].
    pub async fn token(
        &self,
        app: &Application,
        repository: &Repository,
    ) -> Result<Option<String>, Refused> {
        if repository.service() != Service::GitHub {
            return Ok(None);
        }
        let (owner, name) = repository.path().split_once('/').ok_or(Refused::Unknown)?;
        let url = format!("{}/repos/{owner}/{name}/installation", self.api);
        let asked = self.answer(Question::get(url).by(app.proof(SystemTime::now())?));
        let asked = asked.await?;
        if asked.status().as_u16() == 404 {
            return Ok(None);
        }
        let only = json!({ "repositories": [name], "permissions": { "metadata": "read" } });
        let token = self.pass(app, &read(&asked)?, only.to_string()).await?;
        Ok(Some(token))
    }

    /// What has `app` do in `installation` what `only` says.
    async fn pass(
        &self,
        app: &Application,
        installation: &Installation,
        only: String,
    ) -> Result<String, Refused> {
        let id = installation.id;
        let url = format!("{}/app/installations/{id}/access_tokens", self.api);
        let asking = Question::post(url, only).by(app.proof(SystemTime::now())?);
        let Pass { token } = self.told(asking).await?;
        Ok(token)
    }

    async fn answer(&self, question: Question) -> Result<Answer, Refused> {
        Ok(question.asked(self.authorities.clone()).await?)
    }

    async fn told<T: DeserializeOwned>(&self, question: Question) -> Result<T, Refused> {
        read(&self.answer(question).await?)
    }
}

/// What `answer` tells.
fn read<T: DeserializeOwned>(answer: &Answer) -> Result<T, Refused> {
    match answer.status().as_u16() {
        200 | 201 => serde_json::from_slice(answer.body()).map_err(|_| Refused::Illegible),
        401 | 404 => Err(Refused::Unknown),
        other => Err(Refused::Status(other)),
    }
}

#[cfg(test)]
mod tests;
