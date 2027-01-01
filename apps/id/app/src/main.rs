//! Oleaph ID as an Oleaph app: `/api/…` is `oleaph_id::answer`, and every other
//! path one of two pages, which `apps/id/web` holds.
//!
//! Build it with `apps/id/build.sh`, and give it an origin of its own: passkeys
//! belong to the host of the page that makes them.

use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::Path;
use axum::http::{HeaderValue, Method, Response, StatusCode, header};
use axum::routing::{any, get};
use oleaph_id::{Asked, answer};
use oleaph_procedure::{Call, Failed, Principal, Procedures, RequestLimit, handling};

const PAGE: &str = include_str!("../../web/index.html");
const SCRIPT: &str = include_str!("../../web/dist/id.js");
const STYLE: &str = include_str!("../../web/style.css");

/// What the pages may do: run their own script, ask their own server, and
/// show a picture that they were handed. No page shows them inside itself, where it could lay something else over a button.
const POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; \
    img-src blob:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// How often the app is asked. It has no procedures.
struct Limits;

impl Procedures for Limits {
    fn limits() -> Vec<RequestLimit> {
        let (minute, hour) = (Duration::from_secs(60), Duration::from_secs(3_600));
        vec![
            RequestLimit::per_address("/*", 600, minute),
            RequestLimit::per_address("POST /api/account", 20, hour),
            RequestLimit::per_address("POST /api/ways", 60, hour),
            RequestLimit::per_caller("POST /api/sign-ins", 60, minute),
        ]
    }

    fn call(_call: Call) -> Result<Vec<u8>, Failed> {
        Err(Failed::with("no such procedure"))
    }
}

oleaph_procedure::procedures!(Limits);

#[wstd_axum::http_server]
fn main() -> Router {
    Router::new()
        .route("/api/{*path}", any(api))
        .route("/id.js", get(|| async { file("text/javascript", SCRIPT) }))
        .route("/style.css", get(|| async { file("text/css", STYLE) }))
        .fallback(get(|| async { file("text/html", PAGE) }))
}

/// The answer of `oleaph_id`.
async fn api(method: Method, Path(path): Path<String>, body: Bytes) -> Response<Body> {
    let mut update = handling();
    let caller = update.caller();
    let asked = Asked {
        method: method.as_str(),
        path: &path,
        caller: caller.principal().map(Principal::as_bytes),
        body: &body,
    };
    let said = answer(&mut update, &asked);
    let mut response = Response::new(
        said.body()
            .map_or_else(Body::empty, |json| Body::from(Bytes::copy_from_slice(json))),
    );
    *response.status_mut() =
        StatusCode::from_u16(said.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// `text`, which is of `kind`.
fn file(kind: &'static str, text: &'static str) -> Response<Body> {
    let mut response = Response::new(Body::from(text));
    let headers = response.headers_mut();
    for (name, value) in [
        (header::CONTENT_TYPE, kind),
        (header::CONTENT_SECURITY_POLICY, POLICY),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::CACHE_CONTROL, "no-cache"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}
