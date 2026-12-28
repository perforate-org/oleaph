//! What a job is answered.

use std::fmt::{Display, Write as _};

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::header::{CACHE_CONTROL, CONTENT_TYPE, HeaderValue};
use hyper::{Response, StatusCode};
use oleaph_meta::{Installing, MetaError, Published, Standing};
use oleaph_storage::{Debut, Digest};
use serde_json::{Value, json};

/// What a job is answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Answer {
    status: StatusCode,
    body: Body,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Body {
    /// What it asked for.
    Told(Value),
    /// Why it does not get that, for a person to read.
    Why(String),
}

impl Answer {
    /// `status`, for the reason `why`.
    pub(crate) fn why(status: StatusCode, why: impl Display) -> Self {
        Self {
            status,
            body: Body::Why(why.to_string()),
        }
    }

    const fn told(status: StatusCode, value: Value) -> Self {
        Self {
            status,
            body: Body::Told(value),
        }
    }

    /// There is nothing by the path.
    pub(crate) fn elsewhere() -> Self {
        let why = "the space has no such publisher, or its shards install its apps themselves";
        Self::why(StatusCode::NOT_FOUND, why)
    }

    /// The records could not be read or written.
    pub(crate) fn unasked(error: &MetaError) -> Self {
        Self::why(StatusCode::SERVICE_UNAVAILABLE, error)
    }

    /// What a job is to know before it asks.
    pub(crate) fn standing(standing: &Standing) -> Self {
        let app = standing.enrolment().app().as_str();
        Self::told(StatusCode::OK, json!({"app": app, "turn": standing.turn()}))
    }

    /// What came of a version that was to come as `debut` says.
    pub(crate) fn published(published: &Published, debut: Debut) -> Self {
        let came = match published {
            Published::Installing(came) => came,
            Published::Struck => {
                return Self::why(StatusCode::FORBIDDEN, "the publisher was removed");
            }
            Published::Expired => {
                return Self::why(StatusCode::UNAUTHORIZED, "the token holds no more");
            }
            Published::Overtaken(turn) => {
                let why = format!("the live version has changed since: this is turn {turn}");
                return Self::why(StatusCode::CONFLICT, why);
            }
            _ => return Self::unknown(),
        };
        match came {
            Installing::Installed(_) => {
                let placed = match debut {
                    Debut::Live => "live",
                    Debut::Trial => "candidate",
                };
                Self::told(StatusCode::OK, json!({"placed": placed}))
            }
            Installing::Lacking(parts) => {
                let parts: Vec<String> =
                    parts.iter().map(|lacked| spelled(lacked.part())).collect();
                Self::told(StatusCode::ACCEPTED, json!({"lacking": parts}))
            }
            Installing::Unadmitted(_, why) => Self::why(StatusCode::UNPROCESSABLE_ENTITY, why),
            Installing::Unkept(_) => {
                let why = "there is no such app yet: its first version goes live";
                Self::why(StatusCode::CONFLICT, why)
            }
            Installing::Unknown(_) | Installing::Uninstalled(_) => Self::elsewhere(),
            Installing::Uncontrolled(_) | Installing::Reserved(_) | _ => Self::unknown(),
        }
    }

    fn unknown() -> Self {
        let why = "the meta shard answered something else";
        Self::why(StatusCode::SERVICE_UNAVAILABLE, why)
    }

    pub(crate) fn into_response(self) -> Response<Full<Bytes>> {
        let (kind, body) = match self.body {
            Body::Told(value) => ("application/json", value.to_string()),
            Body::Why(why) => ("text/plain; charset=utf-8", why),
        };
        let mut response = Response::new(Full::new(Bytes::from(body)));
        *response.status_mut() = self.status;
        for (name, value) in [(CONTENT_TYPE, kind), (CACHE_CONTROL, "no-store")] {
            let _none = response
                .headers_mut()
                .insert(name, HeaderValue::from_static(value));
        }
        response
    }
}

/// The digest of a part in hexadecimal digits.
fn spelled(digest: Digest) -> String {
    let mut text = String::new();
    for byte in digest.bytes() {
        // Writing to a string does not fail.
        let _written = write!(text, "{byte:02x}");
    }
    text
}
