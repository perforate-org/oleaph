//! What a job is answered.

use std::fmt::Display;

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::header::{CACHE_CONTROL, CONTENT_TYPE, HeaderValue};
use hyper::{Response, StatusCode};
use oleaph_jobs::Right;
use oleaph_makings::Makings;
use oleaph_meta::{Installing, Published, Standing};
use oleaph_storage::{Edition, Editions, Lacked};
use serde_json::{Value, json};

use crate::ledger::{Came, Unpublished};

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
    /// A file.
    File(Vec<u8>),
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

    /// The token was good once.
    pub(crate) fn expired() -> Self {
        Self::why(StatusCode::UNAUTHORIZED, "the token holds no more")
    }

    /// `value`, that it asked for.
    pub(crate) const fn good(value: Value) -> Self {
        Self::told(StatusCode::OK, value)
    }

    /// The file it asked for, which holds `body`.
    pub(crate) const fn file(body: Vec<u8>) -> Self {
        Self {
            status: StatusCode::OK,
            body: Body::File(body),
        }
    }

    /// The records could not be read or written, or refused.
    pub(crate) fn unasked(error: &Unpublished) -> Self {
        let status = match error {
            Unpublished::Refused(_) => StatusCode::FORBIDDEN,
            Unpublished::Unasked(_) => StatusCode::SERVICE_UNAVAILABLE,
        };
        Self::why(status, error)
    }

    /// The token is not believed, for the reason `why`.
    pub(crate) fn distrusted(why: &dyn Display) -> Self {
        Self::why(StatusCode::UNAUTHORIZED, why)
    }

    /// The live version changed since the job asked how it stands.
    fn overtaken(turn: u64) -> Self {
        let why = format!("the live version has changed since: this is turn {turn}");
        Self::why(StatusCode::CONFLICT, why)
    }

    /// What the job had the `right` to is done.
    fn done(right: Right) -> Self {
        Self::good(json!({"done": right.to_string()}))
    }

    /// The version came without these parts.
    fn lacking(parts: &[Lacked]) -> Self {
        let parts: Vec<String> = parts.iter().map(|it| it.part().hex()).collect();
        Self::told(StatusCode::ACCEPTED, json!({"lacking": parts}))
    }

    /// What a job is to know before it asks.
    pub(crate) fn standing(standing: &Standing) -> Self {
        let enrolment = standing.enrolment();
        let bucket = enrolment.bucket().map(ToString::to_string);
        let app = enrolment.app().as_str();
        let told = json!({"app": app, "turn": standing.turn(), "bucket": bucket});
        Self::told(StatusCode::OK, told)
    }

    /// What a job is to know before it builds the live version again.
    pub(crate) fn live(
        standing: &Standing,
        built: Option<&Makings>,
        kept: Option<&Editions>,
    ) -> Self {
        let kept = kept.into_iter().flat_map(Editions::all);
        let kept: Vec<String> = kept.map(|kept| Edition::of(kept).to_string()).collect();
        Self::good(json!({"turn": standing.turn(), "built": built, "kept": kept}))
    }

    /// What came of what a job had the `right` to.
    pub(crate) fn published(came: &Came, right: Right) -> Self {
        match came {
            Came::Recorded(published) => Self::recorded(published, right),
            Came::Placed => Self::done(right),
            Came::Lacking(parts) => Self::lacking(parts),
            Came::Overtaken(turn) => Self::overtaken(*turn),
        }
    }

    /// What the meta shard's records say of it.
    fn recorded(published: &Published, right: Right) -> Self {
        let came = match published {
            Published::Installing(came) => came,
            Published::Struck => {
                return Self::why(StatusCode::FORBIDDEN, "the publisher was removed");
            }
            Published::Expired => return Self::expired(),
            Published::Overtaken(turn) => return Self::overtaken(*turn),
            Published::Crowded => {
                let why = "the app has as many stand-ins for pull requests as it may: close some";
                return Self::why(StatusCode::CONFLICT, why);
            }
            Published::Occupied => {
                let why = "another app has the name of the pull request's";
                return Self::why(StatusCode::CONFLICT, why);
            }
            _ => return Self::unknown(),
        };
        match came {
            Installing::Installed(_) => Self::done(right),
            Installing::Lacking(parts) => Self::lacking(parts),
            Installing::Unadmitted(_, why) => Self::why(StatusCode::UNPROCESSABLE_ENTITY, why),
            Installing::Unkept(_) => {
                let why = "there is no such app yet: its first version goes live";
                Self::why(StatusCode::CONFLICT, why)
            }
            Installing::Lent(_) => {
                let why = "the app has the name of one for a pull request";
                Self::why(StatusCode::CONFLICT, why)
            }
            Installing::Misfit(_, why) => Self::why(StatusCode::CONFLICT, why),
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
            Body::Told(value) => ("application/json", value.to_string().into_bytes()),
            Body::File(body) => ("application/octet-stream", body),
            Body::Why(why) => ("text/plain; charset=utf-8", why.into_bytes()),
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
