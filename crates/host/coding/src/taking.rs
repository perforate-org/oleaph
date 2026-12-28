//! Answers sent in fewer bytes.
//!
//! How long a compressed answer is tells how much of it repeats. Whoever sees
//! that length, and can have the browser of a victim ask with its cookies for
//! an answer that repeats words of the attacker's beside a secret, guesses the
//! secret by it (BREACH). Lengths that vary at random only make that slower
//! (Cryptology ePrint 2026/1972). So what a browser asks for with who it is,
//! unless the origin itself or its user has it ask, is sent as it is.

use http_body_util::{BodyExt as _, Full};
use hyper::body::{Body as _, Bytes};
use hyper::header::{
    ACCEPT_ENCODING, AUTHORIZATION, CACHE_CONTROL, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_RANGE,
    CONTENT_TYPE, COOKIE, ETAG, HeaderMap, HeaderName, HeaderValue, VARY,
};
use hyper::{Response, StatusCode};

use crate::{Accepted, Coding};

/// Those an answer is sent in. Zstandard takes a tenth of the time, which
/// counts where each answer is made for one client.
const OFFERED: [Coding; 2] = [Coding::Zstandard, Coding::Brotli];

/// The least a body takes to be coded: one that goes in one packet with its
/// headers comes no sooner in fewer bytes.
const LEAST: u64 = 1024;

/// The most that is coded beside the other connections of a thread: it takes
/// less than a millisecond.
const SHORT: usize = 16_384;

/// Where a browser says who has it ask (Fetch Metadata).
const SITE: HeaderName = HeaderName::from_static("sec-fetch-site");

/// The headers of a digest of the body as it is.
const DIGESTS: [&str; 4] = ["content-digest", "repr-digest", "digest", "content-md5"];

/// What a client takes its answer in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Taking {
    /// As it is.
    Plain,
    /// In this coding, if that is shorter.
    Coded(Coding),
}

impl Taking {
    /// What a request with `headers` says.
    #[must_use]
    pub fn of(headers: &HeaderMap) -> Self {
        if !is_guessless(headers) {
            return Self::Plain;
        }
        let accepted = headers.get_all(ACCEPT_ENCODING).iter();
        let accepted = Accepted::of(accepted.filter_map(|value| value.to_str().ok()));
        accepted.best(OFFERED).map_or(Self::Plain, Self::Coded)
    }

    /// `response` as it is sent.
    pub async fn sent(self, response: Response<Full<Bytes>>) -> Response<Full<Bytes>> {
        if !is_codable(&response) {
            return response;
        }
        let (mut head, body) = response.into_parts();
        // Caches keep it by that, also where this client takes it as it is.
        if !says(&head.headers, VARY, ACCEPT_ENCODING.as_str()) {
            let vary = HeaderValue::from_name(ACCEPT_ENCODING);
            let _added = head.headers.append(VARY, vary);
        }
        let Self::Coded(coding) = self else {
            return Response::from_parts(head, body);
        };
        let Ok(body) = body
            .collect()
            .await
            .map(http_body_util::Collected::to_bytes);
        let Some(coded) = coded(coding, body.clone()).await else {
            return Response::from_parts(head, Full::new(body));
        };
        let named = HeaderValue::from_static(coding.name());
        let _none = head.headers.insert(CONTENT_ENCODING, named);
        let _length = head.headers.remove(CONTENT_LENGTH);
        weaken(&mut head.headers);
        Response::from_parts(head, Full::new(coded))
    }
}

/// Whether nobody can have a client that sends `headers` ask to guess what it
/// is told: it does not say who it is, or its own origin or user has it ask.
fn is_guessless(headers: &HeaderMap) -> bool {
    match headers.get(SITE).map(HeaderValue::as_bytes) {
        Some(b"same-origin" | b"none") => true,
        _ => !headers.contains_key(COOKIE) && !headers.contains_key(AUTHORIZATION),
    }
}

/// `body` in `coding`, if that is shorter.
async fn coded(coding: Coding, body: Bytes) -> Option<Bytes> {
    if body.len() <= SHORT {
        return coding.coded(&body);
    }
    let coded = tokio::task::spawn_blocking(move || coding.coded(&body));
    coded.await.ok().flatten()
}

/// Whether the headers `name` of `headers` say `word`, in letters of any case.
fn says(headers: &HeaderMap, name: HeaderName, word: &str) -> bool {
    let mut said = headers.get_all(name).iter();
    said.any(|said| {
        let said = said.to_str().unwrap_or_default();
        said.split(',')
            .any(|said| said.trim().eq_ignore_ascii_case(word))
    })
}

/// Whether `response` is whole, of a kind that repeats itself, and nothing
/// says that it goes as it is.
fn is_codable(response: &Response<Full<Bytes>>) -> bool {
    let headers = response.headers();
    response.body().size_hint().lower() >= LEAST
        && response.status() != StatusCode::PARTIAL_CONTENT
        && !headers.contains_key(CONTENT_RANGE)
        && !headers.contains_key(CONTENT_ENCODING)
        && !says(headers, CACHE_CONTROL, "no-transform")
        && !DIGESTS.iter().any(|digest| headers.contains_key(*digest))
        && headers
            .get(CONTENT_TYPE)
            .and_then(|kind| kind.to_str().ok())
            .is_some_and(is_repetitive)
}

/// Whether bodies of the media type `kind` repeat themselves: text, and what
/// is written like it. Pictures and films are compressed already.
fn is_repetitive(kind: &str) -> bool {
    let kind = kind.split(';').next().unwrap_or_default().trim();
    let kind = kind.to_ascii_lowercase();
    let Some((family, name)) = kind.split_once('/') else {
        return false;
    };
    family == "text"
        || name.ends_with("+json")
        || name.ends_with("+xml")
        || matches!(
            (family, name),
            (
                "application",
                "json" | "javascript" | "xml" | "wasm" | "x-ndjson"
            )
        )
}

/// Has the `ETag` of `headers` say that the same is meant, not that the bytes
/// are the same.
fn weaken(headers: &mut HeaderMap) {
    let strong = headers.get(ETAG).and_then(|tag| tag.to_str().ok());
    let strong = strong.filter(|tag| !tag.starts_with("W/"));
    let weak = strong.and_then(|tag| HeaderValue::from_str(&format!("W/{tag}")).ok());
    if let Some(weak) = weak {
        let _strong = headers.insert(ETAG, weak);
    }
}

#[cfg(test)]
mod tests {
    use super::{SHORT, Taking, is_repetitive};
    use crate::Coding;
    use http_body_util::{BodyExt as _, Full};
    use hyper::body::Bytes;
    use hyper::header::{HeaderMap, HeaderName, HeaderValue};
    use hyper::{Response, StatusCode};

    fn headers(said: &[(&'static str, &'static str)]) -> HeaderMap {
        let said = said.iter().map(|&(name, value)| {
            let name = HeaderName::from_static(name);
            (name, HeaderValue::from_static(value))
        });
        said.collect()
    }

    /// A response of `long` bytes that repeat, with `said` headers.
    fn response(
        status: StatusCode,
        said: &[(&'static str, &'static str)],
        long: usize,
    ) -> Response<Full<Bytes>> {
        let mut response = Response::new(Full::new(Bytes::from("a".repeat(long))));
        *response.status_mut() = status;
        *response.headers_mut() = headers(said);
        response
    }

    //= docs/https.md#compression
    //# An answer goes uncompressed to a request with a cookie or an
    //# `authorization` header that another site has the browser make.
    #[test]
    fn what_another_site_may_have_a_user_ask_goes_as_it_is() {
        const SITE: &str = "sec-fetch-site";
        let zstd = Taking::Coded(Coding::Zstandard);
        for (said, taking) in [
            (vec![], zstd),
            (vec![("cookie", "a=1")], Taking::Plain),
            (vec![("authorization", "Bearer 1")], Taking::Plain),
            (vec![("cookie", "a=1"), (SITE, "same-origin")], zstd),
            (vec![("cookie", "a=1"), (SITE, "none")], zstd),
            // Another app's origin is of the same site.
            (vec![("cookie", "a=1"), (SITE, "same-site")], Taking::Plain),
            (vec![("cookie", "a=1"), (SITE, "cross-site")], Taking::Plain),
            (vec![(SITE, "cross-site")], zstd),
        ] {
            let mut all = vec![("accept-encoding", "gzip, br, zstd")];
            all.extend(said);
            assert_eq!(Taking::of(&headers(&all)), taking, "{all:?}");
        }
        let brotli = headers(&[("accept-encoding", "gzip, br")]);
        assert_eq!(Taking::of(&brotli), Taking::Coded(Coding::Brotli));
        assert_eq!(Taking::of(&HeaderMap::new()), Taking::Plain);
    }

    #[tokio::test]
    async fn an_answer_that_repeats_itself_is_sent_in_fewer_bytes() {
        let said = [
            ("content-type", "text/html; charset=utf-8"),
            ("content-length", "1024"),
            ("etag", "\"1\""),
        ];
        let cases = [(Coding::Zstandard, "zstd"), (Coding::Brotli, "br")];
        let cases = cases
            .iter()
            .flat_map(|case| [1024, SHORT + 1].map(|long| (*case, long)));
        for ((coding, name), long) in cases {
            let taking = Taking::Coded(coding);
            let coded = taking.sent(response(StatusCode::OK, &said, long)).await;
            let told = headers(&[
                ("content-type", "text/html; charset=utf-8"),
                ("etag", "W/\"1\""),
                ("vary", "accept-encoding"),
                ("content-encoding", name),
            ]);
            assert_eq!(*coded.headers(), told);
            let body = coded.into_body().collect().await.unwrap().to_bytes();
            assert_eq!(Some(body), coding.coded("a".repeat(long).as_bytes()));
        }
        let weak = [("content-type", "text/css"), ("etag", "W/\"1\"")];
        let taking = Taking::Coded(Coding::Zstandard);
        let still = taking.sent(response(StatusCode::OK, &weak, 1024)).await;
        assert_eq!(still.headers()["etag"], "W/\"1\"");
        let varied = [
            ("content-type", "text/css"),
            ("vary", "Cookie, Accept-Encoding"),
        ];
        let as_it_is = Taking::Plain;
        let once = as_it_is.sent(response(StatusCode::OK, &varied, 1024)).await;
        assert_eq!(*once.headers(), headers(&varied));
        let plain = as_it_is.sent(response(StatusCode::OK, &said, 1024)).await;
        assert_eq!(plain.headers()["vary"], "accept-encoding");
        assert!(!plain.headers().contains_key("content-encoding"));
        assert_eq!(plain.headers()["etag"], "\"1\"");
    }

    #[tokio::test]
    async fn only_a_long_body_leaves_the_thread() {
        for (long, is_at_once) in [(SHORT, true), (SHORT + 1, false)] {
            let body = Bytes::from("a".repeat(long));
            let came = tokio::select! {
                biased;
                _ = super::coded(Coding::Zstandard, body) => true,
                () = std::future::ready(()) => false,
            };
            assert_eq!(came, is_at_once, "{long}");
        }
    }

    //= docs/https.md#compression
    //# goes as the app made it
    #[tokio::test]
    async fn what_is_to_go_as_it_is_does() {
        let text = ("content-type", "text/plain");
        for (status, said, long) in [
            (200, vec![text], 1023),
            (206, vec![text], 1024),
            (
                200,
                vec![text, ("content-range", "bytes 0-1023/2048")],
                1024,
            ),
            (200, vec![text, ("content-encoding", "br")], 1024),
            (
                200,
                vec![text, ("cache-control", "public, no-transform")],
                1024,
            ),
            (200, vec![text, ("content-digest", "sha-256=:AA==:")], 1024),
            (200, vec![("content-type", "image/png")], 1024),
            (200, vec![], 1024),
        ] {
            let status = StatusCode::from_u16(status).unwrap();
            let taking = Taking::Coded(Coding::Zstandard);
            let sent = taking.sent(response(status, &said, long)).await;
            assert_eq!(*sent.headers(), headers(&said), "{said:?}");
            let body = sent.into_body().collect().await.unwrap().to_bytes();
            assert_eq!(body.len(), long);
        }
    }

    #[test]
    fn text_repeats_itself_and_pictures_do_not() {
        for kind in [
            "text/html",
            "Text/HTML; charset=utf-8",
            "application/json",
            "application/ld+json",
            "image/svg+xml",
            "application/wasm",
        ] {
            assert!(is_repetitive(kind), "{kind}");
        }
        for kind in ["", "json", "image/png", "video/json", "application/zip"] {
            assert!(!is_repetitive(kind), "{kind}");
        }
    }
}
