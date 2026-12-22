//! What a request asks: the call of an app's procedure on a namespace,
//! a search of its passages, or a question.

use hyper::{HeaderMap, Method, Uri};
use oleaph_client::{Quality, Search};
use oleaph_shard::NamespaceId;
use oleaph_storage::{Access, AppName, Call, Face, Incoming};

use crate::{Apps, Hosting};

use crate::signed::Signing;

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
        /// How it ranks what it finds.
        quality: Quality,
    },
    /// A question in words about what the namespace holds.
    Ask {
        /// The namespace's name.
        namespace: String,
        /// The question.
        question: String,
        /// How a search for it ranks what it finds.
        quality: Quality,
    },
}

/// What a path that names no app asks of its namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Named {
    /// `/<namespace>/_search`: a search, by GET.
    Search,
    /// `/<namespace>/_ask`: a question, by POST, the body.
    Ask,
}

/// The path's last part that asks for a search: no app is so named, as
/// an app's name starts with a letter.
const SEARCH: &str = "_search";

/// The path's last part that asks a question, as [`SEARCH`].
const ASK: &str = "_ask";

/// How many hits a search asks for unless its query says.
const MOST: u16 = 10;

/// Why a request asks for no call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unasked {
    /// Its path is not `/<namespace>/<app>/<procedure>` of a well-named
    /// app.
    Unnamed,
    /// Its query holds a field other than `key` and `arg` (`q`, `most`
    /// and `quality` for a search, `quality` for a question), or one that
    /// does not decode; or a question's body is empty or not UTF-8.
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
        if let Some((namespace, named)) = named(uri.path()) {
            let namespace = text(namespace).ok_or(Unasked::Unnamed)?;
            return match named {
                Named::Search if method == Method::GET => {
                    let (search, quality) = search(uri.query().unwrap_or_default())?;
                    Ok(Self::Search {
                        namespace,
                        search,
                        quality,
                    })
                }
                Named::Ask if method == Method::POST => Ok(Self::Ask {
                    namespace,
                    question: String::from_utf8(body)
                        .ok()
                        .filter(|question| !question.trim().is_empty())
                        .ok_or(Unasked::Malformed)?,
                    quality: ranked(uri.query().unwrap_or_default())?,
                }),
                Named::Search | Named::Ask => Err(Unasked::Method),
            };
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
        let Fields {
            prefixes,
            shared,
            mut args,
        } = fields(uri.query().unwrap_or_default())?;
        if !body.is_empty() {
            args.push(body);
        }
        Ok(Self::Call {
            namespace,
            call: Call::app(app, procedure, prefixes, args)
                .with_shared(shared)
                .with_access(access),
        })
    }

    /// What it asks, of a request of `method` that `signing` says who
    /// made: a call by the signer, if it is one.
    pub(crate) fn signed(self, signing: Option<Signing>, method: &Method) -> Self {
        match (self, signing) {
            (Self::Call { namespace, call }, Some(signing)) => Self::Call {
                namespace,
                call: signing.sign(call, method),
            },
            (asked, _) => asked,
        }
    }
}

/// A request under an app's path, `/<namespace>/<app>/<rest>`, which the
/// app's HTTP handler answers if it has one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Visit {
    namespace: String,
    app: AppName,
    /// Where the app is mounted, `/<namespace>/<app>` as the path spells
    /// it: the handler is told in [`MOUNTED`].
    mount: String,
    /// What the handler is asked for: `/<rest>`, and the query.
    target: String,
}

/// A channel of one app, as a namespace installed it: no other app's
/// connections hear it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Channel {
    namespace: NamespaceId,
    app: AppName,
    name: Box<str>,
}

impl Channel {
    /// The channel `name` of `app`, as `namespace` installed it.
    pub(crate) fn new(namespace: NamespaceId, app: AppName, name: &str) -> Self {
        Self {
            namespace,
            app,
            name: name.into(),
        }
    }

    /// The namespace that installed its app.
    pub(crate) const fn namespace(&self) -> NamespaceId {
        self.namespace
    }

    /// The channel as nodes name it to each other: the namespace, four
    /// bytes little-endian, the app's name, length prefixed the same way,
    /// then the channel's name.
    pub(crate) fn encode(&self) -> Vec<u8> {
        let app = self.app.as_str().as_bytes();
        let mut encoded =
            Vec::with_capacity(app.len().saturating_add(self.name.len()).saturating_add(8));
        encoded.extend_from_slice(&self.namespace.get().to_le_bytes());
        // An app's name is short, far from four bytes of length.
        let length = u32::try_from(app.len()).unwrap_or(u32::MAX);
        encoded.extend_from_slice(&length.to_le_bytes());
        encoded.extend_from_slice(app);
        encoded.extend_from_slice(self.name.as_bytes());
        encoded
    }

    /// The channel `encoded` names, if it names one.
    pub(crate) fn decode(encoded: &[u8]) -> Option<Self> {
        let (namespace, rest) = encoded.split_first_chunk::<4>()?;
        let (length, rest) = rest.split_first_chunk::<4>()?;
        let length = usize::try_from(u32::from_le_bytes(*length)).ok()?;
        let (app, name) = rest.split_at_checked(length)?;
        Some(Self {
            namespace: NamespaceId::new(u32::from_le_bytes(*namespace)),
            app: std::str::from_utf8(app).ok()?.parse().ok()?,
            name: std::str::from_utf8(name).ok()?.into(),
        })
    }
}

/// The header that tells an app's handler where the node mounts it.
///
/// Its value is `/<namespace>/<app>`, as a reverse proxy tells an app
/// below a path: what the handler sees of a request's path lies under it,
/// and a page the handler serves links there. The node sets it, in place
/// of any the client sent.
pub const MOUNTED: &str = "x-forwarded-prefix";

impl Visit {
    /// The visit `uri` would be of an app with a handler, if its path
    /// names a namespace and an app.
    pub(crate) fn of(uri: &Uri) -> Option<Self> {
        let mut path = uri.path().splitn(4, '/');
        let (Some(""), Some(namespace), Some(app)) = (path.next(), path.next(), path.next()) else {
            return None;
        };
        let mount = format!("/{namespace}/{app}");
        let namespace = text(namespace)?;
        let app: AppName = text(app)?.parse().ok()?;
        let rest = path.next().unwrap_or_default();
        let target = uri
            .query()
            .map_or_else(|| format!("/{rest}"), |query| format!("/{rest}?{query}"));
        Some(Self {
            namespace,
            app,
            mount,
            target,
        })
    }

    /// The visit of a request to `uri` at the origin of the app `app` of
    /// `namespace` ([`Hosting`](crate::Hosting)): the app is mounted at
    /// `/`, and asked for the whole path.
    pub(crate) fn hosted(namespace: String, app: AppName, uri: &Uri) -> Self {
        let target = uri.path_and_query().map_or("/", |target| target.as_str());
        Self {
            namespace,
            app,
            mount: "/".to_owned(),
            target: target.to_owned(),
        }
    }

    /// The channel `name` of the app it visits on `namespace`, which its
    /// `WebSockets` listen and publish on.
    pub(crate) fn channel(&self, namespace: NamespaceId, name: &str) -> Channel {
        Channel::new(namespace, self.app.clone(), name)
    }

    /// Where the same request goes at the origin `hosting` gives its app:
    /// what the handler is asked for, below it.
    pub(crate) fn moved(&self, hosting: &Hosting) -> String {
        format!(
            "{}{}",
            hosting.origin(&self.namespace, &self.app),
            self.target
        )
    }

    /// The namespace it is to, as `apps` knows it, if its app answers
    /// with an HTTP handler there.
    pub(crate) async fn handled(&self, apps: &impl Apps) -> Option<NamespaceId> {
        let namespace = apps.namespace(&self.namespace).await?;
        (apps.face(namespace, &self.app).await == Face::Handler).then_some(namespace)
    }

    /// The call of the app's handler with the request of `method`, with
    /// `headers` and `body`, and [`MOUNTED`] in place of any it has.
    ///
    /// # Errors
    ///
    /// [`Unasked::Method`] for a method an app's handler is not asked
    /// with; [`Unasked::Malformed`] when the request is too large to call
    /// with.
    pub(crate) fn call(
        self,
        method: &Method,
        headers: &HeaderMap,
        body: Vec<u8>,
    ) -> Result<Call, Unasked> {
        let method = method.as_str().parse().map_err(|_| Unasked::Method)?;
        let headers = headers
            .iter()
            .filter(|(name, _)| name.as_str() != MOUNTED)
            .map(|(name, value)| (name.as_str().into(), value.as_bytes().to_vec()))
            .chain([(MOUNTED.into(), self.mount.into_bytes())])
            .collect();
        let incoming = Incoming::new(method, &self.target, headers, body);
        Call::web(self.app, &incoming).map_err(|_| Unasked::Malformed)
    }
}

/// The namespace `path` names and what it asks of it, if `path` is
/// `/<namespace>/_search` or `/<namespace>/_ask`.
fn named(path: &str) -> Option<(&str, Named)> {
    let mut parts = path.split('/');
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(""), Some(namespace), Some(SEARCH), None) => Some((namespace, Named::Search)),
        (Some(""), Some(namespace), Some(ASK), None) => Some((namespace, Named::Ask)),
        _ => None,
    }
}

/// The search `query` asks for: its `q`, its `most` or [`MOST`], and its
/// `quality` or [`Quality::Declared`].
fn search(query: &str) -> Result<(Search, Quality), Unasked> {
    let mut asked = None;
    let mut most = MOST;
    let mut quality = Quality::Declared;
    for (name, value) in form(query) {
        let value = value?;
        match name {
            "q" => asked = Some(value),
            "most" => most = value.parse().map_err(|_| Unasked::Malformed)?,
            "quality" => quality = value.parse().map_err(|_| Unasked::Malformed)?,
            _ => return Err(Unasked::Malformed),
        }
    }
    asked
        .map(|asked| (Search::new(asked, most), quality))
        .ok_or(Unasked::Malformed)
}

/// How a question's `query` asks a search for it to rank: its `quality`
/// or [`Quality::Declared`].
fn ranked(query: &str) -> Result<Quality, Unasked> {
    let mut quality = Quality::Declared;
    for (name, value) in form(query) {
        match name {
            "quality" => quality = value?.parse().map_err(|_| Unasked::Malformed)?,
            _ => return Err(Unasked::Malformed),
        }
    }
    Ok(quality)
}

/// The fields of a form's `query`, each name with its value decoded.
fn form(query: &str) -> impl Iterator<Item = (&str, Result<String, Unasked>)> {
    query
        .split('&')
        .filter(|field| !field.is_empty())
        .map(|field| {
            let (name, value) = field.split_once('=').unwrap_or((field, ""));
            // A form writes its spaces as `+`.
            (
                name,
                text(&value.replace('+', " ")).ok_or(Unasked::Malformed),
            )
        })
}

/// The prefixes a query declares, within the app's space and outside it,
/// and the arguments it gives.
struct Fields {
    prefixes: Vec<Vec<u8>>,
    shared: Vec<Vec<u8>>,
    args: Vec<Vec<u8>>,
}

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
    let mut shared = Vec::new();
    let mut args = Vec::new();
    for field in query.split('&').filter(|field| !field.is_empty()) {
        let (name, value) = field.split_once('=').unwrap_or((field, ""));
        let value = unescaped(value).ok_or(Unasked::Malformed)?;
        match name {
            "key" => prefixes.push(value),
            "shared" => shared.push(value),
            "arg" => args.push(value),
            _ => return Err(Unasked::Malformed),
        }
    }
    Ok(Fields {
        prefixes,
        shared,
        args,
    })
}

/// `escaped` percent-decoded, as UTF-8.
pub(crate) fn text(escaped: &str) -> Option<String> {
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

    use oleaph_client::{Quality, Search};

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
        let shared = asked(&Method::POST, "/games/shop/buy?shared=users%2F&key=a", b"");
        assert_eq!(
            shared,
            Ok(called(
                "games",
                shop(&[b"a"], &[]).with_shared(vec![b"users/".to_vec()])
            )),
            "keys outside the app's space"
        );
    }

    #[test]
    fn a_get_of_search_asks_for_a_search() {
        let searched = |namespace: &str, query: &str, most| Asked::Search {
            namespace: namespace.to_owned(),
            search: Search::new(query, most),
            quality: Quality::Declared,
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
        assert_eq!(
            asked(&Method::GET, "/notes/_search?quality=judged&q=tea", b""),
            Ok(Asked::Search {
                namespace: "notes".to_owned(),
                search: Search::new("tea", MOST),
                quality: Quality::Judged,
            })
        );
        for (uri, why) in [
            ("/notes/_search", "no q"),
            ("/notes/_search?q=tea&most=many", "most is a number"),
            ("/notes/_search?q=tea&quality=best", "fast or judged"),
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
    fn a_post_to_ask_asks_its_body() {
        assert_eq!(
            asked(&Method::POST, "/notes/_ask", "緑茶の淹れ方は？".as_bytes()),
            Ok(Asked::Ask {
                namespace: "notes".to_owned(),
                question: "緑茶の淹れ方は？".to_owned(),
                quality: Quality::Declared,
            })
        );
        assert_eq!(
            asked(&Method::POST, "/notes/_ask?quality=judged", b"tea?"),
            Ok(Asked::Ask {
                namespace: "notes".to_owned(),
                question: "tea?".to_owned(),
                quality: Quality::Judged,
            })
        );
        for uri in ["/notes/_ask?quality=best", "/notes/_ask?most=3"] {
            assert_eq!(
                asked(&Method::POST, uri, b"tea?"),
                Err(Unasked::Malformed),
                "{uri}"
            );
        }
        for (body, why) in [
            (b"".as_slice(), "no question"),
            (b"  ", "blank"),
            (b"\xFF", "not UTF-8"),
        ] {
            assert_eq!(
                asked(&Method::POST, "/notes/_ask", body),
                Err(Unasked::Malformed),
                "{why}"
            );
        }
        assert_eq!(
            asked(&Method::GET, "/notes/_ask", b"tea?"),
            Err(Unasked::Method),
            "a question is posted"
        );
        assert_eq!(
            asked(&Method::POST, "/no%ZZ/_ask", b"tea?"),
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
