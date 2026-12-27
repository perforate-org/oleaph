//! The forms in which an object lies beside itself: smaller ones, which the
//! server answers with in its place where the browser reads them.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use hyper::header::{ACCEPT_ENCODING, HeaderMap};
use oleaph_coding::{Accepted, Form};
use oleaph_storage::Header;

/// The header by which a browser says which file it could make the one it
/// asks for of: the file's SHA-256 (RFC 9842).
const AVAILABLE_DICTIONARY: &str = "available-dictionary";

/// The forms to answer a request with `headers` with, the one the browser
/// likes most first, of an object that may lie in those that `offered` names
/// too, with commas between. The object itself comes last.
pub(super) fn wanted(offered: &[u8], headers: &HeaderMap) -> Vec<Form> {
    let offered = std::str::from_utf8(offered).unwrap_or_default();
    let mut left: Vec<Form> = dictionary(headers)
        .into_iter()
        .chain([Form::Brotli])
        .filter(|form| {
            let mut names = offered.split(',').map(str::trim);
            names.any(|name| form.coding().is_some_and(|coding| coding.name() == name))
        })
        .collect();
    let accepted = headers.get_all(ACCEPT_ENCODING).into_iter();
    let accepted = Accepted::of(accepted.filter_map(|value| value.to_str().ok()));
    let mut forms = Vec::new();
    for _ in 0..left.len() {
        let Some(best) = accepted.best(left.iter().filter_map(Form::coding)) else {
            break;
        };
        let of_it = |form: &mut Form| form.coding() == Some(best);
        forms.extend(left.extract_if(.., of_it));
    }
    forms.push(Form::Whole);
    forms
}

/// The header that tells a browser of `form`.
pub(super) fn header(form: &Form) -> Option<Header> {
    let coding = form.coding()?;
    Some(("content-encoding".into(), coding.name().into()))
}

/// The header that says what the form of an object that may lie in more than
/// one hangs on.
pub(super) fn varies() -> Header {
    let on = format!("{ACCEPT_ENCODING}, {AVAILABLE_DICTIONARY}");
    ("vary".into(), on.into_bytes())
}

/// What changed since the file that whoever sent `headers` has: the header
/// holds its hash as a structured field holds bytes, `:<base64>:`.
fn dictionary(headers: &HeaderMap) -> Option<Form> {
    let held = headers.get(AVAILABLE_DICTIONARY)?.to_str().ok()?;
    let hash = held.trim().strip_prefix(':')?.strip_suffix(':')?;
    let hash: [u8; 32] = STANDARD.decode(hash).ok()?.try_into().ok()?;
    Some(Form::since_hash(&hash))
}

#[cfg(test)]
mod tests {
    use hyper::header::{ACCEPT_ENCODING, HeaderMap, HeaderName};
    use oleaph_coding::Form;

    use super::{AVAILABLE_DICTIONARY, wanted};

    #[test]
    fn a_form_is_wanted_where_the_object_is_offered_in_it() {
        let has = format!(":{}A=:", "A".repeat(42));
        let headers = HeaderMap::from_iter([
            (ACCEPT_ENCODING, "br, dcz".parse().unwrap()),
            (
                HeaderName::from_static(AVAILABLE_DICTIONARY),
                has.parse().unwrap(),
            ),
        ]);
        let since = || Form::Since("00".repeat(32));
        for (offered, forms) in [
            ("", vec![Form::Whole]),
            ("gzip", vec![Form::Whole]),
            ("br", vec![Form::Brotli, Form::Whole]),
            ("dcz", vec![since(), Form::Whole]),
            ("br, dcz", vec![since(), Form::Brotli, Form::Whole]),
        ] {
            assert_eq!(wanted(offered.as_bytes(), &headers), forms, "{offered}");
        }
    }
}
