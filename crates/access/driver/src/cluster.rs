//! A cluster joined.

use std::path::PathBuf;

use oleaph_client::{Client, Shards as _};
use oleaph_join::secret::SecretText;
use oleaph_join::{ClusterUrl, Identity, Visit, resolve};
use oleaph_meta::{Assurance, SpaceName};
use oleaph_net::{Wall, Way};
use oleaph_query::Known;

use crate::asker::Names;
use crate::failure::{Code, Failure};
use crate::link::Link;
use crate::near::USUAL;
use crate::space::Space;

/// What a client goes by when a program gives no key.
const KEY: &str = "OLEAPH_KEY";
/// What a client connects to when a program gives no URL.
const URL: &str = "OLEAPH_URL";

/// The key a program gives a client: the text of a secret, or the directory
/// that keeps one, made when there is none. Without either it is the
/// environment's `OLEAPH_KEY`.
#[derive(Debug, Clone, Default)]
pub struct GivenKey {
    text: Option<String>,
    dir: Option<PathBuf>,
}

impl GivenKey {
    /// The one in `text` or in `dir`.
    #[must_use]
    pub const fn new(text: Option<String>, dir: Option<PathBuf>) -> Self {
        Self { text, dir }
    }

    /// The public key that a node lets the client in by.
    ///
    /// # Errors
    ///
    /// When there is no key, or it can be neither read nor made.
    pub fn public(self) -> Result<String, Failure> {
        let key = self.identity(environment)?.key();
        key.map(|key| key.to_string())
            .map_err(|error| Failure::new(Code::Io, &error))
    }

    fn identity(self, environment: impl Fn(&str) -> Option<String>) -> Result<Identity, Failure> {
        let text = match (self.text, self.dir) {
            (Some(_), Some(_)) => {
                return Err(unfit(
                    &"a client has one key: give it, or the directory that keeps it",
                ));
            }
            (None, Some(dir)) => return Ok(Identity::Dir(dir)),
            (text, None) => text.or_else(|| environment(KEY)),
        };
        let text = text.ok_or_else(|| {
            unfit(&format!(
                "the client has no key: give one, or a directory to keep one in, or set {KEY}"
            ))
        })?;
        let text = text.parse().map_err(|error| unfit(&error))?;
        Ok(Identity::Text(text))
    }
}

/// A new key of a client, and the public half that nodes let it in by.
///
/// # Errors
///
/// When the system has no randomness.
pub fn new_key() -> Result<(String, String), Failure> {
    let text = SecretText::draw().map_err(|error| Failure::new(Code::Io, &error))?;
    let text = text.reveal();
    let public = GivenKey::new(Some(text.clone()), None).public()?;
    Ok((text, public))
}

fn environment(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn unfit(why: &impl std::fmt::Display) -> Failure {
    Failure::new(Code::InvalidArgument, why)
}

/// The cluster at `url`, or else at the one of the environment, or nowhere if
/// a client has `charters` to go by.
fn located(
    url: Option<String>,
    charters: &[PathBuf],
    environment: impl Fn(&str) -> Option<String>,
) -> Result<Option<ClusterUrl>, Failure> {
    let url = url.or_else(|| environment(URL));
    if url.is_none() && charters.is_empty() {
        return Err(unfit(&format!(
            "no URL was given: give the `oleaph://<id>@<host>:<port>` that a node says as it starts, or set {URL}"
        )));
    }
    url.map(|url| url.parse().map_err(|error| unfit(&error)))
        .transpose()
}

/// A cluster joined, until it is left: what is under way finishes first.
#[derive(Debug, Clone)]
pub struct Cluster {
    link: Link,
    /// The space meant when none is named.
    usual: SpaceName,
}

impl Cluster {
    /// Joins the cluster at `url` as the client that holds `key`, believing
    /// the charters in the files `charters`. Without a URL it is the
    /// environment's `OLEAPH_URL`. It has room for `cache` bytes of copies of
    /// what the program reads by [`Space::cached`], or for 16 MiB.
    ///
    /// # Errors
    ///
    /// When the URL, the key or a charter does not read, no socket opens, or
    /// no node answers.
    pub async fn join(
        url: Option<String>,
        key: GivenKey,
        charters: Vec<PathBuf>,
        cache: Option<usize>,
    ) -> Result<Self, Failure> {
        let url = located(url, &charters, environment)?;
        let usual = url.as_ref().and_then(ClusterUrl::space).cloned();
        let visit = Visit::new(key.identity(environment)?, url, charters);
        let (endpoint, client) = visit.join_through(Way::Far).await?;
        Ok(Self {
            link: Link::new(
                Some(endpoint),
                (client, Names::own()),
                cache.unwrap_or(USUAL),
            ),
            usual: usual.unwrap_or_else(SpaceName::default_name),
        })
    }

    /// The cluster that `client` reaches from inside one of its nodes, by the
    /// names that are `known`.
    #[must_use]
    pub fn beside(client: Client<Way, Wall>, known: Known) -> Self {
        Self {
            link: Link::new(None, (client, Names::shared(known)), 0),
            usual: SpaceName::default_name(),
        }
    }

    /// The crash fault tolerant space named `name`, for somebody who takes the
    /// word of whoever asks here.
    ///
    /// # Errors
    ///
    /// When the cluster has none, or it is Byzantine fault tolerant: who uses
    /// one checks what its members sign.
    pub async fn trusting(&self, name: &str) -> Result<Space, Failure> {
        let name: SpaceName = name.parse().map_err(|error| unfit(&error))?;
        let joined = self.link.joined()?;
        let id = match joined.client().usable(&name) {
            Some(id) => id,
            None => resolve(joined.client(), &name).await?,
        };
        if joined.client().assurance(id) != Some(Assurance::Cft) {
            let why = "a `bft` space is not used over HTTP, where a node could change what is \
                       asked and answered: connect by an `oleaph://` URL and its charter";
            return Err(unfit(&why));
        }
        Ok(Space::new(self.link.clone(), id, name))
    }

    /// The space named `name`, or else the one that the URL names, or else
    /// `default`.
    ///
    /// # Errors
    ///
    /// When the cluster has none, or no charter given leads to it.
    pub fn space(
        &self,
        name: Option<String>,
    ) -> impl Future<Output = Result<Space, Failure>> + Send + use<> {
        let (link, joined) = (self.link.clone(), self.link.joined());
        let usual = self.usual.clone();
        async move {
            let name = name.map_or(Ok(usual), |name| name.parse());
            let name = name.map_err(|error| unfit(&error))?;
            let id = resolve(joined?.client(), &name).await?;
            Ok(Space::new(link, id, name))
        }
    }

    /// Leaves the cluster once what is under way is done: later calls fail
    /// as `closed`. Whether it was joined until now.
    #[expect(clippy::must_use_candidate, reason = "leaving is what it is for")]
    pub fn leave(&self) -> bool {
        self.link.cut()
    }
}

#[cfg(test)]
mod tests {
    use oleaph_join::Identity;

    use super::{GivenKey, located, new_key};

    fn nothing(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn a_client_goes_by_the_key_it_is_given_or_the_environment_s() {
        let (given, public) = new_key().unwrap();
        let (other, _) = new_key().unwrap();
        let set = |name: &str| (name == "OLEAPH_KEY").then(|| other.clone());
        let text = |key: GivenKey| {
            let Identity::Text(text) = key.identity(set).unwrap() else {
                return None;
            };
            Some(text.reveal())
        };
        assert_eq!(
            text(GivenKey::new(Some(given.clone()), None)),
            Some(given.clone())
        );
        assert_eq!(text(GivenKey::default()), Some(other.clone()));
        assert_eq!(
            text(GivenKey::new(None, Some("dir".into()))),
            None,
            "a file"
        );
        assert_eq!(
            GivenKey::new(Some(given.clone()), None).public(),
            Ok(public)
        );

        let said = |key: GivenKey| key.identity(nothing).unwrap_err().message().to_owned();
        assert!(said(GivenKey::default()).contains("or set OLEAPH_KEY"));
        assert!(said(GivenKey::new(Some(given), Some("dir".into()))).contains("one key"));
        let wrong = said(GivenKey::new(Some("secret".to_owned()), None));
        assert!(wrong.contains("`oleaph_sk_` and 64 hex digits"), "{wrong}");
    }

    #[test]
    fn a_client_goes_to_the_url_it_is_given_or_the_environment_s() {
        let given = "oleaph://2vxsx-fae@db:7000/games";
        let other = "oleaph://2vxsx-fae@other:7000";
        let set = |name: &str| (name == "OLEAPH_URL").then(|| other.to_owned());
        let at = |url: Option<&str>| {
            let url = located(url.map(str::to_owned), &[], set).unwrap();
            url.unwrap().to_string()
        };
        assert_eq!(at(Some(given)), given);
        assert_eq!(at(None), other);
        assert_eq!(located(None, &["charter".into()], nothing), Ok(None));
        let unsaid = located(None, &[], nothing).unwrap_err();
        assert!(unsaid.message().contains("or set OLEAPH_URL"), "{unsaid:?}");
        let said = located(Some("db:7000".to_owned()), &[], nothing).unwrap_err();
        assert!(
            said.message().contains("`oleaph://<id>@<host>:<port>`"),
            "{said:?}"
        );
    }
}
