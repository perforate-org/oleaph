//! What a request is answered.

use std::collections::BTreeMap;

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::header::{CONTENT_TYPE, HeaderValue, WWW_AUTHENTICATE};
use hyper::{Response, StatusCode};
use oleaph_index::Facet;
use serde::Serialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};

use crate::access::Barred;
use crate::asked::Unasked;
use crate::document::{Document, Id};
use crate::grant::Grant;
use crate::key::{Key, KeyId};
use crate::name::IndexName;
use crate::shelf::{Found, Kept, Sourced, Unserved};
use crate::showing::{Showing, Shown};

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
struct Results<'a> {
    hits: Vec<Matched<'a>>,
    total: u64,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    facets: BTreeMap<&'a str, Counts<'a>>,
}

/// The values of a field as a search's answer shows them.
#[derive(Serialize)]
struct Counts<'a> {
    values: Vec<Count<'a>>,
    distinct: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    min: Option<&'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max: Option<&'a Value>,
}

/// How many documents have a value.
#[derive(Serialize)]
struct Count<'a> {
    value: &'a Value,
    count: u64,
}

impl<'a> From<&'a Facet> for Counts<'a> {
    fn from(facet: &'a Facet) -> Self {
        let values = facet.values().iter();
        Self {
            values: values
                .map(|&(ref value, count)| Count { value, count })
                .collect(),
            distinct: facet.distinct(),
            min: facet.numbers().map(|(least, _)| least),
            max: facet.numbers().map(|(_, greatest)| greatest),
        }
    }
}

/// A hit as a search's answer shows it.
#[derive(Serialize)]
struct Matched<'a> {
    id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    score: Option<f64>,
    text: &'a str,
    document: &'a RawValue,
    #[serde(flatten)]
    shown: Shown<'a>,
}

/// What a search found, with what it is to show of it.
#[derive(Debug)]
pub(crate) struct Shone {
    found: Found,
    showing: Option<Showing>,
}

impl Shone {
    pub(crate) const fn new(found: Found, showing: Option<Showing>) -> Self {
        Self { found, showing }
    }

    fn results(&self) -> Results<'_> {
        let showing = self.showing.as_ref();
        let hits = self
            .found
            .hits()
            .iter()
            .map(|hit| Matched {
                id: hit.document().id().as_str(),
                score: hit.score(),
                text: hit.text(),
                document: hit.document().raw(),
                shown: showing
                    .map(|showing| showing.of(hit.document(), self.found.words()))
                    .unwrap_or_default(),
            })
            .collect();
        let facets = self.found.facets().iter();
        Results {
            hits,
            total: self.found.total(),
            facets: facets.map(|facet| (facet.field(), facet.into())).collect(),
        }
    }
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

    pub(crate) fn sources(sources: &[Sourced]) -> Self {
        Self::json(StatusCode::OK, &json!({ "sources": sources }))
    }

    /// The keys `made`, but for what they are.
    pub(crate) fn keys(made: &[Grant]) -> Self {
        let keys: Vec<_> = made.iter().map(Grant::shown).collect();
        Self::json(StatusCode::OK, &json!({ "keys": keys }))
    }

    /// The new `key` of `grant`: the one time it is told.
    pub(crate) fn made(key: &Key, grant: &Grant) -> Self {
        let mut shown = grant.shown();
        if let Value::Object(shown) = &mut shown {
            let _none = shown.insert("key".to_owned(), key.to_string().into());
        }
        Self::json(StatusCode::CREATED, &shown)
    }

    pub(crate) fn no_key(id: &KeyId) -> Self {
        Self::problem(StatusCode::NOT_FOUND, &format!("there is no key {id}"))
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

    /// The answer to a search.
    pub(crate) fn found(found: &Shone) -> Self {
        Self::json(StatusCode::OK, &found.results())
    }

    /// The answer to several searches, in the order of `found`.
    pub(crate) fn each_found(found: &[Shone]) -> Self {
        let results: Vec<_> = found.iter().map(Shone::results).collect();
        Self::json(StatusCode::OK, &BTreeMap::from([("results", results)]))
    }

    pub(crate) fn no_document(index: &IndexName, id: &Id) -> Self {
        let why = format!("{index} has no document {id}");
        Self::problem(StatusCode::NOT_FOUND, &why)
    }

    pub(crate) fn unasked(unasked: &Unasked) -> Self {
        let status = match unasked {
            Unasked::Barred(Barred::Keyless | Barred::Unknown) => StatusCode::UNAUTHORIZED,
            Unasked::Barred(Barred::Elsewhere | Barred::Unallowed | Barred::Filter(_)) => {
                StatusCode::FORBIDDEN
            }
            Unasked::TooLong => StatusCode::PAYLOAD_TOO_LARGE,
            Unasked::Path | Unasked::Barred(Barred::NoKeys) => StatusCode::NOT_FOUND,
            Unasked::Method => StatusCode::METHOD_NOT_ALLOWED,
            Unasked::Name(_)
            | Unasked::Id(_)
            | Unasked::Documents(_)
            | Unasked::Body(_)
            | Unasked::Search(_)
            | Unasked::Searches
            | Unasked::Terms(_) => StatusCode::BAD_REQUEST,
        };
        Self::problem(status, &unasked.to_string())
    }

    pub(crate) fn unserved(unserved: &Unserved) -> Self {
        let status = match unserved {
            Unserved::NoIndex(_) => StatusCode::NOT_FOUND,
            Unserved::Sourced(_) => StatusCode::CONFLICT,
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
        if self.status == StatusCode::UNAUTHORIZED {
            let scheme = HeaderValue::from_static("Bearer");
            let _before = response.headers_mut().insert(WWW_AUTHENTICATE, scheme);
        }
        response
    }
}
