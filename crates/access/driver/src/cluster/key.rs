//! The key that a program gives a client.

use std::path::PathBuf;

use oleaph_join::Identity;
use oleaph_join::secret::SecretText;

use crate::failure::{Code, Failure};

/// What a client goes by when a program gives no key.
const KEY: &str = "OLEAPH_KEY";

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

    /// Who the client is, by what `environment` has for its names.
    pub(super) fn identity(
        self,
        environment: impl Fn(&str) -> Option<String>,
    ) -> Result<Identity, Failure> {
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

/// What the environment has for `name`.
pub(super) fn environment(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// That what a program gave does not do.
pub(super) fn unfit(why: &impl std::fmt::Display) -> Failure {
    Failure::new(Code::InvalidArgument, why)
}

#[cfg(test)]
mod tests {
    use oleaph_join::Identity;

    use super::{GivenKey, new_key};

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
}
