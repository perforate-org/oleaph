//! Whom a request of an app is for: a server on the web, or a model that the
//! nodes reach for their apps.

use std::time::Duration;

/// The host at which apps find the models of their nodes, as the APIs of
/// `OpenAI` and Anthropic have them, over plain HTTP.
///
/// No name server knows one that ends so: a request to it is for the node that
/// sends it.
pub const MODELS: &str = "models.internal";

/// Whom a [`Request`](super::Request) is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Addressee {
    /// A server.
    Web,
    /// A model, at [`MODELS`]. However often one is asked, nothing changes.
    Model,
}

impl Addressee {
    /// How long a request may take before it counts as unanswered. A model
    /// writes some ten words a second or a hundred.
    #[must_use]
    pub const fn patience(self) -> Duration {
        match self {
            Self::Web => Duration::from_secs(10),
            Self::Model => Duration::from_secs(300),
        }
    }
}

/// The path that `url` asks a model for, if it does, with what follows.
pub(super) fn of_model(url: &str) -> Option<&str> {
    let (host, path) = url
        .strip_prefix("http://")?
        .split_at_checked(MODELS.len())?;
    (host == MODELS && path.starts_with('/')).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::Addressee;
    use crate::command::outcall::{Method, Request};

    #[test]
    fn a_request_is_for_a_model_at_the_host_of_models_alone() {
        let post = |url| Request::new(Method::Post, url, 1);
        let asked = post("http://models.internal/v1/chat/completions?a=b");
        assert_eq!(asked.of_model(), Some("/v1/chat/completions?a=b"));
        assert_eq!(asked.addressee(), Addressee::Model);
        assert!(asked.only_reads(), "it changes nothing there");
        for other in [
            "https://models.internal/v1",
            "http://models.internal",
            "http://models.internal:81/v1",
            "http://models.internal.example/v1",
            "http://models.example/v1",
            "http://me@models.internal/v1",
            "http://é",
        ] {
            assert_eq!(post(other).addressee(), Addressee::Web, "{other}");
            assert!(!post(other).only_reads(), "{other}");
        }
        assert!(Request::new(Method::Get, "http://a/", 1).only_reads());
    }

    #[test]
    fn a_model_may_take_longer_than_a_server() {
        assert_eq!(Addressee::Web.patience().as_secs(), 10);
        assert_eq!(Addressee::Model.patience().as_secs(), 300);
    }
}
