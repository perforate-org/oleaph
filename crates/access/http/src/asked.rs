//! What a request asks: the call of an app's procedure on a space,
//! a search of its passages, a question, or a query.

mod domains;
pub(crate) mod earlier;
mod hosted;
pub(crate) mod leaving;
mod names;
pub(crate) mod numbered;
pub(crate) mod rates;
mod visitor;

use std::hash::{Hash as _, Hasher};

use hyper::{HeaderMap, Method, Uri};
use oleaph_client::{Error, Faced, Quality, Search};
use oleaph_crypto::Principal;
use oleaph_doors::Network;
use oleaph_edge::target_of;
use oleaph_query::json::Request;
use oleaph_shard::SpaceId;
use oleaph_storage::{AppName, Call, Edition, Face, Shown};
use oleaph_web::{Mounted, Unasked, asked, unescaped_text as text};

pub use self::domains::LISTED;
pub(crate) use self::domains::{Domain, Domains, FORWARDED};
pub use self::hosted::{Hosting, NotHosting};
pub use self::names::Names;
use self::rates::Wish;
use self::visitor::Visitor;
pub(crate) use self::visitor::{Greeting, person};
use crate::answer::Answer;
use crate::fetched::sent;
use crate::signed::{Signing, Witness};
use crate::{Apps, Standing};

/// What a request asks of the space it names.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Asked {
    /// A call of an app's procedure.
    Call {
        /// The space's name.
        space: String,
        /// The call.
        call: Call,
    },
    /// A search of the space's passages.
    Search {
        /// The space's name.
        space: String,
        /// The search.
        search: Search,
        /// How it ranks what it finds.
        quality: Quality,
    },
    /// A question in words about what the space holds.
    Ask {
        /// The space's name.
        space: String,
        /// The question.
        question: String,
        /// How a search for it ranks what it finds.
        quality: Quality,
    },
    /// A query of its graph.
    Query {
        /// The space's name.
        space: String,
        /// The query and its parameters.
        request: Request,
    },
}

/// What a path that names no app asks of its space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Named {
    /// `/<space>/_search`: a search, by GET.
    Search,
    /// `/<space>/_ask`: a question, by POST, the body.
    Ask,
    /// `/<space>/_gql`: a query in GQL, by POST, the body.
    Gql,
    /// `/<space>/_sql`: a query in SQL, by POST, the body.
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
        if let Some((space, named)) = named(uri.path()) {
            let space = text(space).ok_or(Unasked::Unnamed)?;
            return match named {
                Named::Search if method == Method::GET => {
                    let (search, quality) = search(uri.query().unwrap_or_default())?;
                    Ok(Self::Search {
                        space,
                        search,
                        quality,
                    })
                }
                Named::Ask if method == Method::POST => Ok(Self::Ask {
                    space,
                    question: String::from_utf8(body)
                        .ok()
                        .filter(|question| !question.trim().is_empty())
                        .ok_or(Unasked::Malformed)?,
                    quality: ranked(uri.query().unwrap_or_default())?,
                }),
                Named::Gql if method == Method::POST => queried(space, uri, Request::gql(&body)),
                Named::Sql if method == Method::POST => queried(space, uri, Request::sql(&body)),
                Named::Search | Named::Ask | Named::Gql | Named::Sql => Err(Unasked::Method),
            };
        }
        let target = target_of(uri);
        let (space, call) = asked(method.as_str(), target, body)?;
        Ok(Self::Call { space, call })
    }
}

/// A request under an app's path, `/<space>/<app>/<rest>`, which the
/// app's HTTP handler answers if it has one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Visit {
    space: String,
    shown: Shown,
    /// What it asks for of the app, where it is mounted.
    mounted: Mounted,
    visitor: Visitor,
}

/// What visits of one app have in common that it likely answers alike: how
/// deep their paths lie, and what those begin with, as `/item/<id>` do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Kind<'visit> {
    app: &'visit AppName,
    begins: &'visit str,
    depth: usize,
}

/// A channel of one app, as a space installed it: no other app's
/// connections hear it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Channel {
    space: SpaceId,
    app: AppName,
    name: Box<str>,
}

impl Channel {
    /// The channel `name` of `app`, as `space` installed it.
    pub(crate) fn new(space: SpaceId, app: AppName, name: &str) -> Self {
        Self {
            space,
            app,
            name: name.into(),
        }
    }

    /// The channel of its name of the same app of `space`.
    pub(crate) fn of(self, space: SpaceId) -> Self {
        Self { space, ..self }
    }

    /// The space that installed its app.
    pub(crate) const fn space(&self) -> SpaceId {
        self.space
    }

    /// The channel as nodes name it to each other: the space, four
    /// bytes little-endian, the app's name, length prefixed the same way,
    /// then the channel's name.
    pub(crate) fn encode(&self) -> Vec<u8> {
        let app = self.app.as_str().as_bytes();
        let mut encoded =
            Vec::with_capacity(app.len().saturating_add(self.name.len()).saturating_add(8));
        encoded.extend_from_slice(&self.space.get().to_le_bytes());
        // An app's name is short, far from four bytes of length.
        let length = u32::try_from(app.len()).unwrap_or(u32::MAX);
        encoded.extend_from_slice(&length.to_le_bytes());
        encoded.extend_from_slice(app);
        encoded.extend_from_slice(self.name.as_bytes());
        encoded
    }

    /// The channel `encoded` names, if it names one.
    pub(crate) fn decode(encoded: &[u8]) -> Option<Self> {
        let (space, rest) = encoded.split_first_chunk::<4>()?;
        let (length, rest) = rest.split_first_chunk::<4>()?;
        let length = usize::try_from(u32::from_le_bytes(*length)).ok()?;
        let (app, name) = rest.split_at_checked(length)?;
        Some(Self {
            space: SpaceId::new(u32::from_le_bytes(*space)),
            app: std::str::from_utf8(app).ok()?.parse().ok()?,
            name: std::str::from_utf8(name).ok()?.into(),
        })
    }
}

impl Visit {
    /// The visit `uri` would be of an app with a handler, if its path
    /// names a space and an app.
    pub(crate) fn of(uri: &Uri) -> Option<Self> {
        let (space, app, mounted) = Mounted::below(target_of(uri))?;
        Some(Self {
            space,
            shown: app.into(),
            mounted,
            visitor: Visitor::default(),
        })
    }

    /// The visit of a request to `uri` at the origin of `shown` of
    /// `space` ([`Hosting`]): the app is mounted at
    /// `/`, and asked for the whole path.
    pub(crate) fn hosted(space: String, shown: Shown, uri: &Uri) -> Self {
        Self {
            space,
            shown,
            mounted: Mounted::hosted(target_of(uri)),
            visitor: Visitor::default(),
        }
    }

    /// The same visit, of whoever sent `headers`, signed by `signer` if
    /// anyone, to `space`, where its app is `faced`; how the version they get
    /// meets the web; and the name they are given if they had none.
    pub(crate) async fn come(
        self,
        apps: &impl Apps,
        (space, faced): (SpaceId, Faced),
        (headers, signer): (&HeaderMap, Option<&Principal>),
    ) -> (Self, Faced, Option<Greeting>) {
        if self.tries() {
            return (self, faced, None);
        }
        let (visitor, greeting) = Visitor::of(apps, (space, self.app()), headers, signer).await;
        let faced = match visitor.given() {
            Some(edition) => apps.face(space, &self.beside(edition).shown).await,
            None => faced,
        };
        (Self { visitor, ..self }, faced, greeting)
    }

    /// The version that whoever it is of gets while others get another, as far
    /// as the server knows.
    pub(crate) const fn given(&self) -> Option<Edition> {
        self.visitor.given()
    }

    /// The space it is to, as the request calls it.
    pub(crate) fn space(&self) -> &str {
        &self.space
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

    /// What stands of the app it visits on `space`: the version whoever it
    /// is of gets, and what `keys` of the app's area hold, as `apps` tells
    /// now.
    ///
    /// # Errors
    ///
    /// As [`Apps::standing`].
    pub(crate) async fn standing(
        &self,
        apps: &impl Apps,
        space: SpaceId,
        keys: impl Iterator<Item = &[u8]> + Send,
    ) -> Result<Standing, Error> {
        let area = self.shown.app().area();
        let keys = keys.map(|key| [area.as_slice(), key].concat()).collect();
        apps.standing((space, self.visitor.person()), &self.shown, keys)
            .await
    }

    /// What `answer`, of the app's handler on `space` to a request of
    /// `head`, comes to, once an object it points to stands in it
    /// ([`POINTER`](crate::POINTER)).
    pub(crate) async fn sent<A: Apps>(
        &self,
        apps: &A,
        space: SpaceId,
        head: (&Method, &HeaderMap),
        answer: Answer,
    ) -> Answer {
        let whose = (apps.objects(space), self.shown.app(), apps.now());
        sent(whose, head, answer).await
    }

    /// The same visit, to the version `edition` of the app, which it keeps
    /// beside the one it runs.
    fn beside(&self, edition: Edition) -> Self {
        Self {
            shown: Shown::beside(self.app().clone(), edition),
            ..self.clone()
        }
    }

    /// What it asks the app's handler for: a path and a query.
    pub(crate) fn target(&self) -> &str {
        self.mounted.target()
    }

    /// Tells `hasher` which page of its space it visits, of which version of
    /// its app, and not of whom it is.
    pub(crate) fn hash_page(&self, hasher: &mut impl Hasher) {
        self.space.hash(hasher);
        self.shown.hash(hasher);
        self.mounted.hash(hasher);
        self.given().hash(hasher);
    }

    /// Tells `hasher` which app of its space it visits.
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

    /// What it asks for, by `method`, of its app on `space`, and where it comes
    /// `from`, as far as is known.
    pub(crate) fn wish<'request>(
        &'request self,
        space: SpaceId,
        method: &'request Method,
        from: Option<Network>,
    ) -> Wish<'request> {
        Wish::of((space, self.app()), (method, self.target()), from)
    }

    /// The channel `name` of the app it visits on `space`, which its
    /// `WebSockets` listen and publish on.
    pub(crate) fn channel(&self, space: SpaceId, name: &str) -> Channel {
        Channel::new(space, self.shown.app().clone(), name)
    }

    /// Where the same request goes at the origin `hosting` gives its app:
    /// what the handler is asked for, below it.
    pub(crate) fn moved(&self, hosting: &Hosting) -> String {
        let origin = hosting.origin(&self.space, &self.shown);
        format!("{origin}{}", self.mounted.target())
    }

    /// The space it is to, as `apps` knows it, and how its app meets
    /// the web there.
    pub(crate) async fn met(&self, apps: &impl Apps) -> Option<(SpaceId, Faced)> {
        let space = apps.space(&self.space).await?;
        Some((space, apps.face(space, &self.shown).await))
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
        let person = self.visitor.person();
        let call = self
            .mounted
            .visit(self.shown, method.as_str(), headers, body)?;
        Ok(call.of_person(person))
    }

    /// As [`Visit::call`], by whoever `signing` says signed the request, if
    /// anyone, for a space that believes `witness` about it.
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
        let space = self.space.clone();
        let call = self.call(method, headers, body)?;
        match signing {
            Some(signing) => signing.sign(call, (&space, Face::Handler), witness),
            None => Ok(call),
        }
    }
}

/// What a request to `uri` whose body holds `request`, if it does, asks of
/// the graph of `space`.
fn queried(space: String, uri: &Uri, request: Option<Request>) -> Result<Asked, Unasked> {
    let request = request.filter(|_| uri.query().is_none());
    let request = request.ok_or(Unasked::Malformed)?;
    Ok(Asked::Query { space, request })
}

/// The space that a request to `uri` with `headers` is to, whatever it asks of it,
/// if `apps` has it: the one whose app is at its host, or else the one that its
/// path begins with.
pub(crate) async fn space_of(apps: &impl Apps, uri: &Uri, headers: &HeaderMap) -> Option<SpaceId> {
    let hosted = apps
        .hosting()
        .and_then(|hosting| hosting.hosted(uri, headers));
    let name = match hosted {
        Some((space, _)) => space,
        None => text(uri.path().split('/').nth(1)?)?,
    };
    apps.space(&name).await
}

/// The space `path` names and what it asks of it, if `path` is
/// `/<space>/_search`, or `_ask`, `_gql` or `_sql` in its place.
fn named(path: &str) -> Option<(&str, Named)> {
    let mut parts = path.split('/');
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(""), Some(space), Some(SEARCH), None) => Some((space, Named::Search)),
        (Some(""), Some(space), Some(ASK), None) => Some((space, Named::Ask)),
        (Some(""), Some(space), Some(GQL), None) => Some((space, Named::Gql)),
        (Some(""), Some(space), Some(SQL), None) => Some((space, Named::Sql)),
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
pub(crate) fn form(query: &str) -> impl Iterator<Item = (&str, Result<String, Unasked>)> {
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

    fn called(space: &str, call: Call) -> Asked {
        Asked::Call {
            space: space.to_owned(),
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
            "keys outside the app's area"
        );
    }

    #[test]
    fn a_get_of_search_asks_for_a_search() {
        let searched = |space: &str, query: &str, most| Asked::Search {
            space: space.to_owned(),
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
                space: "notes".to_owned(),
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
                space: "notes".to_owned(),
                question: "緑茶の淹れ方は？".to_owned(),
                quality: Quality::Declared,
            })
        );
        assert_eq!(
            asked(&Method::POST, "/notes/_ask?quality=judged", b"tea?"),
            Ok(Asked::Ask {
                space: "notes".to_owned(),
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
