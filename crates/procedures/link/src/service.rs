//! What a repository's service is asked over HTTPS.

use std::io;

use hyper::body::Bytes;
use hyper::{Method, Request};
use oleaph_fetch::{Answer, Authorities, Fetcher};

/// The most of a service's answer that is read, in bytes: GitHub tells a
/// hundred repositories in most of one MiB.
const MOST: usize = 4 << 20;

/// What a service is asked.
#[derive(Clone)]
pub(crate) struct Question {
    method: Method,
    url: String,
    bearer: Option<String>,
    body: Bytes,
}

impl Question {
    /// What there is at `url`.
    pub(crate) const fn get(url: String) -> Self {
        Self {
            method: Method::GET,
            url,
            bearer: None,
            body: Bytes::new(),
        }
    }

    /// To do at `url` what the JSON `body` says.
    pub(crate) fn post(url: String, body: String) -> Self {
        Self {
            method: Method::POST,
            body: body.into(),
            ..Self::get(url)
        }
    }

    /// The same, asked by the bearer of `token`.
    pub(crate) fn by(mut self, token: String) -> Self {
        self.bearer = Some(token);
        self
    }

    fn request(&self) -> io::Result<Request<Bytes>> {
        let mut request = Request::builder()
            .method(&self.method)
            .uri(&self.url)
            .header("accept", "application/json")
            .header("user-agent", "oleaph");
        if let Some(token) = &self.bearer {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        request.body(self.body.clone()).map_err(io::Error::other)
    }

    /// What the service, which `authorities` vouch for, answers.
    pub(crate) async fn asked(self, authorities: Authorities) -> io::Result<Answer> {
        let asking = move || {
            let fetcher = Fetcher::trusting("oleaph-link", authorities)?.reading(MOST);
            fetcher.ask(|| self.request())
        };
        let asked = tokio::task::spawn_blocking(asking).await;
        asked.map_err(io::Error::other)?
    }
}
