//! What the console answers each request with.

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::header::{
    ALLOW, CACHE_CONTROL, CONTENT_ENCODING, CONTENT_SECURITY_POLICY, CONTENT_TYPE, HeaderValue,
    REFERRER_POLICY, VARY, X_CONTENT_TYPE_OPTIONS,
};
use hyper::http::request::Parts;
use hyper::{Method, Response, StatusCode};
use oleaph_crypto::{Principal, Trust};
use oleaph_edge::Asker;
use oleaph_storage::Deadline;
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::runtime::Handle;

use crate::site::{Lasting, Site};
use crate::{Console, Folder, Invitation, MOST_BODY, MOST_WORK, Unenrolled, Watched};

/// Where a new key hands an invitation in.
const OPERATORS: &str = "/api/operators";
/// Where an operator asks what the node sees.
const OVERVIEW: &str = "/api/overview";
/// Where an operator reads what a node served of a space, whose id
/// follows.
const HISTORY: &str = "/api/history/";
/// Where an operator reads the apps of a space, whose id follows.
const APPS: &str = "/api/apps/";
/// Where an operator reads the labels of the graph of a space, whose id
/// follows.
const LABELS: &str = "/api/labels/";
/// Where an operator asks a graph something.
const QUERIES: &str = "/api/queries";
/// Where an operator has the jobs of a repository put versions of an app.
const LINKS: &str = "/api/links";
/// Where an operator steers a version of an app on its way to everybody.
const ROLLOUTS: &str = "/api/rollouts";
/// Where an operator reads what the apps of a space logged, whose id
/// follows.
const LOGS: &str = "/api/logs/";
/// Where an operator has the node read repositories at GitHub.
const GITHUB: &str = "/api/github";

/// Where a page that signs asks whether its requests are for another host
/// than its own, as an app's at a domain of its own are. A console's never
/// are, and nothing is its answer.
const SIGNED_FOR: &str = "/.well-known/oleaph-host";

/// Whose signatures the console takes: keys' alone, that stand against a
/// quantum computer.
const TRUST: Trust = Trust::keys_only();

/// What a page of the console may load and do: its own files, and nothing
/// from elsewhere. A form of it may go to GitHub, where an app is made by one.
const POLICY: HeaderValue = HeaderValue::from_static(
    "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; \
     font-src 'self'; img-src 'self' blob: data:; connect-src 'self'; manifest-src 'self'; \
     base-uri 'none'; form-action https://github.com; frame-ancestors 'none'",
);

/// The page of a node built without the web app.
const BARE: &str = "<!doctype html>\n<html lang=\"en\">\n<meta charset=\"utf-8\">\n\
    <title>Oleaph console</title>\n\
    <h1>Oleaph console</h1>\n\
    <h2>This node was built without the web app</h2>\n\
    <p>Build it with the app, in the repository, and start it again:</p>\n\
    <pre>crates/host/console/web/build.sh\ncargo build -p oleaph-node</pre>\n</html>\n";

/// Whom an invitation made an operator.
#[derive(Serialize)]
struct Enrolled {
    principal: String,
}

/// Why a request is refused.
#[derive(Serialize)]
struct Refusal<'why> {
    error: &'why str,
}

/// What a request is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wanted {
    /// A file of the web app.
    Page,
    /// To make its signer an operator.
    Enrolment,
    /// What only an operator gets.
    Work(Work),
}

/// What an operator asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Work {
    /// What the node sees.
    Overview,
    /// What it served of a space.
    History(u64),
    /// The apps of a space.
    Apps(u64),
    /// What the apps of a space logged.
    Logs(u64),
    /// The labels of the graph of a space.
    Labels(u64),
    /// To ask a graph something.
    Query,
    /// To link a repository to an app.
    Link,
    /// To steer a version on its way.
    Steer,
    /// To do something with the GitHub App of the node.
    GitHub,
}

impl Wanted {
    /// What a request to `path` is for, if to anything.
    fn at(path: &str) -> Option<Self> {
        if !path.starts_with("/api/") {
            return Some(Self::Page);
        }
        let space = |under: &str| path.strip_prefix(under)?.parse().ok();
        let work = match path {
            OPERATORS => return Some(Self::Enrolment),
            OVERVIEW => Some(Work::Overview),
            QUERIES => Some(Work::Query),
            LINKS => Some(Work::Link),
            ROLLOUTS => Some(Work::Steer),
            GITHUB => Some(Work::GitHub),
            _ => {
                let history = space(HISTORY).map(Work::History);
                let apps = || space(APPS).map(Work::Apps);
                let labels = || space(LABELS).map(Work::Labels);
                history
                    .or_else(apps)
                    .or_else(labels)
                    .or_else(|| space(LOGS).map(Work::Logs))
            }
        };
        work.map(Self::Work)
    }

    /// The method of such a request.
    const fn method(self) -> Method {
        match self {
            Self::Enrolment | Self::Work(Work::Query | Work::Link | Work::Steer | Work::GitHub) => {
                Method::POST
            }
            Self::Page
            | Self::Work(
                Work::Overview | Work::History(_) | Work::Apps(_) | Work::Logs(_) | Work::Labels(_),
            ) => Method::GET,
        }
    }
}

/// The most bytes that the body of a request to `path` may hold.
pub(crate) fn most(path: &str) -> usize {
    match Wanted::at(path) {
        Some(Wanted::Work(Work::Query | Work::Link | Work::Steer | Work::GitHub)) => MOST_WORK,
        Some(Wanted::Page | Wanted::Enrolment | Wanted::Work(_)) | None => MOST_BODY,
    }
}

impl<W: Watched> Console<W> {
    /// The answer to the request of `parts` and `body` at `now`. It is called on
    /// a thread that may wait.
    pub(crate) fn answer(
        &self,
        parts: &Parts,
        body: &[u8],
        now: Deadline,
    ) -> Response<Full<Bytes>> {
        let Some(wanted) = Wanted::at(parts.uri.path()) else {
            return refused(StatusCode::NOT_FOUND, "there is no such page");
        };
        let allowed = wanted.method();
        let is_read = allowed == Method::GET && parts.method == Method::HEAD;
        if parts.method != allowed && !is_read {
            return elsewise(&allowed);
        }
        let asker = Asker::of(&parts.extensions);
        let answered = match wanted {
            Wanted::Page => return page(self.site, parts),
            Wanted::Enrolment => signer(parts, body, now)
                .and_then(|signer| enrolled(&self.folder, (&signer, asker), body, now)),
            Wanted::Work(work) => signer(parts, body, now)
                .and_then(|signer| admitted(&self.folder, &signer).map(|()| signer))
                .map(|signer| self.done(work, (&signer, parts, body), now)),
        };
        answered.unwrap_or_else(|refusal| refusal)
    }

    /// The answer to the operator `by` who asks for `work` with the request of
    /// `parts` and `body` at `now`.
    fn done(
        &self,
        work: Work,
        (by, parts, body): (&Principal, &Parts, &[u8]),
        now: Deadline,
    ) -> Response<Full<Bytes>> {
        match work {
            Work::Overview => told(&self.watched.overview()),
            Work::History(space) => self.history(space, now),
            Work::Apps(space) => self.watched.apps(space).map_or_else(
                || refused(StatusCode::NOT_FOUND, "the node knows of no such space"),
                |apps| told(&apps),
            ),
            Work::Logs(space) => self.logs(space, parts.uri.query().unwrap_or_default()),
            Work::Labels(space) => waited(self.watched.labels(by, space)),
            Work::Query => did(body, |question| self.watched.query(by, question)),
            Work::Link => did(body, |link| self.watched.link(link)),
            Work::Steer => did(body, |steer| self.watched.steer(steer)),
            Work::GitHub => did(body, |errand| self.watched.github(by, errand)),
        }
    }

    /// What the node served of `space`.
    fn history(&self, space: u64, now: Deadline) -> Response<Full<Bytes>> {
        match self.folder.history().of(space, now) {
            Ok(track) => told(&track.with(space, self.minute.lock().so_far())),
            Err(error) => failed(&error),
        }
    }

    /// What the apps of `space` logged, as the options in `query` narrow it
    /// down.
    fn logs(&self, space: u64, query: &str) -> Response<Full<Bytes>> {
        let options = form_urlencoded::parse(query.as_bytes()).into_owned();
        self.watched.logs(space, options.collect()).map_or_else(
            || refused(StatusCode::BAD_REQUEST, "no logs are asked for like that"),
            |logs| told(&logs),
        )
    }
}

/// The answer to an operator for whom `doing` does what `body` says.
fn did<A, T, F>(body: &[u8], doing: impl FnOnce(A) -> F) -> Response<Full<Bytes>>
where
    A: DeserializeOwned,
    T: Serialize,
    F: Future<Output = Result<T, String>>,
{
    match serde_json::from_slice(body) {
        Ok(asked) => waited(doing(asked)),
        Err(error) => undone(&error.to_string()),
    }
}

/// The answer to an operator for whom `doing` does something, once it did.
fn waited<T: Serialize>(doing: impl Future<Output = Result<T, String>>) -> Response<Full<Bytes>> {
    match Handle::current().block_on(doing) {
        Ok(done) => told(&done),
        Err(why) => undone(&why),
    }
}

/// The refusal to do what makes no sense, or was not done, for the reason `why`.
fn undone(why: &str) -> Response<Full<Bytes>> {
    refused(StatusCode::UNPROCESSABLE_ENTITY, why)
}

/// Who signed the request of `parts` and `body`, or the refusal of one that
/// nobody did.
fn signer(parts: &Parts, body: &[u8], now: Deadline) -> Result<Principal, Response<Full<Bytes>>> {
    let unsigned = |why: &str| refused(StatusCode::UNAUTHORIZED, why);
    oleaph_http::caller(parts, body, (now, &TRUST))
        .map_err(|forged| {
            Asker::of(&parts.extensions).failed();
            unsigned(&forged.to_string())
        })?
        .ok_or_else(|| unsigned("the request is not signed"))
}

/// Lets `signer` go on if `folder` has it as an operator.
fn admitted(folder: &Folder, signer: &Principal) -> Result<(), Response<Full<Bytes>>> {
    match folder.includes(signer) {
        Ok(true) => Ok(()),
        Ok(false) => Err(refused(
            StatusCode::FORBIDDEN,
            "this browser is not signed in: make a link with `oleaph console`",
        )),
        Err(error) => Err(failed(&error)),
    }
}

/// Has `folder` make `signer`, whose request comes from `asker`, an operator
/// for the invitation in `body`.
fn enrolled(
    folder: &Folder,
    (signer, asker): (&Principal, Asker),
    body: &[u8],
    now: Deadline,
) -> Result<Response<Full<Bytes>>, Response<Full<Bytes>>> {
    let invitation: Option<Invitation> = str::from_utf8(body)
        .ok()
        .and_then(|secret| secret.parse().ok());
    let enrolment = invitation
        .ok_or(Unenrolled::Spent)
        .and_then(|invitation| folder.enrol(signer, &invitation, now));
    match enrolment {
        Ok(()) => Ok(told(&Enrolled {
            principal: signer.to_string(),
        })),
        Err(spent @ Unenrolled::Spent) => {
            asker.failed();
            Err(refused(StatusCode::FORBIDDEN, &spent.to_string()))
        }
        Err(Unenrolled::Io(error)) => Err(failed(&error)),
    }
}

/// `overview`, in JSON.
fn told(overview: &impl Serialize) -> Response<Full<Bytes>> {
    match serde_json::to_vec(overview) {
        Ok(json) => response(StatusCode::OK, "application/json", json.into()),
        Err(error) => failed(&error.into()),
    }
}

/// The file of `site` that the request of `parts` is for.
fn page(site: Site, parts: &Parts) -> Response<Full<Bytes>> {
    let Some(file) = site.at(parts.uri.path()) else {
        return match parts.uri.path() {
            "/" => {
                let bare = Bytes::from_static(BARE.as_bytes());
                response(StatusCode::OK, "text/html; charset=utf-8", bare)
            }
            SIGNED_FOR => response(StatusCode::OK, "text/plain", Bytes::new()),
            _ => refused(StatusCode::NOT_FOUND, "there is no such page"),
        };
    };
    let Some((coding, copy)) = file.copy(&parts.headers) else {
        let packed = "the file is there only packed with br or gzip";
        return refused(StatusCode::NOT_ACCEPTABLE, packed);
    };
    let mut response = response(StatusCode::OK, file.kind(), copy);
    let headers = response.headers_mut();
    headers.extend([(VARY, HeaderValue::from_static("accept-encoding"))]);
    headers.extend(
        coding
            .name()
            .map(|name| (CONTENT_ENCODING, HeaderValue::from_static(name))),
    );
    if file.lasting() == Lasting::Forever {
        let forever = HeaderValue::from_static("public, max-age=31536000, immutable");
        let _brief = headers.insert(CACHE_CONTROL, forever);
    }
    response
}

/// The refusal of a request by another method than `allowed`.
fn elsewise(allowed: &Method) -> Response<Full<Bytes>> {
    let mut refusal = refused(StatusCode::METHOD_NOT_ALLOWED, "another method");
    if let Ok(allowed) = HeaderValue::from_str(allowed.as_str()) {
        let _none = refusal.headers_mut().insert(ALLOW, allowed);
    }
    refusal
}

/// The refusal of a request for which the node's directory failed with
/// `error`.
fn failed(error: &std::io::Error) -> Response<Full<Bytes>> {
    let why = format!("the node's directory failed: {error}");
    refused(StatusCode::INTERNAL_SERVER_ERROR, &why)
}

/// A response of `status` that says `why`.
pub(crate) fn refused(status: StatusCode, why: &str) -> Response<Full<Bytes>> {
    let json = serde_json::to_vec(&Refusal { error: why }).unwrap_or_default();
    response(status, "application/json", json.into())
}

/// A response of `status` whose `body` is of the type `kind`, which no cache
/// keeps unless told otherwise, and no page of another origin shows.
fn response(status: StatusCode, kind: &'static str, body: Bytes) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(body));
    *response.status_mut() = status;
    response.headers_mut().extend([
        (CONTENT_TYPE, HeaderValue::from_static(kind)),
        (CONTENT_SECURITY_POLICY, POLICY),
        (CACHE_CONTROL, HeaderValue::from_static("no-store")),
        (X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")),
        (REFERRER_POLICY, HeaderValue::from_static("no-referrer")),
    ]);
    response
}
