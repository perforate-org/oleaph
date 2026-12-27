//! How a job of GitHub Actions gets its token.

use std::fmt;

use serde::Deserialize;

use crate::Ask;
use crate::claims::told;

/// What GitHub Actions gives a job that may have tokens: where to ask for
/// one, and the secret to ask with.
///
/// GitLab CI needs none of this. There a token is made before its job starts,
/// for the audience that the job before it wrote down.
#[derive(Clone, PartialEq, Eq)]
pub struct Errand {
    url: String,
    secret: String,
}

/// What GitHub answers, of what is read.
#[derive(Deserialize)]
struct Answer {
    value: String,
}

impl fmt::Debug for Errand {
    /// Without the secret, which would end up in the job's log.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Errand")
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

impl Errand {
    /// To ask at `url`, which the job finds in `ACTIONS_ID_TOKEN_REQUEST_URL`,
    /// with `secret`, from `ACTIONS_ID_TOKEN_REQUEST_TOKEN`. None when the
    /// secret would travel in the clear.
    #[must_use]
    pub fn new(url: String, secret: String) -> Option<Self> {
        url.starts_with("https://").then_some(Self { url, secret })
    }

    /// The URL to get for a token to ask `ask` with.
    #[must_use]
    pub fn url(&self, ask: &Ask) -> String {
        let and = if self.url.contains('?') { '&' } else { '?' };
        // Of what an audience is made of, only the colon has a meaning in a
        // URL.
        let audience = ask.audience().replace(':', "%3A");
        format!("{}{and}audience={audience}", self.url)
    }

    /// What the `Authorization` header of that request says.
    #[must_use]
    pub fn authorization(&self) -> String {
        format!("Bearer {}", self.secret)
    }

    /// The token in GitHub's answer, unless it is none.
    #[must_use]
    pub fn token(answer: &[u8]) -> Option<String> {
        told(answer).map(|answer: Answer| answer.value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Contents, PublisherId, Right};

    fn ask() -> Ask {
        let contents = Contents::new([3; 32], [4; 32]);
        Ask::new(PublisherId::new([1; 16]), Right::Live, contents, 7)
    }

    fn errand(url: &str) -> Option<Errand> {
        Errand::new(url.to_owned(), "hush".to_owned())
    }

    #[test]
    fn a_job_asks_for_a_token_of_what_it_asks() {
        let audience = "audience=oleaph%3AUMRaJztUx8sUR1XeRbNST63xnN_xRm4uo5q8BLMh8R4";
        for (url, asked) in [
            ("https://run.example/token?api-version=2.0", '&'),
            ("https://run.example/token", '?'),
        ] {
            let errand = errand(url).unwrap();
            assert_eq!(errand.url(&ask()), format!("{url}{asked}{audience}"));
            assert_eq!(errand.authorization(), "Bearer hush");
        }
    }

    #[test]
    fn a_secret_is_neither_shown_nor_sent_in_the_clear() {
        assert_eq!(errand("http://run.example/token"), None);
        let shown = format!("{:?}", errand("https://run.example/token").unwrap());
        assert!(shown.contains("run.example"), "{shown}");
        assert!(!shown.contains("hush"), "{shown}");
    }

    #[test]
    fn an_answer_holds_a_token_or_none() {
        let token = |answer: &str| Errand::token(answer.as_bytes());
        assert_eq!(
            token(r#"{"count":3,"value":"a.b.c"}"#).as_deref(),
            Some("a.b.c")
        );
        assert_eq!(token(r#"{"message":"no"}"#), None);
        assert_eq!(token("a.b.c"), None);
    }
}
