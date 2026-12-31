//! Oleaph DB's entry point for programs that speak no more than HTTP, as those
//! at the edge of a network, which open no other connections.
//!
//! What they ask is what the clients of other languages ask of the Rust client
//! ([`oleaph_driver`]), in the same bytes, but the Rust client runs in the node
//! instead of beside the program:
//!
//! ```text
//! POST /<space>/_v1/<act>
//! authorization: Bearer <token>
//! oleaph-grant: <grant>
//! oleaph-user: <principal>
//! ```
//!
//! The token is the client's as its grant says (`pass`), which goes with it
//! only until the node has seen it: `401` asks for it. The client is one that
//! the node lets in by `--client`. `oleaph-user` has a graph asked for a user,
//! who sees what they were granted.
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
//! A Byzantine fault tolerant space is not reached so: its clients take no
//! node's word, and here they would have to.

mod act;
mod pass;
mod talk;

use std::convert::Infallible;
use std::ops::ControlFlow;
use std::str::FromStr as _;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use futures_util::stream;
use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::{Bytes, Frame};
use hyper::header::{CACHE_CONTROL, CONTENT_TYPE, HeaderValue};
use hyper::http::request::Parts;
use hyper::upgrade::OnUpgrade;
use hyper::{Method, Request, Response, StatusCode};
use oleaph_crypto::VerifyingKey;
use oleaph_driver::{Answer, Cluster, Failure, Transaction, put_answer};
use oleaph_edge::{Arriving, Asker, Upgrading};
use oleaph_storage::Deadline;
use tokio::time::timeout;

use crate::act::{Asked, Coming, Flow, graph};
use crate::pass::{Keeper, Shown};

/// The part of a path that is this server's: no app's name begins with `_`.
const VERSION: &str = "_v1";

/// What the bodies of requests and answers are.
const KIND: HeaderValue = HeaderValue::from_static("application/x-oleaph");

/// The most bytes that a request, or a message of a transaction, may hold.
const MOST: usize = 32 << 20;

/// How often a client is told that the node is there while nothing else comes.
const ALIVE: Duration = Duration::from_secs(10);

/// What a request is answered with.
type Told = Response<UnsyncBoxBody<Bytes, Infallible>>;

/// Answers the programs that speak no more than HTTP, inside a node.
#[derive(Debug)]
pub struct Remote {
    cluster: Cluster,
    keeper: Keeper,
}

impl Remote {
    /// One that asks `cluster`, for those who hold any of the keys `clients`.
    #[must_use]
    pub fn new(cluster: Cluster, clients: impl IntoIterator<Item = VerifyingKey>) -> Self {
        let keeper = Keeper::of(clients);
        Self { cluster, keeper }
    }

    /// The answer to `request`, or the request, if it asks for something else.
    pub async fn answer(
        self: &Arc<Self>,
        request: Request<Arriving>,
    ) -> ControlFlow<Told, Request<Arriving>> {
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

    /// Lets whoever sent the request of `parts` in, if they show `shown`.
    fn admit(&self, shown: &Shown, parts: &Parts) -> Result<(), Failure> {
        let host = oleaph_edge::host(&parts.uri, &parts.headers).unwrap_or_default();
        let now = Deadline::of(SystemTime::now());
        self.keeper
            .admit(shown, &host.to_ascii_lowercase(), now)
            .map_err(|unknown| {
                // That a grant is asked for once more is nobody's fault.
                if unknown != pass::Unknown::Ungranted {
                    Asker::of(&parts.extensions).failed();
                }
                Failure::unauthenticated(&unknown)
            })
    }

    async fn asked(&self, (name, act): (String, Asked), parts: &Parts, body: Arriving) -> Told {
        if parts.method != Method::POST {
            let failure = Failure::invalid(&"what is asked is posted");
            return refused(StatusCode::METHOD_NOT_ALLOWED, &failure);
        }
        let shown = Shown::by(&parts.headers).map_err(|error| Failure::unauthenticated(&error));
        if let Err(failure) = shown.and_then(|shown| self.admit(&shown, parts)) {
            return refused(StatusCode::UNAUTHORIZED, &failure);
        }
        let (body, load) = match body.whole(MOST).await {
            Ok(whole) => whole,
            Err(unread) => return refused(unread.status(), &Failure::invalid(&unread)),
        };
        let found = self.cluster.trusting(&name).await;
        let found = found.and_then(|space| graph(space, &parts.headers));
        let told = match (act, found) {
            (Asked::Flowing(_), Err(failure)) => ended(failure),
            (_, Err(failure)) => single(Err(failure)),
            (Asked::Once(act), Ok(graph)) => single(act.answer(graph, body).await),
            (Asked::Flowing(act), Ok(graph)) => {
                let find = async |other: String| self.cluster.trusting(&other).await;
                match act.begin(&graph, &body, find).await {
                    Ok(flow) => flowing(flow),
                    Err(failure) => ended(failure),
                }
            }
            (Asked::Transact, Ok(_)) => single(Err(Failure::invalid(&"it is opened by a GET"))),
        };
        drop(load);
        told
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
        self.admit(shown, parts)?;
        self.cluster.trusting(space).await?.transact()
    }
}

/// The space and the act of `/<space>/_v1/<act>`.
fn named(path: &str) -> Option<(&str, &str)> {
    let (space, rest) = path.strip_prefix('/')?.split_once('/')?;
    let act = rest.strip_prefix(VERSION)?.strip_prefix('/')?;
    Some((space, act))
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

/// The answers of `flow`, as they come, until it ends or fails.
fn flowing(flow: Flow) -> Told {
    let coming: Option<Coming> = Some(flow.next());
    let sent = stream::unfold((flow, coming), |(flow, coming)| async {
        let mut coming = coming?;
        let Ok(answer) = timeout(ALIVE, &mut coming).await else {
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
        assert_eq!(named("/games/_v1/get"), Some(("games", "get")));
        assert_eq!(named("/games/_v1/a/b"), Some(("games", "a/b")));
        for other in [
            "/games/_gql",
            "/games/_v1",
            "/games/_v12/get",
            "/_v1/get",
            "/",
        ] {
            assert_eq!(named(other), None, "{other}");
        }
    }
}
