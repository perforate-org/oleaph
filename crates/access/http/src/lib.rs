//! Oleaph DB's HTTP entry point: a request calls a procedure of an app a
//! space installed.
//!
//! A request names the space, the app and the procedure in its path,
//! and the key prefixes the call may touch and its arguments in its
//! query:
//!
//! ```text
//! GET  /<space>/<app>/<procedure>?key=<prefix>&arg=<argument>
//! POST /<space>/<app>/<procedure>?key=<prefix>&arg=<argument>
//! ```
//!
//! The prefixes are named from the app's area, `app/<app>/`, as its
//! procedures name keys; a request that names none lets the call touch the
//! whole area. A `shared=<prefix>` field declares keys outside the area,
//! named as they are, which the space must grant the app (`403`
//! otherwise).
//!
//! An app that exports an HTTP handler (`wasi:http/incoming-handler`)
//! answers every request under its path instead, as the space
//! installed it ([`Apps::face`]):
//!
//! ```text
//! <any method> /<space>/<app>/<rest>?<query>
//! ```
//!
//! Its handler is asked for `/<rest>?<query>`, with the request's method,
//! headers and body, and its response is the answer: its status, its
//! headers but those of the connection, and its body. The header
//! [`MOUNTED`], `x-forwarded-prefix: /<space>/<app>`, tells it where
//! it is mounted, so that a page it serves can link there; the node sets
//! it in place of any the client sent. `GET`, `HEAD` and `QUERY` (a
//! read that carries what it asks in its body) are queries; `POST`,
//! `PUT`, `PATCH` and `DELETE` are updates; another method
//! answers `405`. A handler that traps, or gives no whole
//! response, answers `500` and says why.
//!
//! A server given a [`Hosting`] serves each app at an origin of its own
//! instead, so that what one app's pages keep in a browser (storage,
//! cookies, keys) is no other app's:
//!
//! ```text
//! <any method> <scheme>://<app>.<space>.<base>/<path>?<query>
//! ```
//!
//! Its handler is asked for the whole path, and [`MOUNTED`] says `/`. A
//! `GET` or `HEAD` of `/<space>/<app>/<rest>` is sent there (`308`);
//! other methods, as a client's calls make, are answered where they are
//! asked. At an app's origin, `/_objects/<bucket>/<key>` fetches an
//! object of its space as below.
//!
//! A version of an app that its space keeps beside the one that runs is
//! tried at an origin of its own ([`Shown`]):
//!
//! ```text
//! GET <scheme>://0<version>-<app>.<space>.<base>/<path>?<query>
//! ```
//!
//! It reads what the app keeps and writes nothing: `GET`, `HEAD`, `OPTIONS`
//! and `QUERY` are answered, and any other method, as well as a
//! `WebSocket`, is refused (`403`). `x-robots-tag: noindex` goes with each
//! answer, and the node keeps none of its pages.
//!
//! While a space gives some people another version of an app before everybody
//! gets it ([`Apps::candidate`]), whoever visits the app gets the same one of
//! the two each time. They are told apart by the cookie [`PERSON`], which a
//! browser without one is given then, or by the header of that name, for a
//! client that keeps no cookies, or else by the principal who signed the
//! request. Where only the caller is believed ([`Witness::Caller`]), a signed
//! request is told by the header alone, if the signature covers it, or else by
//! its principal. The two versions' pages are kept apart.
//!
//! Such a server may serve apps at domains of their owners' own too
//! ([`Apps::texts`]). The domain names its app, `<app>.<space>`, in the
//! one `TXT` record of `_oleaph.<domain>`, and the app names the domain on a
//! line of what its handler answers to a `GET` of [`LISTED`],
//! `/.well-known/oleaph-domains`; an app of procedures alone has none. A
//! request to the domain is then one to the app's origin, and its handler is
//! told of the domain in `x-forwarded-host`, which such a server takes from
//! every other request. It is signed for the origin's
//! host, not the domain's (below), which `/.well-known/oleaph-host` tells a
//! page at either. `/.well-known/oleaph-place` tells there which app it is,
//! such as `7/shop`, or with `?host=<host>` which one the server serves at
//! another origin or domain. A proxy in front of the server that makes certificates as
//! domains are asked for, as Caddy does, asks the server itself
//!
//! ```text
//! GET /_domains?domain=<domain>
//! ```
//!
//! which answers `200` when it serves an app there and `404` when not.
//!
//! A `GET` to an app's handler that asks to open a `WebSocket` (RFC 6455)
//! opens it as `WebSocket`-over-HTTP, as Pushpin and Fastly Fanout do:
//! the node holds the connection, and each thing that happens on it is an
//! update, a `POST` of the same path whose body lists events in
//! `application/websocket-events` (`OPEN`, `TEXT`, `BINARY`, `CLOSE`,
//! `DISCONNECT`, each `TYPE[ <hex length>]\r\n[<content>\r\n]`) and whose
//! header [`CONNECTION_ID`] names the connection. The handler answers
//! `200` with events of the same type, which the node sends on the
//! connection. It accepts the connection by answering the first `OPEN`
//! with one (`403` otherwise), and closes it with a `CLOSE`. A handler
//! that fails to answer an event closes the connection with `1011`; a
//! client that leaves sends it `DISCONNECT`, or the `CLOSE` it sent.
//! Only the node tells a handler of events: a client's request to one
//! with a [`CONNECTION_ID`], or whose body claims to be of events, is
//! refused with `403`, so a handler may trust both.
//!
//! Those events are no one's calls, unless the client signs them. One that
//! asks for the subprotocol [`SIGNED`] does ([`Speaking::opening`]): it is
//! answered `101` at once, and all its frames are binary. The first says who
//! opens the connection: a nonce (16 bytes, random), the caller's chain, an
//! expiry (`u64` little-endian) and a signature, encoded as in the headers
//! below but not in base64. Each after it holds an expiry, a signature and
//! one event, a `TEXT`, `BINARY` or `CLOSE` as above. What is signed is the
//! very `POST` the handler is asked with, to the host and the path and query
//! the connection was opened to, whose signature covers, in this order,
//! `connection-id`, `<principal>.<nonce in 32 hex digits>`,
//! `connection-message`, which counts the client's messages from `0`, the
//! opening, and `content-type`, `application/websocket-events`; its body is
//! the event, `OPEN` for the first. The handler sees both headers, and the
//! caller of each event. A frame that does not check out, or a handler that
//! does not accept, closes the connection with `1008`. So does a session
//! whose delegation ended, at the next message. A client that closes
//! without a signed `CLOSE` is told of as `DISCONNECT`, which comes from no
//! one: on a Byzantine fault tolerant shard, whoever learned the
//! connection's name could have said so. A node that lies there can hold a
//! message back until it expires, or hand messages over in another order,
//! which their numbers show; it can neither change nor repeat one, nor make
//! one up.
//!
//! A handler that accepts with `Sec-WebSocket-Extensions: grip` speaks
//! GRIP, as Pushpin's backends do: a text it sends that begins `c:` tells
//! the node, in JSON, to `subscribe` the connection to a channel of the
//! app or `unsubscribe` it, or to `publish` a message (`content`, text, or
//! `content-bin`, bytes in base64) to each connection of the server that
//! listens on one; a message for the client begins with `m:`, or the
//! `message-prefix` the extension names. A message is published at most
//! once, to those who listen as it is, and a connection that falls 32 MiB
//! behind is closed. Any call of the app that may write, a procedure, the
//! handler or a timer's firing, publishes on the same channels too, once
//! its writes apply ([`Channels::announce`]).
//!
//! A handler's response of `200` may point to an object, by nginx's header
//! [`POINTER`]:
//!
//! ```text
//! x-accel-redirect: /_objects/<bucket>/<key>
//! ```
//!
//! The server then answers with that object of the app's own buckets, or of
//! one no app made, in place of the response's body, with the headers the
//! handler gave. So an app carries no large file, and may still say who
//! gets one. The object's type and `ETag` stand unless the handler gives a
//! type, and ranges, `If-None-Match` and `HEAD` go for the object. The
//! header [`PACKED`] beside it says in which smaller forms the object lies
//! too, for the browsers that read them.
//!
//! A `404` with the header [`EARLIER`] has the server ask the versions of the
//! app that ran before, as long as the space keeps them.
//!
//! A handler's response to a `GET` that no one signed may let the node keep
//! it and serve it again to all who ask for the same address (ISR), by two
//! headers, which go no further than the node:
//!
//! ```text
//! cdn-cache-control: max-age=<seconds>, stale-while-revalidate=<seconds>
//! oleaph-kept-while: <key>=<value>, <key>
//! ```
//!
//! The first (RFC 9213) says for how long; once `max-age` passed, the page
//! is still served as another is drawn, for `stale-while-revalidate` more.
//! The second names keys of the app's area and the values they are to hold,
//! or none, both in unpadded base64url, at most 128: the node looks at them,
//! and at which version of the app the visitor gets, each time before it serves
//! the page, so whoever asks after a change was answered gets a page that
//! shows it. Either will do alone. What the node keeps is drawn from a
//! request that carries no header of the visitor's but its hosts, so nothing
//! of one visitor shows to another, and the first visitor of a page gets it
//! too if the app let pages like it be kept before; a response that sets a cookie, varies by
//! anything but `accept-encoding`, or says `no-store`, `no-cache` or
//! `private` is not kept. `Cache-Status` (RFC 9211) tells how a page came,
//! and `If-None-Match` is answered `304`. A page of 1 KiB or more is kept in
//! Brotli, and sent so to who takes it, unless the app gave it a
//! `content-encoding` or says `cache-control: no-transform`. If a page cannot be drawn again,
//! the one before is served.
//!
//! A `GET` of a space's `_search` searches its passages instead:
//!
//! ```text
//! GET /<space>/_search?q=<query>&most=<hits>&quality=<declared|fast|reranked|judged>
//! ```
//!
//! It answers `200 OK` with a JSON object, `{"hits": [{"key", "passage",
//! "text", "score"}, …]}`, best first, at most `most` of them (10 unless
//! given, and at most [`oleaph_client::MOST_HITS`]), ranked as `quality`
//! says ([`oleaph_client::Quality`]: unless given, as the space
//! declares, `reranked` or `judged` when it is searchable as such). A key that is not
//! UTF-8 is shown with its bad bytes replaced. The space must be
//! searchable; `503` says that a shard's leader keeps no index of it.
//! Nobody checks who asks, and a search can show any passage, so the
//! server answers those of a space, and the questions below, only if
//! it is told to ([`Apps::is_open`]), and `403` otherwise.
//!
//! A `POST` to a space's `_ask` asks the question its body holds, in
//! UTF-8:
//!
//! ```text
//! POST /<space>/_ask?quality=<declared|fast|reranked|judged>
//! ```
//!
//! It answers `200 OK` with `{"answer": "passages", "passages": […]}`, the
//! hits of a search for the question as above; `answer` says how it was
//! answered.
//!
//! A `POST` to a space's `_gql` asks its graph the query in GQL that
//! its body holds, in JSON (`oleaph_query::json`):
//!
//! ```text
//! POST /<space>/_gql
//! {"query": "MATCH (n:Person) WHERE n.age > $age RETURN n.name", "parameters": {"age": 30}}
//! ```
//!
//! It answers `200 OK` with `{"columns": ["n.name"], "rows": [["Ada"], …]}`.
//! One in SQL goes to `_sql`, over a table for each label, with an array of
//! parameters, of which `$1` is the first:
//!
//! ```text
//! POST /<space>/_sql
//! {"query": "SELECT name FROM person WHERE age > $1", "parameters": [30]}
//! ```
//!
//! Where nobody ever granted anything, whoever asks reads all of the graph and
//! changes none of it, so the server answers queries to a space only if it
//! is told to ([`Apps::is_open`]), and `403` otherwise. From the first `GRANT`
//! on, whoever signed the request (the headers below) sees and changes what
//! they were granted to, and whoever did not what everybody was. `403` says
//! that they may not do what they ask, `400` that a query is not valid or not
//! supported, `422` that it failed over the values it found. As an update to
//! an app, what a signed request changes it changes once.
//!
//! A request under a space's `_objects` fetches an object of one of
//! its buckets (Oleaph Storage) by a voucher the bucket's app issued
//! (`oleaph_objects::Vouchers`):
//!
//! ```text
//! GET  /<space>/_objects/<bucket>/<key>?voucher=<secret>
//! HEAD /<space>/_objects/<bucket>/<key>
//! PUT  /<space>/_objects/<bucket>/<key>
//! ```
//!
//! The voucher's secret, in unpadded base64url, is the `voucher` field of
//! the query, as a link shares it, or an `oleaph-voucher` cookie, as an
//! app hands one to its pages. A voucher issued to a principal lets only
//! a request that principal signs (the headers below). `GET` answers the
//! body, or one range of it (`Range: bytes=…`, `206`), `304` when
//! `If-None-Match` names its tag; `HEAD` what describes it; `PUT` puts the
//! request's body, of its `Content-Type`. The answer carries the object's
//! type and `ETag`, and keeps a browser from sniffing another type or
//! running what it holds as a page of the origin (`nosniff`, a sandbox).
//! No voucher answers `401`, one that does not let the request `403`.
//!
//! Someone whom an app signed in signs requests by the key that the app's word
//! lets speak for them ([`Apps::heard`]). They sign out of a space before the
//! word ends by a `POST` to its `_signout`:
//!
//! ```text
//! POST /<space>/_signout
//! POST /_signout                       at the origin of one of its apps
//! ```
//!
//! The body holds the word, then the signature of its farewell by that key. It
//! holds the word alone where the app took it back itself: then the space
//! is told what the app says of it now. It answers `204` once the space takes the
//! word no more, and `409` when it may still.
//!
//! A server may take versions of apps too, as CI jobs put them
//! ([`Apps::publish`]).
//!
//! Each `key` and `arg` may repeat, and is percent-decoded into bytes
//! (`+` stays `+`). A body that is not empty is the last argument. `GET`
//! is a query: the call may only read, so a node that leads the shard
//! answers it without the log. `POST`, `PUT`, `PATCH` and `DELETE` are
//! updates: every replica runs the call as it applies it.
//!
//! A call is made by no one unless its request names its caller, the
//! principal whose key signed it ([`Signer`] makes these headers):
//!
//! | Header | Holds |
//! |--------|-------|
//! | `oleaph-chain` | the caller's chain of delegations, as `oleaph_crypto::Chain::encode` writes it |
//! | `oleaph-signature` | the signature of the chain's last key, as `oleaph_crypto::Signature::encode` writes it |
//! | `oleaph-expiry` | the moment after which the request is not taken, in milliseconds since the Unix epoch |
//! | `oleaph-headers` | the names of the other headers the signature covers, separated by commas; left out when it covers none |
//!
//! The first two are in unpadded base64url, the last in decimal. The
//! chain's last key signs `oleaph 2026-12 http request`, then the principal
//! that the chain is of, so that nobody sends the request on as theirs, the method,
//! the host as the `Host` header names it (in lowercase, with its port if
//! it names one) and the path with its query, each length prefixed (`u32`
//! little-endian), then the SHA-256 of the body, then the expiry (`u64`
//! little-endian). The host binds the request to the app as much as the
//! path does: at the apps' own origins, the path no longer names it. When
//! the signature covers other headers, the count of their values (`u32`
//! little-endian) follows, then each name, in lowercase, and value, in the
//! order `oleaph-headers` names them, length prefixed the same way
//! ([`Signer::covering`]). Headers that are partial, do not decode or do not
//! check out ([`Apps::trust`]), or a request that expired or expires
//! more than [`MOST_AHEAD`] ahead, answer `401`.
//!
//! An update a caller signed is delivered once: the shard keeps its
//! reply until the request expires and answers the same signed request
//! again with it, so a request replayed, by the caller retrying it or by
//! anyone who saw it, does not run twice. When its keys lie on several
//! shards, the shard of the first of them keeps the reply, from the moment
//! the update commits on all.
//!
//! A Byzantine fault tolerant shard does not take a node's word for who
//! called ([`Witness::Caller`]). The call carries the request its caller
//! signed, and each member checks the signature and makes the call of the
//! request again, itself. So the app is shown only what the signature
//! covers: of the headers, the host and those `oleaph-headers` names. A
//! request to such an app at a host `<label>.<space>.<rest>` is taken
//! as one to the app `<label>` at its own origin.
//!
//! The answer is the procedure's reply, `200 OK` when it ended well and
//! `422 Unprocessable Content` when it failed and wrote nothing. A call
//! the database could not run answers another status and says why:
//!
//! | Status | Why |
//! |--------|-----|
//! | 400 | the request is not of the form above, or the call touched a key under no prefix it declares |
//! | 403 | only apps may write the space (not an app's call) |
//! | 404 | there is no such space, or it has not installed the app |
//! | 405 | another method |
//! | 409 | other writes came first, every time it tried |
//! | 413 | the body is longer than [`Bodies`] lets it be, the space's or, for what names no app, [`Bodies::DEFAULT`] |
//! | 429 | the app burned the fuel its space gives it for the day |
//! | 500 | the shard failed |
//! | 401 | the request names its caller, but its signature does not check out, or it expired ([`Signer`]) |
//! | 503 | no leader answered: the call did not apply; or nobody may ask the app for this for a while |
//! | 504 | no leader answered once it was sent: the call may or may not have applied |
//! | 507 | the app stores more than its space lets it, and the call writes |

mod answer;
mod asked;
mod calls;
mod fetched;
mod pages;
mod signed;
mod socket;

use std::convert::Infallible;
use std::fmt;
use std::future::Future;
use std::ops::ControlFlow;
use std::sync::Arc;
use std::time::SystemTime;

use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::header::{HeaderMap, HeaderValue};
use hyper::http::request::Parts;
use hyper::upgrade::OnUpgrade;
use hyper::{Method, Request, Response};
use oleaph_client::Error;
use oleaph_client::{Answered, Faced, Hit, Quality, Search};
use oleaph_coding::Taking;
use oleaph_crypto::{Ending, Principal, Trust, Word};
use oleaph_doors::Load;
use oleaph_edge::{Arriving, Asker, Entrance};
use oleaph_logs::RequestId;
use oleaph_query::json::Request as Query;
use oleaph_query::{Room, Unanswered};
use oleaph_shard::SpaceId;
pub use oleaph_storage::MOST_AHEAD;
use oleaph_storage::{
    AppName, Bodies, Call, Candidate, Deadline, Delivery, Digest, Edition, Face, Metered, Person,
    Shown, Whereabouts,
};
pub use oleaph_web::MOUNTED;

use crate::answer::Answer;
use crate::asked::rates::{Rates, Tab};
use crate::asked::{Asked, Domains, Visit, earlier};
use crate::fetched::Fetch;
pub use crate::pages::Keeping;
use crate::pages::{Address, Pages};

use crate::signed::{Claim, Signing};
use crate::socket::Opening;
use crate::socket::live::is_live;

pub use answer::REQUEST;
pub use answer::{EARLIER, PACKED, POINTER};
pub use asked::{Hosting, LISTED, Names, NotHosting};
pub use calls::{
    Allowed, BadModels, Calling, Inside, Models, Outside, Sender, Sending, Unmade, inside_host,
    is_public,
};
pub use oleaph_web::PERSON;
pub use pages::{Viewed, Views};
pub use signed::{Forged, Signer, Witness, caller};
pub use socket::live::Live;
pub use socket::{Channels, ID as CONNECTION_ID, Relay, SIGNED, Speaking};

/// The most bytes a message to a WebSocket may hold.
pub const MOST_MESSAGE: usize = 1 << 20;

/// What a server trusts to check the chains of the callers that sign
/// requests with, unless its [`Apps`] says otherwise.
static KEYS_ONLY: Trust = Trust::keys_only();

/// Which version of an app a space has installed, and what keys hold
/// there, at one moment: what a page kept is checked against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Standing {
    /// The digest of the app's body.
    installed: Digest,
    /// What each key asked for holds.
    values: Vec<Option<Vec<u8>>>,
}

impl Standing {
    /// The version whose body is of `installed`, and keys that hold
    /// `values`, in the order they were asked for.
    #[must_use]
    pub const fn new(installed: Digest, values: Vec<Option<Vec<u8>>>) -> Self {
        Self { installed, values }
    }

    /// Whether the version installed is `by`, as
    /// [`DRAWN_BY`](oleaph_storage::DRAWN_BY) names it, and the keys hold
    /// `held`.
    fn is<'held>(&self, by: &[u8], held: impl Iterator<Item = &'held Option<Vec<u8>>>) -> bool {
        oleaph_storage::drawn_by(self.installed).as_bytes() == by && self.values.iter().eq(held)
    }
}

/// No name server told what the records of a domain name say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("no name server told")]
#[expect(
    clippy::exhaustive_structs,
    reason = "whoever asks the name servers makes it, and there is no more to say"
)]
pub struct Untold;

/// A way to read a space without a procedure of its apps. It can show
/// all of it to whoever asks, so that a server answers it only over the
/// spaces it is told to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a node opens each door by an option of its own, so a new one must fail to build until a node does"
)]
pub enum Door {
    /// Queries of its graph, in GQL or SQL.
    Queries,
    /// Searches of its passages, and questions about them.
    Searches,
}

impl fmt::Display for Door {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Queries => "queries",
            Self::Searches => "searches",
        })
    }
}

/// What came of a request that a server hands to another: the response, or
/// the request, handed back.
pub type Handed<B = Full<Bytes>> = ControlFlow<Response<B>, Request<Arriving>>;

/// A body that comes as it is made.
pub type Flowing = UnsyncBoxBody<Bytes, Infallible>;

/// The spaces and the calls of their apps a server reaches.
pub trait Apps: Send + Sync + 'static {
    /// What to check the chains of the callers that sign requests with:
    /// unless said otherwise, their keys alone, each of an algorithm that
    /// stands against a quantum computer.
    fn trust(&self) -> &Trust {
        &KEYS_ONLY
    }

    /// Where `space` is, as words on whom a session key speaks for name it:
    /// `None` when that is not known.
    fn place(&self, space: SpaceId) -> Option<Whereabouts> {
        Some(Whereabouts::new(space, None))
    }

    /// Whether `space` takes `word`, which an app gave someone who signed in with
    /// it, for who makes a request now: none does, unless the server learns
    /// otherwise.
    fn heard(&self, _space: SpaceId, _word: &Word) -> impl Future<Output = bool> + Send {
        std::future::ready(false)
    }

    /// Has `space` take `word` no more, as `ending` says, though it did not end
    /// yet: whether the space does not take it from then on. A server that takes
    /// none has nothing to do.
    fn ends(
        &self,
        _space: SpaceId,
        _word: &Word,
        _ending: &Ending,
    ) -> impl Future<Output = bool> + Send {
        std::future::ready(true)
    }

    /// Where it serves each app at an origin of its own, if it does: then
    /// a browser that asks for an app's handler at `/<space>/<app>/`
    /// is sent there.
    fn hosting(&self) -> Option<&Hosting> {
        None
    }

    /// Where it counts how the requests for the apps' pages are answered, if
    /// it does.
    fn views(&self) -> Option<&Views>;

    /// The moment it is, which a signed request must not have expired by.
    fn now(&self) -> SystemTime {
        SystemTime::now()
    }

    /// The keys of a space, as the catalog of its objects lies in
    /// them.
    type Objects<'apps>: oleaph_objects::Store
    where
        Self: 'apps;

    /// The keys of `space`, which a request for an object reaches by
    /// a voucher.
    fn objects(&self, space: SpaceId) -> Self::Objects<'_>;

    /// The space called `name`, if there is one.
    fn space(&self, name: &str) -> impl Future<Output = Option<SpaceId>> + Send;

    /// How `shown`, as `space` keeps it, meets the web: by its
    /// procedures, within [`Bodies::DEFAULT`], unless the server learns
    /// otherwise.
    fn face(&self, _space: SpaceId, _shown: &Shown) -> impl Future<Output = Faced> + Send {
        async { Faced::new(Face::Procedures, Bodies::DEFAULT) }
    }

    /// The version of `app` that some people get on `space` before everybody
    /// does, as far as the server knows: none, unless it learns otherwise.
    fn candidate(
        &self,
        _space: SpaceId,
        _app: &AppName,
    ) -> impl Future<Output = Option<Candidate>> + Send {
        std::future::ready(None)
    }

    /// The versions of `app` that `space` keeps: the one it runs, one that
    /// some people get, then those that ran before, the last of them first.
    /// None, unless the server learns otherwise.
    fn earlier(
        &self,
        _space: SpaceId,
        _app: &AppName,
    ) -> impl Future<Output = Vec<Edition>> + Send {
        std::future::ready(Vec::new())
    }

    /// Who the shards of `space` believe about who made a call: unless
    /// said otherwise, the server.
    fn witness(&self, _space: SpaceId) -> Witness {
        Witness::Node
    }

    /// The digest of the body of `shown` that `space` keeps now, if it
    /// keeps that, and what each of `keys` holds now, in their order: a page
    /// kept is checked against them. Where `shown` names no version, it is the
    /// one that the person gets, if one is told.
    fn standing(
        &self,
        of: (SpaceId, Option<Person>),
        shown: &Shown,
        keys: Vec<Vec<u8>>,
    ) -> impl Future<Output = Result<Standing, Error>> + Send;

    /// What the `TXT` records of the domain name `name` say, each whole:
    /// none when it has none. Domains of the apps' own are served by them
    /// where the server has a [`Hosting`]; none is unless this says
    /// otherwise.
    ///
    /// # Errors
    ///
    /// [`Untold`] when no name server tells.
    fn texts(&self, _name: &str) -> impl Future<Output = Result<Vec<String>, Untold>> + Send {
        std::future::ready(Ok(Vec::new()))
    }

    /// Runs `call` on `space`: whether it ended well, what it replied, and the
    /// fuel it burned.
    fn call(
        &self,
        space: SpaceId,
        call: Call,
    ) -> impl Future<Output = Result<Metered, Error>> + Send;

    /// The passages of `space` that best match `search`, best first,
    /// ranked as `quality` says.
    fn search(
        &self,
        space: SpaceId,
        search: Search,
        quality: Quality,
    ) -> impl Future<Output = Result<Vec<Hit>, Error>> + Send;

    /// The answer to `question` from what `space` holds, a search
    /// for it ranked as `quality` says.
    fn ask(
        &self,
        space: SpaceId,
        question: String,
        quality: Quality,
    ) -> impl Future<Output = Result<Answered, Error>> + Send;

    /// The response to `request`, which is not to the origin of an app, if
    /// it asks to put a version of one: it is handed back unless the server
    /// says otherwise.
    fn publish(&self, request: Request<Arriving>) -> impl Future<Output = Handed> + Send {
        std::future::ready(ControlFlow::Continue(request))
    }

    /// The response to `request`, to any origin, if a program or a page asks the
    /// database in it as its client does: it is handed back unless the server
    /// says otherwise.
    fn program(&self, request: Request<Arriving>) -> impl Future<Output = Handed<Flowing>> + Send {
        std::future::ready(ControlFlow::Continue(request))
    }

    /// Whether anyone who reaches the server is let at `space` by `door`.
    /// By queries they see and do what they were granted of its graph, or see all
    /// of it where nobody ever granted anything; a search can show them all of
    /// it.
    fn is_open(&self, space: SpaceId, door: Door) -> bool;

    /// The answer of `space` to what is `asked` by whoever `signed` it, or `None`
    /// when nobody did: what they may not see is not there, and it changes the
    /// graph only as they were granted to, and once, however often what was
    /// signed comes. What is logged of it has the number of the request it is
    /// `asked` with. The memory for it is of `room`.
    fn query(
        &self,
        space: SpaceId,
        signed: Option<(Principal, Delivery)>,
        asked: (Query, Option<RequestId>),
        room: Room,
    ) -> impl Future<Output = Result<oleaph_query::Answer, Unanswered>> + Send;
}

/// Answers the requests of every connection that comes in by `entrance`
/// with the calls they ask `apps` for, until the task that runs it is
/// dropped.
pub async fn serve<A: Apps>(entrance: Entrance, apps: Arc<A>) {
    let channels = Arc::new(Channels::default());
    serve_with(entrance, apps, (channels, Keeping::default(), None)).await;
}

/// Serves as [`serve`] does, with what a server is given besides.
///
/// The apps' `WebSockets` listen and publish on `channels`, and the pages they draw are kept as
/// `keeping` says. Clients follow the answers that `live` keeps up to date, if it is there.
pub async fn serve_with<A: Apps>(
    entrance: Entrance,
    apps: Arc<A>,
    (channels, keeping, live): (Arc<Channels>, Keeping, Option<Live>),
) {
    let kept = Kept {
        channels,
        pages: Arc::new(Pages::new(keeping, live.as_ref().map(Live::watcher))),
        domains: Arc::default(),
        rates: Arc::default(),
    };
    let answered = move |request: Request<Arriving>| {
        let (apps, kept, live) = (Arc::clone(&apps), kept.clone(), live.clone());
        async move {
            if let Some(live) = live.filter(|_| is_live(request.uri())) {
                let counting = (kept.rates, kept.domains);
                let told = socket::live::answer((apps, &live), counting, request.into_parts());
                return Ok(told.await);
            }
            let request = match apps.program(request).await {
                ControlFlow::Break(told) => return Ok(told),
                ControlFlow::Continue(request) => request,
            };
            let taking = Taking::of(request.headers());
            let answer = answer((apps, kept), request).await?;
            Ok(taking.sent(answer).await.map(BodyExt::boxed_unsync))
        }
    };
    entrance.each(answered).await;
}

/// What the connections to one server share.
#[derive(Debug, Clone)]
struct Kept {
    channels: Arc<Channels>,
    pages: Arc<Pages>,
    domains: Arc<Domains>,
    rates: Arc<Rates>,
}

/// The response to `request`.
async fn answer<A: Apps>(
    (apps, kept): (Arc<A>, Kept),
    request: Request<Arriving>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    let hosted = apps
        .hosting()
        .and_then(|hosting| hosting.hosted(request.uri(), request.headers()));
    let of_app = hosted.is_some();
    let tries = hosted.is_some_and(|(_, shown)| shown.edition().is_some());
    let refused = tries.then(|| Answer::unwritten(request.method()));
    let mut response = match refused.flatten() {
        Some(refused) => refused.into_response(),
        None if of_app => answered((apps, kept), request).await?,
        None => match apps.publish(request).await {
            ControlFlow::Break(published) => published,
            ControlFlow::Continue(request) => answered((apps, kept), request).await?,
        },
    };
    if tries {
        // What is tried is for whoever is told of it.
        let hidden = HeaderValue::from_static("noindex");
        let _was = response.headers_mut().insert("x-robots-tag", hidden);
    }
    Ok(response)
}

/// The answer to `request`, which only reads if it is to a version of an app
/// that is tried.
async fn answered<A: Apps>(
    (apps, kept): (Arc<A>, Kept),
    request: Request<Arriving>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    let (mut parts, arriving) = request.into_parts();
    if let Some(answer) = kept.domains.come(&apps, &mut parts).await {
        return Ok(answer.into_response());
    }
    let shared = Arc::clone(&apps);
    let apps = apps.as_ref();
    let hosted = apps
        .hosting()
        .and_then(|hosting| hosting.hosted(&parts.uri, &parts.headers));
    let origin = hosted.as_ref().map(|(space, _)| space.as_str());
    if let Some(left) = asked::leaving::left(&parts.method, &parts.uri, origin) {
        let answer = asked::leaving::answer(apps, &left, (&parts, arriving)).await;
        return Ok(answer.into_response());
    }
    let fetch = match &hosted {
        Some((space, _)) => Fetch::hosted(space, &parts.method, &parts.uri, &parts.headers),
        None => Fetch::of(&parts.method, &parts.uri, &parts.headers),
    };
    let visit = match (&fetch, hosted) {
        (Some(_), _) => None,
        (None, Some((space, shown))) => Some(Visit::hosted(space, shown, &parts.uri)),
        (None, None) => Visit::of(&parts.uri),
    };
    let met = match &visit {
        Some(visit) => visit.met(apps).await,
        None => None,
    };
    let bodies = met
        .as_ref()
        .map_or(Bodies::DEFAULT, |(_, faced)| faced.bodies());
    if let (Some(visit), None) = (&visit, &met) {
        return Ok(Answer::unnamed(visit.space()).into_response());
    }
    let from = Asker::of(&parts.extensions).network();
    if let (Some(visit), Some((space, faced))) = (&visit, &met) {
        let come = visit.wish(*space, &parts.method, from);
        let let_in = come.pause(faced.pauses(), Deadline::of(apps.now()));
        let let_in = let_in.and_then(|()| kept.rates.come(come, faced.limits()));
        if let Err(refusal) = let_in {
            return Ok(refusal.into_response());
        }
    }
    let read = read(apps, &parts, (arriving, bodies)).await;
    let (body, signing, load) = match read {
        Ok(read) => read,
        Err(refused) => return Ok(refused.into_response()),
    };
    if let Some(fetch) = fetch {
        let answer = match fetch {
            Ok(fetch) => {
                let signer = signing.as_ref().map(Signing::sender);
                fetch.answer(apps, signer, body).await
            }
            Err(unfetched) => fetched::unfetched(unfetched),
        };
        return Ok(answer.into_response());
    }
    let signer = signing.as_ref().map(Signing::sender);
    let (visit, met, greeting, tab) = match (visit, met) {
        (Some(visit), Some((space, faced))) => {
            let by = (&parts.headers, signer);
            let before = faced.limits().clone();
            let (visit, faced, greeting) = visit.come(apps, (space, faced), by).await;
            let known = visit.wish(space, &parts.method, from);
            let limits = (&before, faced.limits());
            let tab = match kept.rates.known(known, limits, signer) {
                Ok(tab) => tab,
                Err(refusal) => return Ok(refusal.into_response()),
            };
            (Some(visit), Some((space, faced)), greeting, tab)
        }
        (visit, met) => (visit, met, None, Tab::of(from)),
    };
    let handled = met
        .filter(|(_, faced)| faced.face() == Face::Handler)
        .map(|(space, _)| space);
    if handled.is_none() && visit.as_ref().is_some_and(Visit::tries) {
        return Ok(Answer::untried().into_response());
    }
    if let (Some(visit), Some(space)) = (visit, handled) {
        let on = (&shared, &kept, tab);
        let mut response = visited(on, (space, visit), (parts, body), signing).await;
        if let Some(greeting) = greeting {
            greeting.give(response.headers_mut());
        }
        return Ok(response);
    }
    let answer = match Asked::new(&parts.method, &parts.uri, body) {
        Ok(asked) => called((apps, &tab, &load), (asked, &parts.headers), signing).await,
        Err(unasked) => Answer::unasked(unasked),
    };
    Ok(answer.into_response())
}

/// The response of the app's handler that `visit`, on `space`, is to, to the
/// request of `parts` with `body`, which `signing` says who signed, if anyone.
/// What it burns is put on `tab`.
async fn visited<A: Apps>(
    (shared, kept, tab): (&Arc<A>, &Kept, Tab),
    (space, visit): (SpaceId, Visit),
    (mut parts, body): (Parts, Vec<u8>),
    signing: Option<Signing>,
) -> Response<Full<Bytes>> {
    let apps = shared.as_ref();
    if socket::claims_events(&parts.headers) {
        return Answer::claimed_events().into_response();
    }
    if let Some(moved) = moving(apps.hosting(), &visit, &parts) {
        return Answer::moved(&moved).into_response();
    }
    let whom = Asker::of(&parts.extensions);
    let opening = parts.extensions.remove::<OnUpgrade>().and_then(|upgrade| {
        Opening::of(
            (&parts.method, &parts.uri, &parts.headers),
            (space, &visit),
            (upgrade, whom, tab.clone()),
        )
    });
    if let Some(opening) = opening {
        if visit.tries() {
            // What comes over it would be the app's to write.
            return Answer::refused_socket().into_response();
        }
        return opening.open(Arc::clone(shared), &kept.channels).await;
    }
    // Pages are kept of the version that runs alone.
    let keeps = signing.is_none() && !visit.tries();
    let address = keeps
        .then(|| Address::of((space, &visit), &parts.method, &parts.headers))
        .flatten()
        .map(|address| address.at(parts.extensions.get()));
    let head = (&parts.method, &parts.headers);
    let told = (signing, apps.witness(space));
    let own = async {
        match visit.clone().signed(head, body, told) {
            Ok(call) => Answer::visited(asked::numbered::called(apps, (space, call), &tab).await),
            Err(unasked) => Answer::unasked(unasked),
        }
    };
    let answer = match address {
        Some(address) => {
            kept.pages
                .answer(shared, (address, &parts.headers, &tab), own)
                .await
        }
        None => own.await,
    };
    let answer = earlier::sent(&visit, (apps, space, &tab), head, answer).await;
    answer.into_response()
}

/// The bytes of the body `arriving` of a request with `parts`, at most what `bodies`
/// lets it have, with who signed the request, if anyone, and what counts the
/// bytes: to be kept until it is answered. What the head alone shows to be in
/// vain is not waited for.
async fn read(
    apps: &impl Apps,
    parts: &Parts,
    (arriving, bodies): (Arriving, Bodies),
) -> Result<(Vec<u8>, Option<Signing>, Load), Answer> {
    let asking = (&parts.method, &parts.uri);
    let checking = || (Deadline::of(apps.now()), apps.trust());
    let forged = |why| {
        Asker::of(&parts.extensions).failed();
        Answer::forged(why)
    };
    let claim = Claim::of(asking, &parts.headers, checking()).map_err(forged)?;
    let whole = arriving.whole(bodies.request()).await;
    let (body, load) = whole.map_err(Answer::unread)?;
    let Some(claim) = claim else {
        return Ok((body, None, load));
    };
    let proven = claim.proven(&body, checking()).map_err(forged)?;
    let signing = proven
        .to(apps, asked::space_of(apps, &parts.uri, &parts.headers))
        .await;
    Ok((body, Some(signing.map_err(forged)?), load))
}

/// Where a browser that visits an app's handler at
/// `/<space>/<app>/` with a `GET` or `HEAD` of `parts` goes instead,
/// when the server serves each app at an origin of its own: there. A page
/// the shared origin served would share what it stores with every other
/// app's. Other methods, as a client's calls make, are answered where
/// they are asked.
fn moving(hosting: Option<&Hosting>, visit: &Visit, parts: &Parts) -> Option<String> {
    let hosting = hosting?;
    let reading = parts.method == Method::GET || parts.method == Method::HEAD;
    if !reading || hosting.hosted(&parts.uri, &parts.headers).is_some() {
        return None;
    }
    Some(visit.moved(hosting))
}

/// The answer to `asked` that `apps` gives, by a request with `headers`: a
/// call is made by whoever `signing` says signed the request, if anyone, and
/// what it burns is put on `tab`. What it holds counts as what `load` does.
async fn called(
    (apps, tab, load): (&impl Apps, &Tab, &Load),
    (asked, headers): (Asked, &HeaderMap),
    signing: Option<Signing>,
) -> Answer {
    match asked {
        Asked::Call { space, call } => match apps.space(&space).await {
            Some(id) => {
                let on = (space.as_str(), Face::Procedures);
                let call = call.of_person(asked::person(headers));
                let call = match signing {
                    Some(signing) => signing.sign(call, on, apps.witness(id)),
                    None => Ok(call),
                };
                match call {
                    Ok(call) => Answer::of(asked::numbered::called(apps, (id, call), tab).await),
                    Err(unasked) => Answer::unasked(unasked),
                }
            }
            None => Answer::unnamed(&space),
        },
        Asked::Search {
            space,
            search,
            quality,
        } => match apps.space(&space).await {
            Some(id) if apps.is_open(id, Door::Searches) => {
                Answer::found(apps.search(id, search, quality).await)
            }
            Some(_) => Answer::closed(&space, Door::Searches),
            None => Answer::unnamed(&space),
        },
        Asked::Ask {
            space,
            question,
            quality,
        } => match apps.space(&space).await {
            Some(id) if apps.is_open(id, Door::Searches) => {
                Answer::answered(apps.ask(id, question, quality).await)
            }
            Some(_) => Answer::closed(&space, Door::Searches),
            None => Answer::unnamed(&space),
        },
        Asked::Query { space, request } => match apps.space(&space).await {
            Some(id) if apps.is_open(id, Door::Queries) => {
                match signing.map(|signing| signing.identity()).transpose() {
                    Ok(signed) => {
                        let number = asked::numbered::drawn(apps.now());
                        let room = Room::sharing(load.another());
                        let answer = apps.query(id, signed, (request, number), room);
                        Answer::queried(answer.await).numbered(number)
                    }
                    Err(unasked) => Answer::unasked(unasked),
                }
            }
            Some(_) => Answer::closed(&space, Door::Queries),
            None => Answer::unnamed(&space),
        },
    }
}

#[cfg(test)]
mod tests;
