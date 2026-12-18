//! Asking a decision model behind llama.cpp's `POST /v1/systemone`: a
//! state, and typed questions about it that the model answers with
//! probabilities, never with text. The bodies are glev's
//! ([`glev_judge::systemone`]).
//!
//! What the model answers is untrusted: an answer that is missing, or a
//! probability outside `[0, 1]`, fails the request.

use std::net::SocketAddr;
use std::time::Duration;

use glev_decide::{DecideError, ModelVersion, Request, Response};
use glev_judge::systemone;
use http_body_util::{BodyExt as _, Full, Limited};
use hyper::body::Bytes;
use hyper::header::{CONTENT_TYPE, HOST};
use hyper::{Method, StatusCode};
use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;

/// The most bytes of an answer read: the answers to a request's questions
/// are a few bytes each.
const MOST_ANSWER: usize = 1 << 20;

/// Why the judge gave no usable answer.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Misjudged {
    /// It could not be reached, or its connection failed.
    #[error("the judge could not be reached: {0}")]
    Unreached(String),
    /// It did not answer in time.
    #[error("the judge did not answer in time")]
    TimedOut,
    /// It answered with an error status.
    #[error("the judge answered {0}")]
    Refused(StatusCode),
    /// It is still loading its model, or starting again after it stopped.
    #[error("the judge is not ready")]
    Loading,
    /// Its answer was not what was asked for.
    #[error("the judge's answer is malformed: {0}")]
    Malformed(DecideError),
    /// What was to be asked could not be: a question the endpoint does not
    /// take.
    #[error("the judge could not be asked: {0}")]
    Unasked(String),
}

impl Misjudged {
    /// `error`, which kept a request from being asked.
    pub(crate) fn unasked(error: impl std::fmt::Display) -> Self {
        Self::Unasked(error.to_string())
    }
}

/// A decision model served at a local address.
#[derive(Debug, Clone)]
pub struct Endpoint {
    addr: SocketAddr,
    model: String,
    patience: Duration,
}

impl Endpoint {
    /// The model `model` served at `addr`, waited for up to `patience` for
    /// each answer.
    #[must_use]
    pub const fn new(addr: SocketAddr, model: String, patience: Duration) -> Self {
        Self {
            addr,
            model,
            patience,
        }
    }

    /// The model's answer to `request`, checked against its questions.
    ///
    /// # Errors
    ///
    /// As [`Misjudged`] says.
    pub(crate) async fn decide(&self, request: &Request<String>) -> Result<Response, Misjudged> {
        let body = systemone::body(&self.model, request).map_err(Misjudged::unasked)?;
        let answered = tokio::time::timeout(self.patience, self.post(body))
            .await
            .map_err(|_| Misjudged::TimedOut)??;
        // The model is served by its digest, which names its version.
        systemone::answer(
            ModelVersion::new(self.model.as_str(), 0),
            request,
            &answered,
        )
        .map_err(Misjudged::Malformed)
    }

    /// Whether the server answers its health check: it does once its
    /// model is loaded.
    pub(crate) async fn healthy(&self) -> bool {
        self.exchange(Method::GET, "/health", Bytes::new())
            .await
            .is_ok()
    }

    /// Posts `body` to the endpoint: the body of its answer.
    async fn post(&self, body: String) -> Result<Bytes, Misjudged> {
        self.exchange(Method::POST, "/v1/systemone", Bytes::from(body))
            .await
    }

    /// Sends `body` to `path` by `method`: the body of the answer.
    async fn exchange(
        &self,
        method: Method,
        path: &'static str,
        body: Bytes,
    ) -> Result<Bytes, Misjudged> {
        let unreached = |error: &dyn std::fmt::Display| Misjudged::Unreached(error.to_string());
        let stream = TcpStream::connect(self.addr)
            .await
            .map_err(|error| unreached(&error))?;
        let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .map_err(|error| unreached(&error))?;
        let _driven = tokio::spawn(connection);
        let request = hyper::Request::builder()
            .method(method)
            .uri(path)
            .header(HOST, self.addr.to_string())
            .header(CONTENT_TYPE, "application/json")
            .body(Full::new(body))
            .map_err(|error| unreached(&error))?;
        let response = sender
            .send_request(request)
            .await
            .map_err(|error| unreached(&error))?;
        let status = response.status();
        if !status.is_success() {
            return Err(Misjudged::Refused(status));
        }
        Limited::new(response.into_body(), MOST_ANSWER)
            .collect()
            .await
            .map(http_body_util::Collected::to_bytes)
            .map_err(|_| {
                Misjudged::Malformed(DecideError::InvalidAnswer(
                    "the answer is too long or cut off".to_owned(),
                ))
            })
    }
}
