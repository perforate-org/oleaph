//! Oleaph DB's entry point for programs that speak no more than HTTP, as those
//! at the edge of a network, which open no other connections, and for the pages
//! that users look at.
//!
//! What they ask is what the clients of other languages ask of the Rust client
//! ([`oleaph_driver`]), in the same bytes, but the Rust client runs in the node
//! instead of beside the program:
//!
//! ```text
//! POST /_db/<space>/<act>
//! authorization: Bearer <token>
//! oleaph-grant: <grant>
//! oleaph-user: <principal>
//! oleaph-once: <when it is over><what is drawn for it>
//! ```
//!
//! The token is the client's as its grant says (`pass`), which goes with it
//! only until the node has seen it: `401` asks for it. The client is one that
//! the node lets in by `--client`. `oleaph-user` has a graph asked for a user,
//! who sees what they were granted.
//!
//! A page asks for the user who signed the grant, or for nobody without a token,
//! and only of the graphs of the spaces that are open to such
//! ([`Remote::opening`]). What a user changes by a request with `oleaph-once` is
//! changed once, however often it comes. No page of another origin reads what
//! comes, as nothing here says that it may.
//!
//! The path is the server's own at every origin, as that of `/_live`.
//!
//! The acts are `get`, `values`, `range`, `page`, `write`, `look`, `rewrite`,
//! `query` and `then`, whose answer is one frame of [`put_answer`]; and `rows`
//! and `live`, whose answer is frame after frame, each after its length, `u32`
//! little-endian. A length of `0` says that the node is there. A failure is
//! such a frame as well, of the status `200`: other statuses are of what was
//! not asked of the database.
//!
//! `transact` is a `GET` that opens a `WebSocket` (`talk`).
//!
//! A program does not reach a Byzantine fault tolerant space so: its clients
//! take no node's word, and here they would have to. A page does, and changes
//! nothing there, as no member believes the node that a user asked it. For
//! programs there is
//!
//! ```text
//! POST /_db/_/letters
//! ```
//!
//! whose body is an [`oleaph_letters::Bag`], and whose answer is frame after
//! frame, each an [`oleaph_letters::Carried`] (`post`). Who sends one shows no
//! token, as they signed it: `401` says that the node does not know their key,
//! and `409` that they are of another release.

mod pass;
mod post;
mod talk;
mod whose;

use std::collections::BTreeSet;
use std::convert::Infallible;
use std::ops::ControlFlow;
use std::str::FromStr as _;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use base64::Engine as _;
use base64::prelude::BASE64_URL_SAFE_NO_PAD as URL_SAFE_NO_PAD;
use futures_util::{StreamExt as _, stream};
use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::{Bytes, Frame};
use hyper::header::{CACHE_CONTROL, CONTENT_TYPE, HeaderValue};
use hyper::http::request::Parts;
use hyper::upgrade::OnUpgrade;
use hyper::{HeaderMap, Method, Request, Response, StatusCode};
use oleaph_client::Client;
use oleaph_crypto::{ResistantKey, Trust};
use oleaph_doors::Load;
use oleaph_driver::acts::{Asked, Flow, Flowing, Question};
use oleaph_driver::{
    Answer, Cluster, Coming, Failure, Graph, Live, Space, Transaction, put_answer,
};
use oleaph_edge::{Arriving, Asker, Upgrading};
use oleaph_letters::{BadBag, Bag};
use oleaph_meta::SpaceName;
use oleaph_net::{Wall, Way};
use oleaph_query::{Known, Room};
use oleaph_storage::{Bodies, Deadline};
use tokio::time::timeout;

use crate::pass::{Keeper, Shown, Unknown, Who};
use crate::post::Postman;

/// What the paths that are asked here begin with: no space's name begins with
/// `_`.
const PATH: &str = "/_db/";

/// The path that letters are posted to: no space's name is `_`.
const LETTERS: &str = "/_db/_/letters";

/// The header that says for which user a program asks: a principal, or `nobody`.
const USER: &str = "oleaph-user";

/// The header that a request goes by which changes what it changes once, however
/// often it comes.
const ONCE: &str = "oleaph-once";

/// What the bodies of requests and answers are.
const KIND: HeaderValue = HeaderValue::from_static("application/x-oleaph");

/// The most bytes that a request, or a message of a transaction, may hold.
const MOST: usize = 32 << 20;

/// The most questions that a page follows by one request, as over `/_live`.
const FOLLOWED: usize = 100;

/// How often a client is told that the node is there while nothing else comes.
const ALIVE: Duration = Duration::from_secs(10);

/// What a request is answered with.
type Told = Response<UnsyncBoxBody<Bytes, Infallible>>;

/// Answers the programs that speak no more than HTTP, inside a node.
#[derive(Debug)]
pub struct Remote {
    cluster: Cluster,
    keeper: Keeper,
    /// The spaces whose graphs anybody may ask.
    open: BTreeSet<SpaceName>,
    postman: Arc<Postman>,
}

impl Remote {
    /// One that asks through `client`, by the names that are `known`, for those
    /// who hold any of the keys `clients`, and for users whose keys speak for
    /// them as `trust` checks. What `clients` write themselves it takes to nodes
    /// by `way`.
    #[must_use]
    pub fn new(
        (client, way): (Arc<Client<Way, Wall>>, Way),
        known: Known,
        clients: impl IntoIterator<Item = ResistantKey>,
        trust: Trust,
    ) -> Self {
        let rooms = || Room::sharing(Load::from(None));
        Self {
            cluster: Cluster::beside(Arc::clone(&client), known, rooms),
            keeper: Keeper::of(clients, trust),
            open: BTreeSet::new(),
            postman: Arc::new(Postman::new(way, client)),
        }
    }

    /// The same, which answers what users and visitors ask of the graphs of the
    /// spaces `open` too, as they were granted.
    #[must_use]
    pub fn opening(self, open: BTreeSet<SpaceName>) -> Self {
        Self { open, ..self }
    }

    /// The answer to `request`, or the request, if it asks for something else.
    pub async fn answer(
        self: &Arc<Self>,
        request: Request<Arriving>,
    ) -> ControlFlow<Told, Request<Arriving>> {
        if request.uri().path() == LETTERS {
            let (parts, arriving) = request.into_parts();
            return ControlFlow::Break(self.post(&parts, arriving).await);
        }
        let Some((space, act)) = named(request.uri().path()) else {
            return ControlFlow::Continue(request);
        };
        let (space, act) = (space.to_owned(), Asked::from_str(act));
        let (parts, arriving) = request.into_parts();
        ControlFlow::Break(match act {
            Ok(Asked::Transact) => self.transact(space, parts),
            Ok(act) => self.asked((space, act), &parts, arriving).await,
            Err(unheard) => refused(StatusCode::NOT_FOUND, &Failure::invalid(&unheard)),
        })
    }

    /// Who sent the request of `parts`, which shows `shown`.
    fn admit(&self, shown: &Shown, parts: &Parts) -> Result<Who, Failure> {
        let host = oleaph_edge::host(&parts.uri, &parts.headers).unwrap_or_default();
        let now = Deadline::of(SystemTime::now());
        self.keeper
            .admit(shown, &host.to_ascii_lowercase(), now)
            .map_err(|unknown| {
                // That a grant is asked for once more is nobody's fault.
                if unknown != Unknown::Ungranted {
                    Asker::of(&parts.extensions).failed();
                }
                Failure::unauthenticated(&unknown)
            })
    }

    /// Takes the letters of `body` to whom they are for.
    async fn post(&self, parts: &Parts, body: Arriving) -> Told {
        if parts.method != Method::POST {
            return unposted();
        }
        let (body, load) = match body.whole(MOST).await {
            Ok(whole) => whole,
            Err(unread) => return refused(unread.status(), &Failure::invalid(&unread)),
        };
        let bag = match Bag::decode(&body) {
            Ok(bag) => bag,
            Err(bad @ BadBag::Release) => {
                return refused(StatusCode::CONFLICT, &Failure::invalid(&bad));
            }
            Err(bad) => return refused(StatusCode::BAD_REQUEST, &Failure::invalid(&bad)),
        };
        if !bag.signer().is_some_and(|key| self.keeper.knows(key)) {
            Asker::of(&parts.extensions).failed();
            let failure = Failure::unauthenticated(&Unknown::Stranger);
            return refused(StatusCode::UNAUTHORIZED, &failure);
        }
        let coming = Arc::clone(&self.postman).deliver(&bag);
        // The letters take the memory of the request until all were answered.
        let coming = coming.inspect(move |_| _ = &load);
        told(StreamBody::new(coming).boxed_unsync())
    }

    async fn asked(&self, (name, act): (String, Asked), parts: &Parts, body: Arriving) -> Told {
        if parts.method != Method::POST {
            return unposted();
        }
        let shown = Shown::by(&parts.headers);
        let who = shown.map_or(Ok(Who::Nobody), |shown| self.admit(&shown, parts));
        let who = match who {
            Ok(who) => who,
            Err(failure) => return refused(StatusCode::UNAUTHORIZED, &failure),
        };
        if let Err(failure) = self.lets(who, &name) {
            return refused(StatusCode::FORBIDDEN, &failure);
        }
        let most = match who {
            Who::Client => MOST,
            Who::User(..) | Who::Nobody => Bodies::DEFAULT.request(),
        };
        let (body, load) = match body.whole(most).await {
            Ok(whole) => whole,
            Err(unread) => return refused(unread.status(), &Failure::invalid(&unread)),
        };
        let found = self.asked_as(who, &name, &parts.headers).await;
        let found = found.map(|graph| graph.sharing(Room::sharing(load.another())));
        let told = match (act, found) {
            (Asked::Flowing(_), Err(failure)) => ended(failure),
            (_, Err(failure)) => single(Err(failure)),
            (Asked::Once(act), Ok(graph)) => single(act.answer(graph, body).await),
            (Asked::Flowing(act), Ok(graph)) => match self.flow(act, (&graph, who), &body).await {
                Ok(flow) => flowing(flow, who),
                Err(failure) => ended(failure),
            },
            (_, Ok(_)) => single(Err(Failure::invalid(&"it is opened by a GET"))),
        };
        drop(load);
        told
    }

    /// What `graph`, and those of the questions of `body`, answer `who` bit by bit.
    async fn flow(
        &self,
        act: Flowing,
        (graph, who): (&Graph, Who),
        body: &[u8],
    ) -> Result<Flow, Failure> {
        if act == Flowing::Rows {
            return Ok(Flow::Rows(graph.stream(body)));
        }
        let live = Live::beside(graph);
        let most = match who {
            Who::Client => usize::MAX,
            Who::User(..) | Who::Nobody => FOLLOWED,
        };
        let questions = Question::all(most, body)?;
        for question in questions {
            let (space, user) = question.whose();
            self.lets(who, space)?;
            let one = whose::graph(self.space(who, space).await?, who, user)?;
            question.follow(&live, &one)?;
        }
        Ok(Flow::Live(live))
    }

    /// The space `name`, for `who`. A program is told to check itself what a
    /// Byzantine fault tolerant one answers. Who looks at a page got the page
    /// from a node too, and takes its word for what the members say alike, as
    /// callers of apps do.
    async fn space(&self, who: Who, name: &str) -> Result<Space, Failure> {
        match who {
            Who::Client => self.cluster.trusting(name).await,
            Who::User(..) | Who::Nobody => self.cluster.space(Some(name.to_owned())).await,
        }
    }

    /// Fails unless `who` may ask of the space `name`.
    fn lets(&self, who: Who, name: &str) -> Result<(), Failure> {
        if who == Who::Client || self.open.iter().any(|open| open.as_str() == name) {
            return Ok(());
        }
        let why = format!(
            "the space `{name}` answers nobody but programs here: `--http-gql {name}` opens its \
             graph to users, as they were granted"
        );
        Err(Failure::rejected(&why))
    }

    /// The graph of the space `name`, as the request with `headers` that `who`
    /// sent asks for it.
    async fn asked_as(&self, who: Who, name: &str, headers: &HeaderMap) -> Result<Graph, Failure> {
        let of = headers.get(USER).map(HeaderValue::to_str).transpose();
        let of = of.map_err(|error| Failure::invalid(&error))?;
        let graph = whose::graph(self.space(who, name).await?, who, of)?;
        let (Who::User(user, _), Some(once)) = (who, headers.get(ONCE)) else {
            return Ok(graph);
        };
        let once = URL_SAFE_NO_PAD.decode(once.as_bytes());
        let once = once.map_err(|error| Failure::invalid(&error))?;
        let now = Deadline::of(SystemTime::now());
        Ok(graph.once(whose::once((user, name), &once, now)?))
    }

    /// Opens a transaction of `space`, if the request of `parts` opens a
    /// `WebSocket`. Browsers and others let no header be set there, so its first
    /// message says who asks.
    fn transact(self: &Arc<Self>, space: String, mut parts: Parts) -> Told {
        let upgrade = parts.extensions.remove::<OnUpgrade>();
        let upgrading = Upgrading::of(&parts.method, &parts.headers);
        let (Some(upgrading), Some(upgrade)) = (upgrading, upgrade) else {
            let failure = Failure::invalid(&"a transaction goes over a WebSocket");
            return refused(StatusCode::UPGRADE_REQUIRED, &failure);
        };
        let remote = Arc::clone(self);
        drop(tokio::spawn(async move {
            let Ok(upgraded) = upgrade.await else { return };
            let open = async |shown: Shown| remote.begin(&space, &shown, &parts).await;
            talk::talk(upgraded, open).await;
        }));
        upgrading.switching().map(BodyExt::boxed_unsync)
    }

    async fn begin(
        &self,
        space: &str,
        shown: &Shown,
        parts: &Parts,
    ) -> Result<Transaction, Failure> {
        let who = self.admit(shown, parts)?;
        self.lets(who, space)?;
        let graph = whose::graph(self.space(who, space).await?, who, None)?;
        graph.whole()?.transact()
    }
}

/// The space and the act of `/_db/<space>/<act>`.
fn named(path: &str) -> Option<(&str, &str)> {
    path.strip_prefix(PATH)?.split_once('/')
}

/// `answer` as the bytes a client reads.
fn framed(answer: Answer) -> Vec<u8> {
    let mut frame = Vec::new();
    put_answer(&mut frame, 0, answer);
    frame
}

/// A response of `body`, which nothing on the way is to keep or to wait for.
fn told(body: UnsyncBoxBody<Bytes, Infallible>) -> Told {
    let mut response = Response::new(body);
    response.headers_mut().extend([
        (CONTENT_TYPE, KIND),
        (
            CACHE_CONTROL,
            HeaderValue::from_static("no-store, no-transform"),
        ),
    ]);
    response
}

fn single(answer: Answer) -> Told {
    told(Full::new(Bytes::from(framed(answer))).boxed_unsync())
}

/// That a request asked nothing of the database, and why.
fn refused(status: StatusCode, failure: &Failure) -> Told {
    let mut response = single(Err(failure.clone()));
    *response.status_mut() = status;
    response
}

/// The answer to a request that is no `POST`.
fn unposted() -> Told {
    let failure = Failure::invalid(&"what is asked is posted");
    refused(StatusCode::METHOD_NOT_ALLOWED, &failure)
}

/// `frame` after its length.
fn after_length(frame: &[u8]) -> Bytes {
    // One holds an answer that fitted into memory, far from four gigabytes: a
    // longer one is cut, and does not read.
    let length = u32::try_from(frame.len()).unwrap_or(u32::MAX);
    [&length.to_le_bytes()[..], frame].concat().into()
}

/// An answer that failed before any of it came.
fn ended(failure: Failure) -> Told {
    let frame = after_length(&framed(Err(failure)));
    told(Full::new(frame).boxed_unsync())
}

/// The answers of `flow`, as they come, until it ends or fails. What `who` asks
/// for stands no longer than what they showed: they ask again then, by another
/// grant.
fn flowing(flow: Flow, who: Who) -> Told {
    let coming: Option<Coming> = Some(flow.next());
    let over = match (&flow, who) {
        (Flow::Live(_), Who::User(_, until)) => until,
        _ => Deadline::MAX,
    };
    let sent = stream::unfold((flow, coming), move |(flow, coming)| async move {
        let mut coming = coming?;
        let left = over.since(Deadline::of(SystemTime::now()));
        if left.is_zero() {
            return None;
        }
        let Ok(answer) = timeout(ALIVE.min(left), &mut coming).await else {
            let alive = Ok(Frame::data(after_length(&[])));
            return Some((alive, (flow, Some(coming))));
        };
        let goes_on = matches!(answer, Ok(Some(_)));
        let next = goes_on.then(|| flow.next());
        let frame = Ok(Frame::data(after_length(&framed(answer))));
        Some((frame, (flow, next)))
    });
    told(StreamBody::new(sent).boxed_unsync())
}

#[cfg(test)]
mod tests {
    use super::named;

    #[test]
    fn a_request_names_its_space_and_what_it_asks() {
        assert_eq!(named("/_db/games/get"), Some(("games", "get")));
        assert_eq!(named("/_db/games/a/b"), Some(("games", "a/b")));
        for other in ["/games/_gql", "/_db/games", "/_dbs/games/get", "/"] {
            assert_eq!(named(other), None, "{other}");
        }
    }
}
