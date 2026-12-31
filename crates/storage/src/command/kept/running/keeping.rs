//! What a handler's response says of whether the page it carries may be
//! kept and served again.

use std::fmt::Write as _;

use crate::command::body::Digest;
use crate::command::outcall::{Header, Response};

/// The header that says how long caches on the server's side may keep a
/// response (RFC 9213): `max-age`, and `stale-while-revalidate`.
pub const CDN_CACHE_CONTROL: &str = "cdn-cache-control";

/// The header by which a handler has a node keep its response while keys
/// of the app hold the values it names.
///
/// Its value lists, separated by commas, `<key>=<value>`, or `<key>` of a
/// key that holds none: the key within the app's area, both in unpadded
/// base64url; or it is [`KEPT_WHILE_READ`].
pub const KEPT_WHILE: &str = "oleaph-kept-while";

/// What [`KEPT_WHILE`] holds for a response that is to be kept while nothing
/// changes that the handler read for it.
pub const KEPT_WHILE_READ: &str = "*";

/// The header that tells which version of an app gave a response that may
/// be kept: the digest of its body, as [`drawn_by`] writes it.
///
/// The shard that ran the handler sets it, in place of any the handler set.
pub const DRAWN_BY: &str = "oleaph-drawn-by";

/// `digest` as [`DRAWN_BY`] holds it: in hexadecimal.
#[must_use]
pub fn drawn_by(digest: Digest) -> String {
    let mut drawn = String::new();
    for byte in digest.bytes() {
        // Writing to a string does not fail.
        let _written = write!(drawn, "{byte:02x}");
    }
    drawn
}

/// `response` as the version of an app whose body is of `digest` gave it: it
/// says so if it may be kept.
pub(super) fn given_by(response: Response, digest: Digest) -> Response {
    let named = |header: &Header, name: &str| header.0.eq_ignore_ascii_case(name);
    let (status, mut headers, body) = response.into_parts();
    headers.retain(|header| !named(header, DRAWN_BY));
    let says = |header| named(header, CDN_CACHE_CONTROL) || named(header, KEPT_WHILE);
    if headers.iter().any(says) {
        let drawn = drawn_by(digest).into_bytes();
        headers.push((DRAWN_BY.into(), drawn));
    }
    Response::new(status, headers, body)
}

#[cfg(test)]
mod tests {
    use super::{CDN_CACHE_CONTROL, DRAWN_BY, Digest, KEPT_WHILE, Response, drawn_by, given_by};

    /// The headers of a response with `headers` once the version of
    /// `digest` gave it.
    fn given(headers: &[(&str, &str)], digest: Digest) -> Vec<(String, String)> {
        let owned = headers
            .iter()
            .map(|(name, value)| ((*name).into(), value.as_bytes().to_vec()));
        let response = Response::new(200, owned.collect(), b"page".to_vec());
        let (status, given, body) = given_by(response, digest).into_parts();
        assert_eq!((status, body), (200, b"page".to_vec()));
        let text = |value| String::from_utf8(value).unwrap();
        given
            .into_iter()
            .map(|(name, value)| (name.to_string(), text(value)))
            .collect()
    }

    #[test]
    fn a_response_that_may_be_kept_says_which_version_gave_it() {
        let digest = Digest::new([0xa7; 20]);
        assert_eq!(drawn_by(digest), "a7".repeat(20));
        for says in [CDN_CACHE_CONTROL, KEPT_WHILE, "CDN-Cache-Control"] {
            let headers = given(&[(says, "max-age=1"), ("Oleaph-Drawn-By", "me")], digest);
            let expected = [(says, "max-age=1"), (DRAWN_BY, &"a7".repeat(20))];
            let expected = expected.map(|(name, value)| (name.to_owned(), value.to_owned()));
            assert_eq!(headers, expected);
        }
        let plain = given(&[("x", "y"), (DRAWN_BY, "me")], digest);
        assert_eq!(plain, [("x".to_owned(), "y".to_owned())]);
    }
}
