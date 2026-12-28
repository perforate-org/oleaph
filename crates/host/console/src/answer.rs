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
use oleaph_storage::Deadline;
use serde::Serialize;

use crate::site::{Lasting, Site};
use crate::{Console, Folder, Invitation, Unenrolled, Watched};

/// Where a new key hands an invitation in.
const OPERATORS: &str = "/api/operators";
/// Where an operator asks what the node sees.
const OVERVIEW: &str = "/api/overview";
/// Where an operator reads what a node served of a space, whose id
/// follows.
const HISTORY: &str = "/api/history/";

/// Where a page that signs asks whether its requests are for another host
/// than its own, as an app's at a domain of its own are. A console's never
/// are, and nothing is its answer.
const SIGNED_FOR: &str = "/.well-known/oleaph-host";

/// Whose signatures the console takes: keys' alone, that stand against a
/// quantum computer.
const TRUST: Trust = Trust::keys_only();

/// What a page of the console may load and do: its own files, and nothing
/// from elsewhere.
const POLICY: HeaderValue = HeaderValue::from_static(
    "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; \
     font-src 'self'; img-src 'self' blob: data:; connect-src 'self'; manifest-src 'self'; \
     base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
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

impl<W: Watched> Console<W> {
    /// The answer to the request of `parts` and `body` at `now`.
    pub(crate) fn answer(
        &self,
        parts: &Parts,
        body: &[u8],
        now: Deadline,
    ) -> Response<Full<Bytes>> {
        let allowed = match parts.uri.path() {
            OPERATORS => Method::POST,
            path if path == OVERVIEW || space(path).is_some() || !path.starts_with("/api/") => {
                Method::GET
            }
            _ => return refused(StatusCode::NOT_FOUND, "there is no such page"),
        };
        let is_read = allowed == Method::GET && parts.method == Method::HEAD;
        if parts.method != allowed && !is_read {
            return elsewise(&allowed);
        }
        if !parts.uri.path().starts_with("/api/") {
            return page(self.site, parts);
        }
        let answered = signer(parts, body, now).and_then(|signer| {
            if parts.uri.path() == OPERATORS {
                enrolled(&self.folder, &signer, body, now)
            } else {
                admitted(&self.folder, &signer).map(|()| self.tell(parts.uri.path(), now))
            }
        });
        answered.unwrap_or_else(|refusal| refusal)
    }

    /// What an operator reads at `path`.
    fn tell(&self, path: &str, now: Deadline) -> Response<Full<Bytes>> {
        let Some(space) = space(path) else {
            return told(&self.watched.overview());
        };
        match self.folder.history().of(space, now) {
            Ok(track) => told(&track.with(space, self.minute.lock().so_far())),
            Err(error) => failed(&error),
        }
    }
}

/// The space whose history `path` asks for.
fn space(path: &str) -> Option<u64> {
    path.strip_prefix(HISTORY)?.parse().ok()
}

/// Who signed the request of `parts` and `body`, or the refusal of one that
/// nobody did.
fn signer(parts: &Parts, body: &[u8], now: Deadline) -> Result<Principal, Response<Full<Bytes>>> {
    let unsigned = |why: &str| refused(StatusCode::UNAUTHORIZED, why);
    oleaph_http::caller(parts, body, (now, &TRUST))
        .map_err(|forged| unsigned(&forged.to_string()))?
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

/// Has `folder` make `signer` an operator for the invitation in `body`.
fn enrolled(
    folder: &Folder,
    signer: &Principal,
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
        Err(spent @ Unenrolled::Spent) => Err(refused(StatusCode::FORBIDDEN, &spent.to_string())),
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
