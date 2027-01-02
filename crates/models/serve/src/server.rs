//! Answers requests over HTTP.

use std::{convert::Infallible, sync::Arc};

use data_encoding::HEXLOWER;
use http_body_util::{BodyExt as _, Full, combinators::UnsyncBoxBody};
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Body, Bytes},
    header::{AUTHORIZATION, CACHE_CONTROL, CONTENT_TYPE, HeaderName, HeaderValue},
    http::request::Parts,
};
use oleaph_canon::Digest;
use oleaph_edge::{Arriving, Asker, Entrance};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tokio::net::TcpListener;

use crate::{
    chat::{Chat, Delivery},
    desk::Desk,
    fault::Fault,
    origin::Origin,
    talk::Talk,
    telling::{Events, Head, Telling, Usage},
};

/// The most bytes that a request may have.
const MOST: usize = 16 << 20;

type Told = Response<UnsyncBoxBody<Bytes, Infallible>>;

/// What a client has to show.
#[derive(Clone)]
pub struct Key(Digest);

/// Nothing of it.
impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key(..)")
    }
}

impl Key {
    /// `text`, as a client sends it: `Authorization: Bearer <text>`.
    #[must_use]
    pub fn new(text: &str) -> Self {
        Self(Self::hash(text.as_bytes()))
    }

    /// Hashes are compared, so that how long it takes tells nothing of a key.
    fn hash(text: &[u8]) -> Digest {
        Sha256::digest(text).into()
    }

    fn is_shown_by(&self, parts: &Parts) -> bool {
        let shown = parts.headers.get(AUTHORIZATION);
        let shown = shown.and_then(|shown| shown.as_bytes().strip_prefix(b"Bearer "));
        shown.is_some_and(|shown| Self::hash(shown) == self.0)
    }
}

/// A model that clients can ask.
#[derive(Debug)]
pub struct Server {
    name: Arc<str>,
    talk: Arc<Talk>,
    desk: Desk,
    print: Arc<str>,
    key: Option<Key>,
}

/// How a client takes an answer, and what computes it, is told by 16 digits.
const PRINT: usize = 8;

impl Server {
    /// Of the model `name`, whose numbers have the digest `numbers`: it is
    /// talked with as `talk` says, and `desk` takes requests for it.
    #[must_use]
    pub fn new(name: &str, numbers: Digest, talk: Talk, desk: Desk) -> Self {
        let context = u64::try_from(desk.context()).unwrap_or(u64::MAX);
        let whole = Sha256::new_with_prefix(numbers)
            .chain_update(talk.digest())
            .chain_update(context.to_le_bytes());
        let whole: Digest = whole.finalize().into();
        let (print, _) = whole
            .split_first_chunk::<PRINT>()
            .unwrap_or((&[0; PRINT], &[]));
        Self {
            name: name.into(),
            print: format!("canon-1-{}", HEXLOWER.encode(print)).into(),
            talk: Arc::new(talk),
            desk,
            key: None,
        }
    }

    /// For clients that show `key` alone.
    #[must_use]
    pub fn with_key(self, key: Key) -> Self {
        Self {
            key: Some(key),
            ..self
        }
    }

    /// Answers whoever comes in by `listener`, for good.
    pub async fn serve(self, listener: TcpListener) -> Infallible {
        let server = Arc::new(self);
        let each = move |request| {
            let server = Arc::clone(&server);
            async move { Ok(server.answer(request).await) }
        };
        Entrance::plain(listener).each(each).await
    }

    async fn answer(&self, request: Request<Arriving>) -> Told {
        let (parts, body) = request.into_parts();
        let told = self.told(&parts, body).await;
        told.unwrap_or_else(|fault| json_of(fault.status(), &fault.told()))
    }

    async fn told(&self, parts: &Parts, body: Arriving) -> Result<Told, Fault> {
        let none = |why: String| Fault::new(StatusCode::NOT_FOUND, why);
        let path = parts.uri.path();
        if (&parts.method, path) == (&Method::GET, "/health") {
            return Ok(json_of(StatusCode::OK, &json!({ "status": "ok" })));
        }
        if self.key.as_ref().is_some_and(|key| !key.is_shown_by(parts)) {
            Asker::of(&parts.extensions).failed();
            let why = "the request shows no key of this server".to_owned();
            return Err(Fault::new(StatusCode::UNAUTHORIZED, why));
        }
        match (&parts.method, path) {
            (&Method::GET, "/v1/models") => {
                let list = json!({ "object": "list", "data": [self.model()] });
                Ok(json_of(StatusCode::OK, &list))
            }
            (&Method::POST, "/v1/chat/completions") => {
                let read = body.whole(MOST).await;
                let (whole, _load) =
                    read.map_err(|unread| Fault::new(unread.status(), unread.to_string()))?;
                self.chat(Origin::of(parts)?, &whole).await
            }
            _ => Err(none(format!("there is no {} {path} here", parts.method))),
        }
    }

    fn model(&self) -> Value {
        json!({ "id": &*self.name, "object": "model", "created": 0, "owned_by": "oleaph" })
    }

    async fn chat(&self, said: Option<Origin>, body: &[u8]) -> Result<Told, Fault> {
        let chat: Chat =
            serde_json::from_slice(body).map_err(|why| Fault::wrong(why.to_string()))?;
        if chat.model() != &*self.name {
            let why = format!(
                "this server has the model {}, not {}",
                self.name,
                chat.model()
            );
            return Err(Fault::new(StatusCode::NOT_FOUND, why));
        }
        let delivery = chat.delivery();
        let usage = if chat.tells_usage() {
            Usage::Told
        } else {
            Usage::Not
        };
        let origin = said.map_or_else(Origin::now, Ok)?;
        let head = Head::new(origin, Arc::clone(&self.name), Arc::clone(&self.print));
        let question = chat.question(&self.talk, origin.seed())?;
        let telling = question.put(&self.desk, head)?;
        told(telling, (delivery, usage), said).await
    }
}

/// What `telling` tells, sent as `delivery` says, a stream with its `usage`. Who
/// `said` what it is made of is told all at once, with what was computed.
async fn told(
    telling: Telling,
    (delivery, usage): (Delivery, Usage),
    said: Option<Origin>,
) -> Result<Told, Fault> {
    match (delivery, said) {
        (Delivery::Whole, None) => Ok(json_of(StatusCode::OK, &telling.whole().await?.0)),
        (Delivery::Whole, Some(_)) => {
            let (whole, memory) = telling.whole().await?;
            Ok(worked(json_of(StatusCode::OK, &whole), memory))
        }
        (Delivery::Streamed, None) => Ok(events(Events::new(telling, usage))),
        (Delivery::Streamed, Some(_)) => {
            let (whole, memory) = Events::new(telling, usage).whole().await?;
            Ok(worked(events(Full::new(whole)), memory))
        }
    }
}

/// The header that gives the digest of all that the model computed for an
/// answer, in 64 digits, to who sent [`ASKED`](crate::origin::ASKED): who made
/// the answer up, or had it from another, does not know it.
const WORKED: HeaderName = HeaderName::from_static("oleaph-worked");

fn worked(mut told: Told, memory: Digest) -> Told {
    // Digits are fit for a header.
    if let Ok(digits) = HeaderValue::from_str(&HEXLOWER.encode(&memory)) {
        let _none = told.headers_mut().insert(WORKED, digits);
    }
    told
}

fn events(body: impl Body<Data = Bytes, Error = Infallible> + Send + 'static) -> Told {
    let mut told = Response::new(body.boxed_unsync());
    let headers = told.headers_mut();
    let events = HeaderValue::from_static("text/event-stream");
    let _none = headers.insert(CONTENT_TYPE, events);
    let _fresh = headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    told
}

fn json_of(status: StatusCode, value: &Value) -> Told {
    let mut told = Response::new(Full::new(Bytes::from(value.to_string())).boxed_unsync());
    *told.status_mut() = status;
    let json = HeaderValue::from_static("application/json");
    let _none = told.headers_mut().insert(CONTENT_TYPE, json);
    told
}
