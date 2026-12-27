//! Who signs a job's token.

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

/// How long an issuer's URL may be.
const LONGEST: usize = 256;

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
        let rest = url.strip_prefix("https://").ok_or(InvalidIssuer)?;
        let host = rest.split('/').next().unwrap_or_default();
        let of_host =
            |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-' | ':');
        let of_path =
            |c: char| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '-' | '_' | '~');
        let fits = url.len() <= LONGEST
            && host.starts_with(|c: char| c.is_ascii_alphanumeric())
            && host.chars().all(of_host)
            && rest.chars().all(|c| of_host(c) || of_path(c))
            && !rest.ends_with('/')
            && !rest.contains("//")
            && !rest.split('/').any(|part| matches!(part, "." | ".."));
        fits.then(|| Self {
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
}
