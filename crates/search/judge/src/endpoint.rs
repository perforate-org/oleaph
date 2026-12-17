//! Asking a decision model behind llama.cpp's `POST /v1/systemone`: a
//! state, and typed questions about it that the model answers with
//! probabilities, never with text.
//!
//! ```json
//! {"model": "..", "state": "..", "questions": {"c1": {"type": "noul", "instructions": ".."},
//!                                              "best": {"type": "choice", "instructions": "..",
//!                                                       "criteria": {"1": null, "2": null}}}}
//! {"answers": {"c1": {"noul": 0.83}, "best": {"probabilities": {"1": 0.7, "2": 0.3}}}}
//! ```
//!
//! What the model answers is untrusted: an answer that is missing, or a
//! probability outside `[0, 1]`, fails the request.

use std::net::SocketAddr;
use std::time::Duration;

use http_body_util::{BodyExt as _, Full, Limited};
use hyper::body::Bytes;
use hyper::header::{CONTENT_TYPE, HOST};
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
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
    Malformed(&'static str),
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

    /// The probability that each of `asked` holds of `state`, one
    /// question each, all read in one context.
    ///
    /// # Errors
    ///
    /// As [`Misjudged`] says.
    pub(crate) async fn noul(&self, state: &str, asked: &[String]) -> Result<Vec<f64>, Misjudged> {
        let questions = ordered(asked.iter().enumerate().map(|(place, instructions)| {
            (
                id(place),
                json!({ "type": "noul", "instructions": instructions }).to_string(),
            )
        }));
        let answers = self.ask(state, &questions).await?;
        (0..asked.len())
            .map(|place| {
                answers
                    .get(id(place))
                    .and_then(|answer| answer.get("noul"))
                    .and_then(probability)
                    .ok_or(Misjudged::Malformed("a probability is missing"))
            })
            .collect()
    }

    /// How likely each of `count` options, keyed `1` to `count`, is the
    /// one `instructions` asks for, given `state`.
    ///
    /// # Errors
    ///
    /// As [`Misjudged`] says.
    pub(crate) async fn choice(
        &self,
        state: &str,
        instructions: &str,
        count: usize,
    ) -> Result<Vec<f64>, Misjudged> {
        let criteria = ordered((1..=count).map(|key| (key.to_string(), "null".to_owned())));
        let question = format!(
            r#"{{"type":"choice","instructions":{},"criteria":{criteria}}}"#,
            Value::from(instructions)
        );
        let answers = self
            .ask(state, &ordered([("best".to_owned(), question)]))
            .await?;
        let probabilities = answers
            .get("best")
            .and_then(|best| best.get("probabilities"))
            .ok_or(Misjudged::Malformed("the choice is missing"))?;
        (1..=count)
            .map(|key| {
                probabilities
                    .get(key.to_string())
                    .and_then(probability)
                    .ok_or(Misjudged::Malformed("an option's probability is missing"))
            })
            .collect()
    }

    /// The answers to `questions`, a JSON object, about `state`.
    async fn ask(&self, state: &str, questions: &str) -> Result<Value, Misjudged> {
        let body = format!(
            r#"{{"model":{},"state":{},"questions":{questions}}}"#,
            Value::from(self.model.as_str()),
            Value::from(state)
        );
        let answered = tokio::time::timeout(self.patience, self.post(body))
            .await
            .map_err(|_| Misjudged::TimedOut)??;
        let mut answered: Value = serde_json::from_slice(&answered)
            .map_err(|_| Misjudged::Malformed("the answer is not JSON"))?;
        answered
            .get_mut("answers")
            .map(Value::take)
            .ok_or(Misjudged::Malformed("no answers"))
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
        let request = Request::builder()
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
            .map_err(|_| Misjudged::Malformed("the answer is too long or cut off"))
    }
}

/// A JSON object of `members`, each a name and its value as JSON, in
/// their order. The model reads a request's questions, and a choice's
/// options, in the order written, and its probabilities move with that
/// order, so they go as glev writes them (`c1`, `c2`, …, `c10`), not
/// sorted as `serde_json`'s map would (`c1`, `c10`, `c11`, …, `c2`).
fn ordered(members: impl IntoIterator<Item = (String, String)>) -> String {
    let members: Vec<String> = members
        .into_iter()
        .map(|(name, value)| format!("{}:{value}", Value::from(name)))
        .collect();
    format!("{{{}}}", members.join(","))
}

/// The id of the question at `place`: `c1` for the first.
fn id(place: usize) -> String {
    format!("c{}", place.saturating_add(1))
}

/// `value` as a probability, if it is one.
fn probability(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .filter(|probability| (0.0..=1.0).contains(probability))
}
