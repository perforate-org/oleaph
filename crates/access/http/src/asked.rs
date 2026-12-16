//! What a request asks: the call of an app's procedure on a namespace.

use hyper::{Method, Uri};
use oleaph_storage::{Access, AppName, Call};

/// The call a request asks for, on the namespace it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Asked {
    namespace: String,
    call: Call,
}

/// Why a request asks for no call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unasked {
    /// Its path is not `/<namespace>/<app>/<procedure>` of a well-named
    /// app.
    Unnamed,
    /// Its query holds a field other than `key` and `arg`, or one that
    /// does not percent-decode.
    Malformed,
    /// Its method is neither a query's nor an update's.
    Method,
}

impl Asked {
    /// What a request of `method` to `uri` with `body` asks for.
    ///
    /// # Errors
    ///
    /// As [`Unasked`] says.
    pub(crate) fn new(method: &Method, uri: &Uri, body: Vec<u8>) -> Result<Self, Unasked> {
        let access = access(method)?;
        let mut path = uri.path().split('/');
        let (Some(""), Some(namespace), Some(app), Some(procedure), None) = (
            path.next(),
            path.next(),
            path.next(),
            path.next(),
            path.next(),
        ) else {
            return Err(Unasked::Unnamed);
        };
        let namespace = text(namespace).ok_or(Unasked::Unnamed)?;
        let app: AppName = text(app)
            .and_then(|app| app.parse().ok())
            .ok_or(Unasked::Unnamed)?;
        let procedure = unescaped(procedure).ok_or(Unasked::Unnamed)?;
        let (prefixes, mut args) = fields(uri.query().unwrap_or_default())?;
        if !body.is_empty() {
            args.push(body);
        }
        Ok(Self {
            namespace,
            call: Call::app(app, procedure, prefixes, args).with_access(access),
        })
    }

    /// The namespace it names, and the call.
    pub(crate) fn into_parts(self) -> (String, Call) {
        (self.namespace, self.call)
    }
}

/// The prefixes a query declares and the arguments it gives.
type Fields = (Vec<Vec<u8>>, Vec<Vec<u8>>);

/// What a request of `method` may do: a query only reads.
fn access(method: &Method) -> Result<Access, Unasked> {
    if method == Method::GET {
        Ok(Access::Read)
    } else if [Method::POST, Method::PUT, Method::PATCH, Method::DELETE].contains(method) {
        Ok(Access::Write)
    } else {
        Err(Unasked::Method)
    }
}

/// The prefixes and the arguments `query` gives, each in its order.
fn fields(query: &str) -> Result<Fields, Unasked> {
    let mut prefixes = Vec::new();
    let mut args = Vec::new();
    for field in query.split('&').filter(|field| !field.is_empty()) {
        let (name, value) = field.split_once('=').unwrap_or((field, ""));
        let value = unescaped(value).ok_or(Unasked::Malformed)?;
        match name {
            "key" => prefixes.push(value),
            "arg" => args.push(value),
            _ => return Err(Unasked::Malformed),
        }
    }
    Ok((prefixes, args))
}

/// `escaped` percent-decoded, as UTF-8.
fn text(escaped: &str) -> Option<String> {
    String::from_utf8(unescaped(escaped)?).ok()
}

/// `escaped` with each `%` and the two hex digits after it made the byte
/// they spell: `None` when a `%` is not followed by two.
fn unescaped(escaped: &str) -> Option<Vec<u8>> {
    let mut bytes = escaped.bytes();
    let mut out = Vec::with_capacity(escaped.len());
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let digits = [bytes.next()?, bytes.next()?];
            let digits = std::str::from_utf8(&digits).ok()?;
            if !digits.bytes().all(|digit| digit.is_ascii_hexdigit()) {
                return None;
            }
            out.push(u8::from_str_radix(digits, 16).ok()?);
        } else {
            out.push(byte);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use hyper::{Method, Uri};
    use oleaph_storage::{Access, Call};

    use super::{Asked, Unasked, unescaped};

    fn asked(method: &Method, uri: &'static str, body: &[u8]) -> Result<Asked, Unasked> {
        Asked::new(method, &Uri::from_static(uri), body.to_vec())
    }

    fn shop(prefixes: &[&[u8]], args: &[&[u8]]) -> Call {
        Call::app(
            "shop".parse().unwrap(),
            b"buy".to_vec(),
            prefixes.iter().map(|prefix| prefix.to_vec()).collect(),
            args.iter().map(|arg| arg.to_vec()).collect(),
        )
    }

    #[test]
    fn a_get_asks_for_a_query_and_a_post_for_an_update() {
        let got = asked(&Method::GET, "/games/shop/buy?key=p%2F1&arg=10", b"").unwrap();
        assert_eq!(
            got.into_parts(),
            (
                "games".to_owned(),
                shop(&[b"p/1"], &[b"10"]).with_access(Access::Read)
            )
        );
        let posted = asked(&Method::POST, "/games/shop/buy?key=a&key=b", b"{}").unwrap();
        assert_eq!(
            posted.into_parts(),
            ("games".to_owned(), shop(&[b"a", b"b"], &[b"{}"])),
            "the body is the last argument"
        );
        let bare = asked(&Method::DELETE, "/games/shop/buy", b"").unwrap();
        assert_eq!(bare.into_parts().1, shop(&[], &[]), "no query");
    }

    #[test]
    fn a_request_of_another_form_asks_for_nothing() {
        for (method, uri, why, unasked) in [
            (Method::GET, "/games/shop", "short", Unasked::Unnamed),
            (
                Method::GET,
                "/games/shop/buy/more",
                "long",
                Unasked::Unnamed,
            ),
            (
                Method::GET,
                "/games/Shop!/buy",
                "a bad app",
                Unasked::Unnamed,
            ),
            (
                Method::GET,
                "/g%ZZ/shop/buy",
                "bad escape",
                Unasked::Unnamed,
            ),
            (
                Method::GET,
                "/games/shop/buy?prefix=a",
                "field",
                Unasked::Malformed,
            ),
            (
                Method::GET,
                "/games/shop/buy?key=%4",
                "cut",
                Unasked::Malformed,
            ),
            (Method::HEAD, "/games/shop/buy", "method", Unasked::Method),
        ] {
            assert_eq!(asked(&method, uri, b""), Err(unasked), "{why}");
        }
    }

    #[test]
    fn escapes_spell_bytes() {
        assert_eq!(unescaped("a%00b%fF+"), Some(b"a\0b\xff+".to_vec()));
        assert_eq!(unescaped("%+1"), None);
        assert_eq!(unescaped("%"), None);
    }
}
