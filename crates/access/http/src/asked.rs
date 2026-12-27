//! What a request asks: the call of an app's procedure on a namespace,
//! a search of its passages, a question, or a query.

mod body;
mod domains;
mod hosted;

use std::hash::{Hash as _, Hasher};

use hyper::{HeaderMap, Method, Uri};
use oleaph_client::{Error, Faced, Quality, Search};
use oleaph_edge::target_of;
use oleaph_query::json::Request;
use oleaph_shard::NamespaceId;
use oleaph_storage::{AppName, Call, Face, Shown};
use oleaph_web::{Mounted, Unasked, asked, unescaped_text as text};

pub(crate) use self::body::whole;
pub use self::domains::LISTED;
pub(crate) use self::domains::{Domain, Domains, FORWARDED};
pub use self::hosted::{Hosting, NotHosting};
use crate::answer::Answer;
use crate::fetched::sent;
use crate::signed::{Signing, Witness};
use crate::{Apps, Standing};

/// What a request asks of the namespace it names.
#[derive(Debug, Clone, PartialEq)]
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
    /// A query of its graph.
    Query {
        /// The namespace's name.
        namespace: String,
        /// The query and its parameters.
        request: Request,
    },
}

/// What a path that names no app asks of its namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Named {
    /// `/<namespace>/_search`: a search, by GET.
    Search,
    /// `/<namespace>/_ask`: a question, by POST, the body.
    Ask,
    /// `/<namespace>/_gql`: a query in GQL, by POST, the body.
    Gql,
    /// `/<namespace>/_sql`: a query in SQL, by POST, the body.
    Sql,
}

/// The path's last part that asks for a search: no app is so named, as
/// an app's name starts with a letter.
const SEARCH: &str = "_search";

/// The path's last part that asks a question, as [`SEARCH`].
const ASK: &str = "_ask";

/// The path's last part that asks a query in GQL, as [`SEARCH`].
const GQL: &str = "_gql";

/// The path's last part that asks a query in SQL, as [`SEARCH`].
const SQL: &str = "_sql";

/// How many hits a search asks for unless its query says.
const MOST: u16 = 10;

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
                Named::Gql if method == Method::POST => {
                    queried(namespace, uri, Request::gql(&body))
                }
                Named::Sql if method == Method::POST => {
                    queried(namespace, uri, Request::sql(&body))
                }
                Named::Search | Named::Ask | Named::Gql | Named::Sql => Err(Unasked::Method),
            };
        }
        let target = target_of(uri);
        let (namespace, call) = asked(method.as_str(), target, body)?;
        Ok(Self::Call { namespace, call })
    }
}

/// A request under an app's path, `/<namespace>/<app>/<rest>`, which the
/// app's HTTP handler answers if it has one.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Visit {
    namespace: String,
    shown: Shown,
    /// What it asks for of the app, where it is mounted.
    mounted: Mounted,
}

/// What visits of one app have in common that it likely answers alike: how
/// deep their paths lie, and what those begin with, as `/item/<id>` do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Kind<'visit> {
    app: &'visit AppName,
    begins: &'visit str,
    depth: usize,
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

impl Visit {
    /// The visit `uri` would be of an app with a handler, if its path
    /// names a namespace and an app.
    pub(crate) fn of(uri: &Uri) -> Option<Self> {
        let (namespace, app, mounted) = Mounted::below(target_of(uri))?;
        Some(Self {
            namespace,
            shown: app.into(),
            mounted,
        })
    }

    /// The visit of a request to `uri` at the origin of `shown` of
    /// `namespace` ([`Hosting`]): the app is mounted at
    /// `/`, and asked for the whole path.
    pub(crate) fn hosted(namespace: String, shown: Shown, uri: &Uri) -> Self {
        Self {
            namespace,
            shown,
            mounted: Mounted::hosted(target_of(uri)),
        }
    }

    /// The app it is to.
    pub(crate) const fn app(&self) -> &AppName {
        self.shown.app()
    }

    /// Whether it is to a version kept beside the one its app runs, to try
    /// it.
    pub(crate) const fn tries(&self) -> bool {
        self.shown.edition().is_some()
    }

    /// What stands of the app it visits on `namespace`: the version
    /// installed, and what `keys` of the app's space hold, as `apps` tells
    /// now.
    ///
    /// # Errors
    ///
    /// As [`Apps::standing`].
    pub(crate) async fn standing(
        &self,
        apps: &impl Apps,
        namespace: NamespaceId,
        keys: impl Iterator<Item = &[u8]> + Send,
    ) -> Result<Standing, Error> {
        let space = self.shown.app().space();
        let keys = keys.map(|key| [space.as_slice(), key].concat()).collect();
        apps.standing(namespace, self.shown.app(), keys).await
    }

    /// What `answer`, of the app's handler on `namespace` to a request of
    /// `head`, comes to, once an object it points to stands in it
    /// ([`POINTER`](crate::POINTER)).
    pub(crate) async fn sent<A: Apps>(
        &self,
        apps: &A,
        namespace: NamespaceId,
        head: (&Method, &HeaderMap),
        answer: Answer,
    ) -> Answer {
        sent(
            (apps.objects(namespace), self.shown.app(), apps.now()),
            head,
            answer,
        )
        .await
    }

    /// What it asks the app's handler for: a path and a query.
    pub(crate) fn target(&self) -> &str {
        self.mounted.target()
    }

    /// Tells `hasher` which app of its namespace it visits.
    pub(crate) fn hash_app(&self, hasher: &mut impl Hasher) {
        self.app().hash(hasher);
    }

    /// What kind of thing of the app it asks for.
    pub(crate) fn kind(&self) -> Kind<'_> {
        let target = self.target();
        let path = target.split_once('?').map_or(target, |(path, _)| path);
        let mut parts = path.split('/').filter(|part| !part.is_empty());
        let begins = parts.next().unwrap_or_default();
        Kind {
            app: self.app(),
            begins,
            depth: parts.count(),
        }
    }

    /// The channel `name` of the app it visits on `namespace`, which its
    /// `WebSockets` listen and publish on.
    pub(crate) fn channel(&self, namespace: NamespaceId, name: &str) -> Channel {
        Channel::new(namespace, self.shown.app().clone(), name)
    }

    /// Where the same request goes at the origin `hosting` gives its app:
    /// what the handler is asked for, below it.
    pub(crate) fn moved(&self, hosting: &Hosting) -> String {
        let origin = hosting.origin(&self.namespace, &self.shown);
        format!("{origin}{}", self.mounted.target())
    }

    /// The namespace it is to, as `apps` knows it, and how its app meets
    /// the web there.
    pub(crate) async fn met(&self, apps: &impl Apps) -> Option<(NamespaceId, Faced)> {
        let namespace = apps.namespace(&self.namespace).await?;
        Some((namespace, apps.face(namespace, &self.shown).await))
    }

    /// The call of the app's handler with the request of `method`, with
    /// `headers` and `body`, and [`MOUNTED`](oleaph_web::MOUNTED) in
    /// place of any it has.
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
        let headers = headers
            .iter()
            .map(|(name, value)| (name.as_str().into(), value.as_bytes().to_vec()));
        self.mounted
            .visit(self.shown, method.as_str(), headers, body)
    }

    /// As [`Visit::call`], by whoever `signing` says signed the request, if
    /// anyone, for a namespace that believes `witness` about it.
    ///
    /// # Errors
    ///
    /// As [`Visit::call`].
    pub(crate) fn signed(
        self,
        (method, headers): (&Method, &HeaderMap),
        body: Vec<u8>,
        (signing, witness): (Option<Signing>, Witness),
    ) -> Result<Call, Unasked> {
        let namespace = self.namespace.clone();
        let call = self.call(method, headers, body)?;
        match signing {
            Some(signing) => signing.sign(call, (&namespace, Face::Handler), witness),
            None => Ok(call),
        }
    }
}

/// What a request to `uri` whose body holds `request`, if it does, asks of
/// the graph of `namespace`.
fn queried(namespace: String, uri: &Uri, request: Option<Request>) -> Result<Asked, Unasked> {
    let request = request.filter(|_| uri.query().is_none());
    let request = request.ok_or(Unasked::Malformed)?;
    Ok(Asked::Query { namespace, request })
}

/// The namespace `path` names and what it asks of it, if `path` is
/// `/<namespace>/_search`, or `_ask`, `_gql` or `_sql` in its place.
fn named(path: &str) -> Option<(&str, Named)> {
    let mut parts = path.split('/');
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(""), Some(namespace), Some(SEARCH), None) => Some((namespace, Named::Search)),
        (Some(""), Some(namespace), Some(ASK), None) => Some((namespace, Named::Ask)),
        (Some(""), Some(namespace), Some(GQL), None) => Some((namespace, Named::Gql)),
        (Some(""), Some(namespace), Some(SQL), None) => Some((namespace, Named::Sql)),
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

#[cfg(test)]
mod tests {
    use hyper::{Method, Uri};
    use oleaph_storage::{Access, Call};

    use oleaph_client::{Quality, Search};

    use super::{Asked, MOST, Unasked};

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
            (
                "/notes/_search?q=tea&quality=best",
                "fast, reranked or judged",
            ),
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
}
