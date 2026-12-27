//! Who signs a job's token.

use serde::Deserialize;

use crate::claims::told;

/// A kind of CI service: which claims its tokens make.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Service {
    /// GitHub Actions, of github.com or of an enterprise's own.
    GitHub,
    /// GitLab CI, of gitlab.com or of one's own.
    GitLab,
}

/// A CI service that signs tokens, by the URL it calls itself in them.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Issuer {
    /// `https://`, a host, and a path if it has one, without a `/` at its end.
    url: String,
    /// What claims it makes.
    service: Service,
}

/// The URL is none that an issuer can have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("an issuer is an https:// URL of a host in lowercase, without a query or a / at its end")]
#[non_exhaustive]
pub struct InvalidIssuer;

/// The configuration does not say where the issuer's keys are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum InvalidConfiguration {
    /// It does not read as one.
    #[error("not the configuration of an issuer")]
    NoConfiguration,
    /// It is another issuer's.
    #[error("the configuration of another issuer")]
    OtherIssuer,
    /// It lists the keys at another host, or at no `https://` URL.
    #[error("a configuration whose keys are not at the issuer's own host")]
    Elsewhere,
}

/// What an issuer's configuration says, of what is read.
#[derive(Deserialize)]
struct Configuration {
    issuer: String,
    jwks_uri: String,
}

/// How long an issuer's URL may be.
const LONGEST: usize = 256;

/// The host and the port of `url`, when it is spelled as an issuer's is.
fn spelled(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://")?;
    let host = rest.split_once('/').map_or(rest, |(host, _path)| host);
    let of_host =
        |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-' | ':');
    let of_path = |c: char| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '-' | '_' | '~');
    let fits = url.len() <= LONGEST
        && host.starts_with(|c: char| c.is_ascii_alphanumeric())
        && host.chars().all(of_host)
        && rest.chars().all(|c| of_host(c) || of_path(c))
        && !rest.ends_with('/')
        && !rest.contains("//")
        && !rest.split('/').any(|part| matches!(part, "." | ".."));
    fits.then_some(host)
}

impl Issuer {
    /// GitHub Actions of github.com.
    #[must_use]
    pub fn github() -> Self {
        Self {
            url: "https://token.actions.githubusercontent.com".to_owned(),
            service: Service::GitHub,
        }
    }

    /// The `service` at `url`.
    ///
    /// # Errors
    ///
    /// When `url` is not `https://`, a host in lowercase, maybe a port and a
    /// path, or ends in a `/`: an issuer must have one spelling.
    pub fn new(url: &str, service: Service) -> Result<Self, InvalidIssuer> {
        spelled(url)
            .map(|_host| Self {
                url: url.to_owned(),
                service,
            })
            .ok_or(InvalidIssuer)
    }

    /// Its URL.
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }

    /// What kind of service it is.
    #[must_use]
    pub const fn service(&self) -> Service {
        self.service
    }

    /// Where it says what its keys' list is at.
    #[must_use]
    pub fn configuration(&self) -> String {
        format!("{}/.well-known/openid-configuration", self.url)
    }

    /// The URL of its keys' list, as the configuration it serves says.
    ///
    /// The list must be at its own host: whoever could write only the
    /// configuration could otherwise have their own keys taken for its.
    ///
    /// # Errors
    ///
    /// When it is no configuration, another issuer's, or names a list
    /// elsewhere.
    pub fn keys_at(&self, configuration: &[u8]) -> Result<String, InvalidConfiguration> {
        let said: Configuration =
            told(configuration).ok_or(InvalidConfiguration::NoConfiguration)?;
        if said.issuer != self.url {
            return Err(InvalidConfiguration::OtherIssuer);
        }
        if spelled(&said.jwks_uri).is_none_or(|host| Some(host) != spelled(&self.url)) {
            return Err(InvalidConfiguration::Elsewhere);
        }
        Ok(said.jwks_uri)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_issuer_has_one_spelling() {
        for good in [
            "https://gitlab.com",
            "https://git.example.com:8443",
            "https://git.example.com/ci/_services/token",
        ] {
            let issuer = Issuer::new(good, Service::GitLab).unwrap();
            assert_eq!((issuer.url(), issuer.service()), (good, Service::GitLab));
        }
        for bad in [
            "http://gitlab.com",
            "https://",
            "https://gitlab.com/",
            "https://GitLab.com",
            "https://gitlab.com/a//b",
            "https://gitlab.com/../b",
            "https://gitlab.com/./b",
            "https://gitlab.com?x",
            "https://me@gitlab.com",
            "https://.com",
            "https:///a",
        ] {
            assert_eq!(
                Issuer::new(bad, Service::GitLab),
                Err(InvalidIssuer),
                "{bad}"
            );
        }
        let long = |of: usize| format!("https://{}", "a".repeat(of - 8));
        assert!(
            Issuer::new(&long(LONGEST), Service::GitLab).is_ok(),
            "the longest"
        );
        assert!(
            Issuer::new(&long(LONGEST + 1), Service::GitLab).is_err(),
            "too long"
        );
    }

    #[test]
    fn github_is_an_issuer_like_any() {
        let github = Issuer::github();
        assert_eq!(
            Issuer::new(github.url(), Service::GitHub).as_ref(),
            Ok(&github)
        );
        assert_eq!(
            github.configuration(),
            "https://token.actions.githubusercontent.com/.well-known/openid-configuration"
        );
    }

    #[test]
    fn an_issuers_keys_are_at_its_own_host() {
        let issuer = Issuer::new("https://git.example.com:8443/ci", Service::GitLab).unwrap();
        let says = |name: &str, keys: &str| {
            format!(r#"{{"issuer":"{name}","jwks_uri":"{keys}","scopes_supported":["api"]}}"#)
        };
        let own = "https://git.example.com:8443/oauth/discovery/keys";
        let good = says(issuer.url(), own);
        assert_eq!(issuer.keys_at(good.as_bytes()).as_deref(), Ok(own));

        for elsewhere in [
            "https://git.example.com/oauth/discovery/keys",
            "https://keys.example.com:8443/oauth/discovery/keys",
            "https://git.example.com:8443@keys.example.com/",
            "http://git.example.com:8443/oauth/discovery/keys",
            "https://git.example.com:8443/keys?of=another",
            "",
        ] {
            assert_eq!(
                issuer.keys_at(says(issuer.url(), elsewhere).as_bytes()),
                Err(InvalidConfiguration::Elsewhere),
                "{elsewhere}"
            );
        }
        assert_eq!(
            issuer.keys_at(says("https://git.example.com:8443", own).as_bytes()),
            Err(InvalidConfiguration::OtherIssuer)
        );
        let twice = good.replacen('{', &format!(r#"{{"jwks_uri":"{own}","#), 1);
        for none in ["", "[]", "{}", &twice] {
            assert_eq!(
                issuer.keys_at(none.as_bytes()),
                Err(InvalidConfiguration::NoConfiguration),
                "{none}"
            );
        }
    }
}
