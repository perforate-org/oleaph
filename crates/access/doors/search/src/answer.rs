//! What a request is answered.

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::header::{CONTENT_TYPE, HeaderValue};
use hyper::{Response, StatusCode};
use serde::Serialize;
use serde_json::json;
use serde_json::value::RawValue;

use crate::asked::Unasked;
use crate::document::{Document, Id};
use crate::name::IndexName;
use crate::shelf::{Hit, Kept, Unserved};

/// What a request is answered.
#[derive(Debug)]
pub(crate) struct Answer {
    status: StatusCode,
    body: Body,
}

/// What an answer's body holds.
#[derive(Debug)]
enum Body {
    /// Nothing.
    Empty,
    /// JSON.
    Json(Vec<u8>),
    /// Why the request has no other answer (RFC 9457).
    Problem(Vec<u8>),
}

/// The body of the answer to a search.
#[derive(Serialize)]
struct Found<'a> {
    hits: Vec<Shown<'a>>,
}

/// A hit as a search's answer shows it.
#[derive(Serialize)]
struct Shown<'a> {
    id: &'a str,
    score: f64,
    text: &'a str,
    document: &'a RawValue,
}

impl Kept {
    /// The status that says so, where `done` says that all is done.
    const fn status(self, done: StatusCode) -> StatusCode {
        match self {
            Self::Searchable => done,
            Self::Stored => StatusCode::ACCEPTED,
        }
    }
}

impl Answer {
    pub(crate) fn healthy() -> Self {
        Self::json(StatusCode::OK, &json!({ "status": "ok" }))
    }

    pub(crate) fn names(names: &[IndexName]) -> Self {
        let names: Vec<_> = names
            .iter()
            .map(|name| json!({ "name": name.as_str() }))
            .collect();
        Self::json(StatusCode::OK, &json!({ "indexes": names }))
    }

    /// The answer to what put `count` documents.
    pub(crate) fn stored(count: usize, kept: Kept) -> Self {
        Self::json(kept.status(StatusCode::OK), &json!({ "stored": count }))
    }

    pub(crate) const fn removed(kept: Kept) -> Self {
        Self {
            status: kept.status(StatusCode::NO_CONTENT),
            body: Body::Empty,
        }
    }

    pub(crate) const fn nothing() -> Self {
        Self::removed(Kept::Searchable)
    }

    pub(crate) fn document(document: &Document) -> Self {
        Self::json(StatusCode::OK, document.raw())
    }

    pub(crate) fn found(hits: &[Hit]) -> Self {
        let hits = hits
            .iter()
            .map(|hit| Shown {
                id: hit.document().id().as_str(),
                score: hit.score(),
                text: hit.text(),
                document: hit.document().raw(),
            })
            .collect();
        Self::json(StatusCode::OK, &Found { hits })
    }

    pub(crate) fn no_document(index: &IndexName, id: &Id) -> Self {
        let why = format!("{index} has no document {id}");
        Self::problem(StatusCode::NOT_FOUND, &why)
    }

    pub(crate) fn unasked(unasked: &Unasked) -> Self {
        let status = match unasked {
            Unasked::Elsewhere => StatusCode::FORBIDDEN,
            Unasked::TooLong => StatusCode::PAYLOAD_TOO_LARGE,
            Unasked::Path => StatusCode::NOT_FOUND,
            Unasked::Method => StatusCode::METHOD_NOT_ALLOWED,
            Unasked::Name(_)
            | Unasked::Id(_)
            | Unasked::Documents(_)
            | Unasked::Body(_)
            | Unasked::Limit => StatusCode::BAD_REQUEST,
        };
        Self::problem(status, &unasked.to_string())
    }

    pub(crate) fn unserved(unserved: &Unserved) -> Self {
        let status = match unserved {
            Unserved::NoIndex(_) => StatusCode::NOT_FOUND,
            Unserved::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
            Unserved::Uncertain => StatusCode::GATEWAY_TIMEOUT,
            Unserved::Failed(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Self::problem(status, &unserved.to_string())
    }

    /// The answer of `status` whose body is `value`.
    fn json(status: StatusCode, value: &(impl Serialize + ?Sized)) -> Self {
        match serde_json::to_vec(value) {
            Ok(body) => Self {
                status,
                body: Body::Json(body),
            },
            Err(error) => Self::problem(StatusCode::INTERNAL_SERVER_ERROR, &error.to_string()),
        }
    }

    fn problem(status: StatusCode, why: &str) -> Self {
        let problem = json!({
            "status": status.as_u16(),
            "title": status.canonical_reason().unwrap_or_default(),
            "detail": why,
        });
        Self {
            status,
            body: Body::Problem(problem.to_string().into_bytes()),
        }
    }

    pub(crate) fn into_response(self) -> Response<Full<Bytes>> {
        let (kind, body) = match self.body {
            Body::Empty => (None, Vec::new()),
            Body::Json(body) => (Some("application/json"), body),
            Body::Problem(body) => (Some("application/problem+json"), body),
        };
        let mut response = Response::new(Full::new(Bytes::from(body)));
        *response.status_mut() = self.status;
        if let Some(kind) = kind {
            let kind = HeaderValue::from_static(kind);
            let _before = response.headers_mut().insert(CONTENT_TYPE, kind);
        }
        response
    }
}
