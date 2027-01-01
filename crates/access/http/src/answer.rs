//! What a request is answered: the procedure's reply, or why there is
//! none.

use std::time::{Duration, SystemTime};

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::header::{CONTENT_TYPE, HeaderName, HeaderValue, RETRY_AFTER};
use hyper::{Method, Response, StatusCode};
use oleaph_client::{Answered, Error, Hit};
use oleaph_edge::Unread;
use oleaph_logs::RequestId;
use oleaph_query::{Broken, Fault, Unanswered, Unfit};
use oleaph_storage::{
    Abort, Barred, CDN_CACHE_CONTROL, DRAWN_BY, Deadline, Header, Interpreted, KEPT_WHILE,
    Unsettled,
};
use oleaph_web::Unasked;

use crate::Door;
use crate::signed::Forged;

/// The header that tells whoever asked the number of their request, by which
/// what the app logged of it is found.
pub const REQUEST: HeaderName = HeaderName::from_static("oleaph-request");

/// The type of an answer in words.
const WORDS: &str = "text/plain; charset=utf-8";

/// What a call came to, and the number of the request it was made for.
pub(crate) type Called = (Option<RequestId>, Result<Interpreted, Error>);

/// What a request is answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Answer {
    status: StatusCode,
    body: Body,
    /// The number of the request it answers, if an app was called or a query
    /// asked for it.
    request: Option<RequestId>,
}

/// What an answer's body holds.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Body {
    /// What a procedure replied, in the bytes it chose.
    Reply(Vec<u8>),
    /// What a search found or a question was answered with, as JSON.
    Found(serde_json::Value),
    /// Why there is no reply, for a person to read.
    Why(String),
    /// The same, and in how many seconds it is worth asking again.
    Later(String, u64),
    /// What an app's HTTP handler responded: its headers, and its body.
    Visited(Vec<Header>, Bytes),
    /// An object, or what describes it: the headers the server chose, and
    /// the bytes.
    Object(Vec<Header>, Vec<u8>),
}

/// The headers of a handler's response that the server leaves out: those
/// of one connection, which it writes itself.
const HOP_BY_HOP: [&str; 8] = [
    "connection",
    "content-length",
    "keep-alive",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

/// The header by which a handler has the server answer with an object in
/// place of the response's body, as nginx has it: `/_objects/<bucket>/<key>`,
/// percent-encoded.
///
/// The bucket is the app's own, or one no app made. What the request says of
/// ranges and of the copy a browser has goes for the object.
pub const POINTER: &str = "x-accel-redirect";

/// The header by which a handler says, beside [`POINTER`], in which other
/// forms the object may lie, by the names of encodings with commas between.
///
/// `br` is the object in Brotli, at `<key>.br`; and `dcz` (RFC 9842) what
/// changed in it since a file whose SHA-256 is `<hash>` in hexadecimal, at
/// `<key>.<hash>.dcz`. The server answers whoever reads one that is there
/// with that, and tells caches so.
pub const PACKED: &str = "oleaph-packed";

/// The header by which a handler says of a `404` that a version of the app
/// that ran before may have what was asked for: `ask`.
///
/// The server then asks those that the space keeps, the last first, and
/// answers with what the first to respond `200` gives. A page that is open as
/// another version takes its place still finds its scripts so.
pub const EARLIER: &str = "oleaph-earlier";

impl Answer {
    /// The answer to the request of a number, for which a call came to
    /// `called`.
    pub(crate) fn of((request, called): Called) -> Self {
        let answer = match called {
            Ok(Interpreted::Replied(reply)) => Self::reply(StatusCode::OK, reply),
            Ok(Interpreted::Failed(reply)) => Self::reply(StatusCode::UNPROCESSABLE_ENTITY, reply),
            Ok(other) => Self::reply(StatusCode::INTERNAL_SERVER_ERROR, other.into_bytes()),
            Err(error) => Self::unrun(&error),
        };
        answer.numbered(request)
    }

    /// The answer to a request for what the database could not do, for
    /// `error`.
    fn unrun(error: &Error) -> Self {
        if let Error::Refused(Abort::Paused(until)) = error {
            return Self::paused(until.since(Deadline::of(SystemTime::now())));
        }
        Self::why(status(error), error.to_string())
    }

    /// The answer to the request of a number, for which a call of an app's
    /// HTTP handler came to `called`: the response it gave, or why there is
    /// none.
    pub(crate) fn visited((request, called): Called) -> Self {
        Self::handled(called).numbered(request)
    }

    /// The same, to the request of the number `request`, which the app gives
    /// no other.
    pub(crate) fn numbered(self, request: Option<RequestId>) -> Self {
        let body = match self.body {
            Body::Visited(mut headers, body) => {
                headers.retain(|(name, _)| !name.eq_ignore_ascii_case(REQUEST.as_str()));
                Body::Visited(headers, body)
            }
            body @ (Body::Reply(_)
            | Body::Found(_)
            | Body::Why(_)
            | Body::Later(..)
            | Body::Object(..)) => body,
        };
        Self {
            status: self.status,
            body,
            request,
        }
    }

    /// What an app's HTTP handler answered whose call came to `called`.
    fn handled(called: Result<Interpreted, Error>) -> Self {
        match called {
            Ok(Interpreted::Replied(reply)) => {
                let Ok((status, headers, body)) =
                    oleaph_storage::Response::try_from(reply.as_slice())
                        .map(oleaph_storage::Response::into_parts)
                else {
                    return Self::why(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "the handler's response could not be read".to_owned(),
                    );
                };
                StatusCode::from_u16(status).map_or_else(
                    |_| {
                        Self::why(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            format!("the handler responded with status {status}"),
                        )
                    },
                    |status| Self::responded(status, headers, body),
                )
            }
            // The handler trapped, or gave no whole response.
            Ok(Interpreted::Failed(reason)) => {
                Self::reply(StatusCode::INTERNAL_SERVER_ERROR, reason)
            }
            Ok(other) => Self::reply(StatusCode::INTERNAL_SERVER_ERROR, other.into_bytes()),
            Err(error) => Self::unrun(&error),
        }
    }

    /// What an app's handler responded of `status`, with `headers` and
    /// `body`.
    pub(crate) fn responded(
        status: StatusCode,
        headers: Vec<Header>,
        body: impl Into<Bytes>,
    ) -> Self {
        Self {
            status,
            body: Body::Visited(headers, body.into()),
            request: None,
        }
    }

    /// Whether an app's handler says that an earlier version may have what it
    /// did not find ([`EARLIER`]).
    pub(crate) fn defers(&self) -> bool {
        let Body::Visited(headers, _) = &self.body else {
            return false;
        };
        self.status == StatusCode::NOT_FOUND
            && headers
                .iter()
                .any(|(name, value)| name.eq_ignore_ascii_case(EARLIER) && value == b"ask")
    }

    /// Whether an app's handler found what it was asked for.
    pub(crate) fn succeeds(&self) -> bool {
        self.status == StatusCode::OK && matches!(self.body, Body::Visited(..))
    }

    /// The status, headers and body an app's handler responded, the number of
    /// the request among the headers.
    ///
    /// # Errors
    ///
    /// The answer, when it is no handler's.
    pub(crate) fn into_visited(self) -> Result<(StatusCode, Vec<Header>, Bytes), Self> {
        match self.body {
            Body::Visited(mut headers, body) => {
                let number = |request: RequestId| request.to_string().into_bytes();
                headers.extend(
                    self.request
                        .map(|request| (REQUEST.as_str().into(), number(request))),
                );
                Ok((self.status, headers, body))
            }
            body @ (Body::Reply(_)
            | Body::Found(_)
            | Body::Why(_)
            | Body::Later(..)
            | Body::Object(..)) => Err(Self { body, ..self }),
        }
    }

    /// The answer to a search that found `found`.
    pub(crate) fn found(found: Result<Vec<Hit>, Error>) -> Self {
        Self::json(
            found.map(|hits| serde_json::json!({ "hits": oleaph_client::json::hits(&hits) })),
        )
    }

    /// The answer to a question that was `answered`: how it was
    /// answered, and with what.
    pub(crate) fn answered(answered: Result<Answered, Error>) -> Self {
        Self::json(answered.map(|answered| oleaph_client::json::answered(&answered)))
    }

    /// The answer to a query that came to `answered`.
    pub(crate) fn queried(answered: Result<oleaph_query::Answer, Unanswered>) -> Self {
        match answered {
            Ok(answer) => Self::json(Ok(oleaph_query::json::answer(&answer))),
            Err(unanswered) => Self::why(unqueried(&unanswered), unanswered.to_string()),
        }
    }

    /// The answer through `door` to the space `name`, which is not open
    /// to them.
    pub(crate) fn closed(name: &str, door: Door) -> Self {
        Self::why(
            StatusCode::FORBIDDEN,
            format!("{name} is not open to {door} here"),
        )
    }

    fn json(value: Result<serde_json::Value, Error>) -> Self {
        match value {
            Ok(value) => Self {
                status: StatusCode::OK,
                body: Body::Found(value),
                request: None,
            },
            Err(error) => Self::unrun(&error),
        }
    }

    /// The answer to a request that asks for no call, as `unasked` says.
    pub(crate) fn unasked(unasked: Unasked) -> Self {
        match unasked {
            Unasked::Unnamed => Self::why(
                StatusCode::NOT_FOUND,
                "the path is not /<space>/<app>/<procedure>, /<space>/_search, /<space>/_ask, /<space>/_gql or /<space>/_sql"
                    .to_owned(),
            ),
            Unasked::Malformed => Self::why(
                StatusCode::BAD_REQUEST,
                "the query holds a field other than key and arg, or a bad escape; or the question is empty, or the query no JSON of one"
                    .to_owned(),
            ),
            Unasked::Method | _ => Self::why(
                StatusCode::METHOD_NOT_ALLOWED,
                "GET queries; POST, PUT, PATCH and DELETE update".to_owned(),
            ),
        }
    }

    /// The answer to a request that names its caller, as `forged` says it
    /// does not check out.
    pub(crate) fn forged(forged: Forged) -> Self {
        Self::why(StatusCode::UNAUTHORIZED, forged.to_string())
    }

    /// The answer that sends a browser to `location` for good, with the
    /// same method and body.
    pub(crate) fn moved(location: &str) -> Self {
        Self {
            status: StatusCode::PERMANENT_REDIRECT,
            body: Body::Object(
                vec![("location".into(), location.as_bytes().to_vec())],
                Vec::new(),
            ),
            request: None,
        }
    }

    /// The answer to a WebSocket the app's handler did not accept: its
    /// response was of events, but did not begin with `OPEN`.
    pub(crate) fn refused_socket() -> Self {
        Self::why(
            StatusCode::FORBIDDEN,
            "the app did not accept the WebSocket".to_owned(),
        )
    }

    /// The answer to a client's request that claims to tell an app's
    /// handler of a WebSocket's events, as only the node does.
    pub(crate) fn claimed_events() -> Self {
        Self::why(
            StatusCode::FORBIDDEN,
            "only the node tells an app of a WebSocket's events".to_owned(),
        )
    }

    /// The answer when the events an app's handler answered with do not
    /// read.
    pub(crate) fn malformed_events() -> Self {
        Self::why(
            StatusCode::BAD_GATEWAY,
            "the app answered with events that do not read".to_owned(),
        )
    }

    /// The answer to a request whose body was not read to its end.
    pub(crate) fn unread(unread: Unread) -> Self {
        Self::why(unread.status(), unread.to_string())
    }

    /// The answer to a request for an object that carries `headers` and
    /// `body`.
    pub(crate) const fn object(status: StatusCode, headers: Vec<Header>, body: Vec<u8>) -> Self {
        Self {
            status,
            body: Body::Object(headers, body),
            request: None,
        }
    }

    /// The answer, an object's, with the headers `given` by the app's
    /// handler that points to it, which stand in place of the server's of the
    /// same names. Without the guards against what others put: the handler
    /// answers for it.
    pub(crate) fn given(self, mut given: Vec<Header>) -> Self {
        let Body::Object(mut headers, body) = self.body else {
            return self;
        };
        given.retain(|(name, _)| goes_on(name));
        headers.retain(|(ours, _)| {
            let same = |(theirs, _): &Header| theirs.eq_ignore_ascii_case(ours);
            !given.iter().any(same) && &**ours != "content-security-policy"
        });
        headers.append(&mut given);
        Self::object(self.status, headers, body)
    }

    /// The answer to a request of `method` at the origin of a version of an
    /// app that is only tried, if that would do more than read.
    pub(crate) fn unwritten(method: &Method) -> Option<Self> {
        if [Method::GET, Method::HEAD, Method::OPTIONS].contains(method) || method == "QUERY" {
            return None;
        }
        Some(Self::why(
            StatusCode::FORBIDDEN,
            "this version of the app is only tried: it reads what the app keeps, and writes nothing"
                .to_owned(),
        ))
    }

    /// The answer to a request for a version of an app that its space
    /// does not keep, or that has no handler to try.
    pub(crate) fn untried() -> Self {
        Self::why(
            StatusCode::NOT_FOUND,
            "no such version of the app is kept to be tried here".to_owned(),
        )
    }

    /// The answer to a request for what whoever sent it asked for as often as
    /// the app lets them, until `again` from now.
    pub(crate) fn too_often(again: Duration) -> Self {
        Self::later(StatusCode::TOO_MANY_REQUESTS, "asked too often", again)
    }

    /// The answer to a request for what nobody may ask the app for, until
    /// `again` from now.
    pub(crate) fn paused(again: Duration) -> Self {
        let why = "the app is paused for this";
        Self::later(StatusCode::SERVICE_UNAVAILABLE, why, again)
    }

    /// The answer of `status` to a request that comes to nothing, as `why`
    /// says, until `again` from now.
    fn later(status: StatusCode, why: &str, again: Duration) -> Self {
        // Whole seconds, after which it is let through for sure.
        let part = u64::from(again.subsec_nanos() > 0);
        let seconds = again.as_secs().saturating_add(part);
        Self {
            status,
            body: Body::Later(format!("{why}: ask again in {seconds} s"), seconds),
            request: None,
        }
    }

    /// The answer to a request to an app of which nobody knows how often it
    /// may be asked.
    pub(crate) fn unlimited() -> Self {
        Self::why(
            StatusCode::SERVICE_UNAVAILABLE,
            "the app's limits on requests make no sense here".to_owned(),
        )
    }

    /// The answer to a request to follow what cannot be, for `why`.
    pub(crate) fn unfollowed(why: &str) -> Self {
        Self::why(StatusCode::BAD_REQUEST, why.to_owned())
    }

    /// Whether it is one of an app's handler that points to an object
    /// ([`POINTER`]).
    pub(crate) fn points(&self) -> bool {
        let Body::Visited(headers, _) = &self.body else {
            return false;
        };
        let mut names = headers.iter().map(|(name, _)| name);
        names.any(|name| name.eq_ignore_ascii_case(POINTER))
    }

    /// The answer to a request that names no space there is, `name`.
    pub(crate) fn unnamed(name: &str) -> Self {
        Self::why(StatusCode::NOT_FOUND, format!("there is no space {name}"))
    }

    /// The response that carries it.
    pub(crate) fn into_response(self) -> Response<Full<Bytes>> {
        let number = self
            .request
            .and_then(|request| HeaderValue::try_from(request.to_string()).ok());
        let mut response = self.response();
        if let Some(number) = number {
            let _none = response.headers_mut().insert(REQUEST, number);
        }
        response
    }

    /// The response that carries all of it but the number of its request.
    fn response(self) -> Response<Full<Bytes>> {
        let mut again = None;
        let (kind, body) = match self.body {
            Body::Reply(reply) => ("application/octet-stream", reply),
            Body::Found(found) => ("application/json", found.to_string().into_bytes()),
            Body::Why(why) => (WORDS, why.into_bytes()),
            Body::Later(why, seconds) => {
                again = Some(seconds);
                (WORDS, why.into_bytes())
            }
            Body::Visited(headers, body) => return responded(self.status, headers, body),
            Body::Object(headers, body) => return headed(self.status, headers, body),
        };
        let mut response = Response::new(Full::new(Bytes::from(body)));
        *response.status_mut() = self.status;
        let _none = response
            .headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static(kind));
        if let Some(seconds) = again {
            let _unset = response.headers_mut().insert(RETRY_AFTER, seconds.into());
        }
        response
    }

    /// Its status, and its body as text, with what is not UTF-8 replaced.
    pub(crate) fn into_text(self) -> (StatusCode, String) {
        let body = match self.body {
            Body::Reply(bytes) | Body::Object(_, bytes) => {
                String::from_utf8_lossy(&bytes).into_owned()
            }
            Body::Visited(_, bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Body::Found(found) => found.to_string(),
            Body::Why(why) | Body::Later(why, _) => why,
        };
        (self.status, body)
    }

    const fn reply(status: StatusCode, reply: Vec<u8>) -> Self {
        Self {
            status,
            body: Body::Reply(reply),
            request: None,
        }
    }

    /// The answer to whoever signed out.
    pub(crate) const fn left() -> Self {
        Self {
            status: StatusCode::NO_CONTENT,
            body: Body::Reply(Vec::new()),
            request: None,
        }
    }

    /// The answer of `status` that says `why` there is no other.
    pub(crate) const fn why(status: StatusCode, why: String) -> Self {
        Self {
            status,
            body: Body::Why(why),
            request: None,
        }
    }
}

/// Whether a header called `name` that an app's handler gave goes on to who
/// asked: not those of the handler's connection, nor those that speak to the
/// node.
fn goes_on(name: &str) -> bool {
    let ours = [
        CDN_CACHE_CONTROL,
        KEPT_WHILE,
        DRAWN_BY,
        POINTER,
        PACKED,
        EARLIER,
    ];
    let mut kept_back = HOP_BY_HOP.iter().chain(&ours);
    !kept_back.any(|kept| name.eq_ignore_ascii_case(kept))
}

/// The response of `status` with `headers` and `body` that an app's
/// handler gave, but for the headers of its connection, those that speak to
/// the node, and those HTTP does not allow.
fn responded(status: StatusCode, headers: Vec<Header>, body: Bytes) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(body));
    *response.status_mut() = status;
    for (name, value) in headers {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_bytes(&value),
        ) && goes_on(name.as_str())
        {
            let _appended = response.headers_mut().append(name, value);
        }
    }
    response
}

/// The response of `status` with `headers`, which the server chose, and
/// `body`.
fn headed(status: StatusCode, headers: Vec<Header>, body: Vec<u8>) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(Bytes::from(body)));
    *response.status_mut() = status;
    for (name, value) in headers {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_bytes(&value),
        ) {
            let _appended = response.headers_mut().append(name, value);
        }
    }
    response
}

/// `tag` without what says that it is weak: what a request has is compared
/// so.
fn strong(tag: &str) -> &str {
    let tag = tag.trim();
    tag.strip_prefix("W/").unwrap_or(tag)
}

/// Whether `unless`, a request's `If-None-Match`, names the `ETag` `tag`.
pub(crate) fn names(unless: &str, tag: &str) -> bool {
    let tag = strong(tag);
    let mut named = unless.split(',').map(strong);
    named.any(|named| named == "*" || named == tag)
}

/// The status of a call the database could not run, for `error`.
const fn status(error: &Error) -> StatusCode {
    match error {
        Error::Refused(abort) => refused(abort),
        Error::Unmapped(_) => StatusCode::NOT_FOUND,
        Error::Scattered => StatusCode::BAD_REQUEST,
        Error::Contended => StatusCode::CONFLICT,
        Error::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
        // A shard that begins to lead settles what committed in a moment.
        Error::Unanswered | Error::Unsettled(Unsettled::Open { .. }) => {
            StatusCode::SERVICE_UNAVAILABLE
        }
        Error::Uncertain => StatusCode::GATEWAY_TIMEOUT,
        Error::Unmixed(_) | Error::Misrouted(_) | Error::Failed(_) | _ => {
            StatusCode::INTERNAL_SERVER_ERROR
        }
    }
}

/// The status of a query that has no answer, as `unanswered` says why.
const fn unqueried(unanswered: &Unanswered) -> StatusCode {
    match unanswered {
        Unanswered::Catalog(oleaph_query::Error::Client(error))
        | Unanswered::Ungranted(oleaph_query::Ungranted::Client(error))
        | Unanswered::Broken(Broken::Unread(error)) => status(error),
        Unanswered::Broken(Broken::Fault(Fault::Forbidden(_) | Fault::Unwitting)) => {
            StatusCode::FORBIDDEN
        }
        Unanswered::Broken(Broken::Fault(Fault::Crowded)) | Unanswered::Unfit(Unfit::Crowded) => {
            StatusCode::SERVICE_UNAVAILABLE
        }
        Unanswered::Broken(Broken::Fault(_) | Broken::TooMany)
        | Unanswered::Breach { .. }
        | Unanswered::Taken(_) => StatusCode::UNPROCESSABLE_ENTITY,
        Unanswered::Denied(_) => StatusCode::FORBIDDEN,
        Unanswered::Unfit(_) => StatusCode::BAD_REQUEST,
        Unanswered::Catalog(_) | Unanswered::Broken(_) | _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

/// The status of a call the shard refused, as `abort` says why.
const fn refused(abort: &Abort) -> StatusCode {
    match abort {
        Abort::Uninstalled => StatusCode::NOT_FOUND,
        Abort::Undeclared(_) | Abort::Ungraphed => StatusCode::BAD_REQUEST,
        Abort::Guarded | Abort::Ungranted | Abort::Barred(Barred::Unallowed) => {
            StatusCode::FORBIDDEN
        }
        Abort::Full | Abort::Overcalled | Abort::Barred(Barred::Full) => {
            StatusCode::INSUFFICIENT_STORAGE
        }
        Abort::Barred(Barred::Unpaid) => StatusCode::PAYMENT_REQUIRED,
        Abort::Exhausted | Abort::Crowded | Abort::Overposted | Abort::Barred(Barred::Spent) => {
            StatusCode::TOO_MANY_REQUESTS
        }
        Abort::Starting | Abort::Undrawn | Abort::Paused(_) => StatusCode::SERVICE_UNAVAILABLE,
        Abort::Expired | Abort::Barred(Barred::Unheard) => StatusCode::UNAUTHORIZED,
        Abort::Conflict { .. }
        | Abort::Locked { .. }
        | Abort::Held { .. }
        | Abort::Reinstalled
        | Abort::Unrecalled => StatusCode::CONFLICT,
        Abort::Uninterpreted | Abort::Misdigested | Abort::Unscripted | _ => {
            StatusCode::INTERNAL_SERVER_ERROR
        }
    }
}

#[cfg(test)]
mod tests {
    use hyper::StatusCode;
    use hyper::header::{CONTENT_TYPE, RETRY_AFTER};
    use oleaph_client::{Answered, Error, Hit};
    use oleaph_query::{Broken, Fault, Unfit};
    use oleaph_shard::SpaceId;
    use oleaph_storage::{Abort, Barred, Deadline, Interpreted, Unsettled};

    use super::{Answer, Body};

    //= docs/apps.md#call-an-app-over-http
    //# `422` when it fails, in which case nothing is written
    #[test]
    fn a_call_that_ended_well_or_failed_answers_its_reply() {
        assert_eq!(
            Answer::of((None, Ok(Interpreted::Replied(b"15".to_vec())))),
            Answer::reply(StatusCode::OK, b"15".to_vec())
        );
        assert_eq!(
            Answer::of((None, Ok(Interpreted::Failed(b"broke".to_vec())))),
            Answer::reply(StatusCode::UNPROCESSABLE_ENTITY, b"broke".to_vec())
        );
    }

    #[test]
    fn a_question_answers_how_and_its_passages_as_json() {
        let hit = Hit::new(b"tea".to_vec(), 1, "green tea".to_owned(), 9);
        let answered = Answer::answered(Ok(Answered::Passages(vec![hit])));
        assert_eq!(answered.status, StatusCode::OK);
        assert_eq!(
            answered.body,
            Body::Found(serde_json::json!({
                "answer": "passages",
                "passages": [{ "key": "tea", "passage": 1, "text": "green tea", "score": 9 }],
            }))
        );
        let failed = Answer::answered(Err(Error::Unanswered));
        assert_eq!(failed.status, StatusCode::SERVICE_UNAVAILABLE);
    }

    #[test]
    fn a_search_answers_its_hits_as_json() {
        let found = Answer::found(Ok(vec![Hit::new(
            b"tea".to_vec(),
            1,
            "green \"tea\"".to_owned(),
            9,
        )]));
        assert_eq!(found.status, StatusCode::OK);
        let response = found.into_response();
        assert_eq!(
            response.headers().get(CONTENT_TYPE).unwrap(),
            "application/json"
        );
        assert_eq!(
            Answer::found(Ok(Vec::new())).body,
            Body::Found(serde_json::json!({ "hits": [] }))
        );
        let failed = Answer::found(Err(Error::Unanswered));
        assert_eq!(failed.status, StatusCode::SERVICE_UNAVAILABLE);
    }

    #[test]
    fn a_call_the_database_could_not_run_answers_why() {
        for (error, status) in [
            (Error::Refused(Abort::Uninstalled), StatusCode::NOT_FOUND),
            (
                Error::Refused(Abort::Undeclared(b"k".to_vec())),
                StatusCode::BAD_REQUEST,
            ),
            (
                Error::Refused(Abort::Starting),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                Error::Refused(Abort::Undrawn),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (Error::Refused(Abort::Guarded), StatusCode::FORBIDDEN),
            (Error::Refused(Abort::Ungranted), StatusCode::FORBIDDEN),
            (
                Error::Refused(Abort::Full),
                StatusCode::INSUFFICIENT_STORAGE,
            ),
            (
                Error::Refused(Barred::Full.into()),
                StatusCode::INSUFFICIENT_STORAGE,
            ),
            (
                Error::Refused(Abort::Overcalled),
                StatusCode::INSUFFICIENT_STORAGE,
            ),
            (Error::Refused(Abort::Unrecalled), StatusCode::CONFLICT),
            (
                Error::Refused(Abort::Exhausted),
                StatusCode::TOO_MANY_REQUESTS,
            ),
            (
                Error::Refused(Abort::Crowded),
                StatusCode::TOO_MANY_REQUESTS,
            ),
            (
                Error::Refused(Barred::Unallowed.into()),
                StatusCode::FORBIDDEN,
            ),
            (
                Error::Refused(Barred::Spent.into()),
                StatusCode::TOO_MANY_REQUESTS,
            ),
            (
                Error::Refused(Barred::Unpaid.into()),
                StatusCode::PAYMENT_REQUIRED,
            ),
            (Error::Refused(Abort::Expired), StatusCode::UNAUTHORIZED),
            (
                Error::Refused(Abort::Uninterpreted),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (Error::Unmapped(SpaceId::new(3)), StatusCode::NOT_FOUND),
            (Error::Scattered, StatusCode::BAD_REQUEST),
            (Error::Contended, StatusCode::CONFLICT),
            (Error::TooLarge, StatusCode::PAYLOAD_TOO_LARGE),
            (Error::Unanswered, StatusCode::SERVICE_UNAVAILABLE),
            (
                Error::Unsettled(Unsettled::Open {
                    closed: Deadline::ZERO,
                }),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                Error::Unsettled(Unsettled::Forgotten),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (Error::Uncertain, StatusCode::GATEWAY_TIMEOUT),
            (
                Error::Failed("broke".to_owned()),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
        ] {
            let why = error.to_string();
            let answer = Answer::of((None, Err(error)));
            assert_eq!(answer.status, status, "{why}");
            assert_eq!(answer.body, Body::Why(why));
        }
    }

    #[test]
    fn a_query_that_finds_no_room_may_be_asked_again() {
        for (why, status) in [
            (Unfit::Crowded.into(), StatusCode::SERVICE_UNAVAILABLE),
            (
                Broken::Fault(Fault::Crowded).into(),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (Unfit::Indexing(Vec::new()).into(), StatusCode::BAD_REQUEST),
        ] {
            assert_eq!(Answer::queried(Err(why)).status, status);
        }
    }

    /// The shards refuse it too, where the node does not know of it yet.
    #[test]
    fn what_a_shard_says_is_paused_tells_when_to_ask_again() {
        let again = |until: u64| {
            let error = Error::Refused(Abort::Paused(Deadline::from_millis(until)));
            let response = Answer::visited((None, Err(error))).into_response();
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            let seconds = response.headers()[RETRY_AFTER].to_str().unwrap();
            seconds.parse::<u64>().unwrap()
        };
        assert_eq!(again(0), 0, "it has ended since");
        assert!(again(u64::MAX) > 1 << 33);
    }
}
