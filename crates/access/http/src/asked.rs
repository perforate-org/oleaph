//! What a request asks: the call of an app's procedure on a namespace,
//! or a search of its passages.

use hyper::{Method, Uri};
use oleaph_client::Search;
use oleaph_storage::{Access, AppName, Call};

/// What a request asks of the namespace it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Asked {
    /// A call of an app's procedure.
    Call {
        /// The namespace's name.
        namespace: String,
        /// The call.
        call: Call,
    },
    /// A search of the namespace's passages.
    Search {
        /// The namespace's name.
        namespace: String,
        /// The search.
        search: Search,
    },
}

/// The path's last part that asks for a search: no app is so named, as
/// an app's name starts with a letter.
const SEARCH: &str = "_search";

/// How many hits a search asks for unless its query says.
const MOST: u16 = 10;

/// Why a request asks for no call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unasked {
    /// Its path is not `/<namespace>/<app>/<procedure>` of a well-named
    /// app.
    Unnamed,
    /// Its query holds a field other than `key` and `arg` (`q` and
    /// `most` for a search), or one that does not decode.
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
        if let Some(namespace) = searched(uri.path()) {
            if method != Method::GET {
                return Err(Unasked::Method);
            }
            return Ok(Self::Search {
                namespace: text(namespace).ok_or(Unasked::Unnamed)?,
                search: search(uri.query().unwrap_or_default())?,
            });
        }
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
        Ok(Self::Call {
            namespace,
            call: Call::app(app, procedure, prefixes, args).with_access(access),
        })
    }
}

/// The namespace `path` asks to search, if it is `/<namespace>/_search`.
fn searched(path: &str) -> Option<&str> {
    let mut parts = path.split('/');
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(""), Some(namespace), Some(SEARCH), None) => Some(namespace),
        _ => None,
    }
}

/// The search `query` asks for: its `q`, and its `most` or [`MOST`].
fn search(query: &str) -> Result<Search, Unasked> {
    let mut asked = None;
    let mut most = MOST;
    for field in query.split('&').filter(|field| !field.is_empty()) {
        let (name, value) = field.split_once('=').unwrap_or((field, ""));
        // A form writes its spaces as `+`.
        let value = text(&value.replace('+', " ")).ok_or(Unasked::Malformed)?;
        match name {
            "q" => asked = Some(value),
            "most" => most = value.parse().map_err(|_| Unasked::Malformed)?,
            _ => return Err(Unasked::Malformed),
        }
    }
    asked
        .map(|asked| Search::new(asked, most))
        .ok_or(Unasked::Malformed)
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

    use oleaph_client::Search;

    use super::{Asked, MOST, Unasked, unescaped};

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

    fn called(namespace: &str, call: Call) -> Asked {
        Asked::Call {
            namespace: namespace.to_owned(),
            call,
        }
    }

    #[test]
    fn a_get_asks_for_a_query_and_a_post_for_an_update() {
        let got = asked(&Method::GET, "/games/shop/buy?key=p%2F1&arg=10", b"");
        assert_eq!(
            got,
            Ok(called(
                "games",
                shop(&[b"p/1"], &[b"10"]).with_access(Access::Read)
            ))
        );
        let posted = asked(&Method::POST, "/games/shop/buy?key=a&key=b", b"{}");
        assert_eq!(
            posted,
            Ok(called("games", shop(&[b"a", b"b"], &[b"{}"]))),
            "the body is the last argument"
        );
        let bare = asked(&Method::DELETE, "/games/shop/buy", b"");
        assert_eq!(bare, Ok(called("games", shop(&[], &[]))), "no query");
    }

    #[test]
    fn a_get_of_search_asks_for_a_search() {
        let searched = |namespace: &str, query: &str, most| Asked::Search {
            namespace: namespace.to_owned(),
            search: Search::new(query, most),
        };
        assert_eq!(
            asked(&Method::GET, "/notes/_search?q=green+tea%21&most=3", b""),
            Ok(searched("notes", "green tea!", 3))
        );
        assert_eq!(
            asked(&Method::GET, "/notes/_search?q=tea", b""),
            Ok(searched("notes", "tea", MOST)),
            "ten unless asked"
        );
        for (uri, why) in [
            ("/notes/_search", "no q"),
            ("/notes/_search?q=tea&most=many", "most is a number"),
            ("/notes/_search?q=tea&key=a", "another field"),
            ("/notes/_search?q=%FF", "not UTF-8"),
        ] {
            assert_eq!(
                asked(&Method::GET, uri, b""),
                Err(Unasked::Malformed),
                "{why}"
            );
        }
        assert_eq!(
            asked(&Method::POST, "/notes/_search?q=tea", b""),
            Err(Unasked::Method),
            "a search only reads"
        );
        assert_eq!(
            asked(&Method::GET, "/no%ZZ/_search?q=tea", b""),
            Err(Unasked::Unnamed),
            "a bad name"
        );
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
