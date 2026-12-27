//! Oleaph Search's HTTP entry point: documents, each a JSON object, go
//! into indexes and are searched for.
//!
//! ```text
//! GET    /health
//! GET    /indexes
//! DELETE /indexes/<index>
//! POST   /indexes/<index>/documents
//! GET    /indexes/<index>/documents/<id>
//! DELETE /indexes/<index>/documents/<id>
//! POST   /indexes/<index>/documents/delete
//! POST   /indexes/<index>/search
//! POST   /search
//! GET    /sources
//! GET    /keys
//! POST   /keys
//! DELETE /keys/<id>
//! ```
//!
//! Every body, sent or answered, is JSON. An index is made as its first
//! document is put, and named as [`IndexName`] says.
//!
//! The body that puts documents holds one, several one after another (such
//! as one a line, NDJSON), or an array of them. Each names itself by its
//! `id`, a string or an integer ([`Id`]), and takes the place of the document
//! that had the same. All are stored or none is, and `{"stored": <count>}`
//! is answered once searches find them: whoever searches after it need not
//! wait. Were they stored but not indexed, the status is `202 Accepted`
//! rather than `200 OK`, and they are found a little later.
//!
//! `documents/delete` takes `{"ids": [<id>, …]}`. What removes documents
//! answers `204 No Content` once no search finds them, or `202 Accepted`
//! as above; it does not say whether they were there.
//!
//! A search is, with every part of it left out at will,
//!
//! ```text
//! {"q": "linen shirt", "limit": 20, "offset": 0,
//!  "filter": "price < 20000 AND brand IN ('foo', 'bar')",
//!  "sort": ["price:asc"], "facets": ["brand", "price"], "facet_limit": 100,
//!  "highlight": ["name"], "snippet": ["description"], "snippet_length": 160}
//! ```
//!
//! and answers
//!
//! ```text
//! {"hits": [{"id": "a1", "score": 0.93, "text": "…", "document": {…},
//!            "highlight": {"name": "<mark>Linen</mark> <mark>shirts</mark>"},
//!            "snippet": {"description": "…woven of <mark>linen</mark>…"}}, …],
//!  "total": 48,
//!  "facets": {"brand": {"values": [{"value": "foo", "count": 31}, …], "distinct": 2},
//!             "price": {"values": […], "distinct": 40, "min": 980, "max": 19800}}}
//! ```
//!
//! - `q`: words. Every document is found by none, in the order of the ids.
//! - `limit`, `offset`: the most documents to answer with, 20 unless given
//!   and at most 100, and how many to pass over before them. Both together
//!   are at most 10,000.
//! - `filter`: a condition as after `WHERE` in SQL ([`read_filter`](oleaph_index::read_filter)).
//! - `sort`: fields, each with `:asc` or `:desc`, to put the documents in
//!   order by instead of by how well they match. What has none of the words
//!   but comes near in meaning is not found then, unless nothing has any.
//! - `facets`, `facet_limit`: fields to count the values of among all there
//!   is to find, and how many of each to tell, the commonest first: 100
//!   unless given and at most 1,000. `distinct` is how many values there
//!   are; `min` and `max` are of the numbers.
//! - `highlight`, `snippet`, `snippet_length`: fields to show with the words
//!   in them marked, whole or an excerpt around the words of so many
//!   characters at most: 160 unless given and at most 1,000. They are
//!   HTML, escaped but for the `<mark>`s, and an array of them where the
//!   field has an array. The field `*` stands for all that hold a text.
//!
//! `text` is the passage of the document that matched best. Scores compare
//! only within one answer, and are absent from one in another order. `total`
//! is how many documents there are to find ([`Query`]).
//!
//! `/search` takes several searches at once, 50 at most, each with its
//! `index`: `{"searches": [{"index": "goods", "q": "shirt"}, …]}`. It answers
//! `{"results": [{"hits": …}, …]}` in the same order, or with why one of them
//! has no answer.
//!
//! An index may have its documents from elsewhere, such as a table of a
//! database. They are changed there alone: what puts or removes any here is
//! answered `409 Conflict`. `/sources` answers how each of these indexes
//! does, `{"sources": [{"index": "goods", "state": "following", …}, …]}`.
//!
//! What cannot be answered is told as RFC 9457 has it, in
//! `application/problem+json`: `{"status": 404, "title": "Not Found",
//! "detail": "there is no index shoes"}`.
//!
//! # Keys
//!
//! A server asks for keys or does not ([`Access`]). One that does not is to
//! listen on the machine's own addresses alone, and turns away what a web
//! page the user visits could send it there (`403`): a request with an
//! `Origin`, or to a `Host` that is not the machine itself.
//!
//! One that does answers whoever shows a key as `Authorization: Bearer
//! <key>`, pages of every origin too: `401` without one that holds, and `403`
//! to what the key is not for. `/health` alone takes none. It is started with
//! a key that may do everything. `POST /keys` makes others:
//!
//! ```text
//! {"name": "shop", "rights": ["search"], "indexes": ["goods", "dev-*"], "expires": 1830000000}
//! ```
//!
//! - `rights`: of `search`; `documents`, to put, read and remove documents;
//!   and `admin`, which is everything, on every index.
//! - `indexes`: names, or how they begin with a `*` after it; every one
//!   unless given.
//! - `expires`: when it ends, in seconds since 1970; never unless given.
//!
//! The answer, `201 Created`, is the same with the `id` of the key and the
//! `key` itself, which is told this once: the server keeps a hash of it.
//! `GET /keys` answers `{"keys": [{"id": …, "rights": …}, …]}`, and
//! `DELETE /keys/<id>` ends a key and all that were made of it.
//!
//! Whoever holds a key can narrow it to a `filter`, `indexes` and an
//! `expires` without asking the server, and hand that out: a narrowed key
//! searches and does nothing else. [`Key`] says how. The filter hides
//! documents, not how common their words are among all, which scores tell of.

mod access;
mod answer;
mod asked;
mod document;
mod grant;
mod key;
mod name;
mod searching;
mod shelf;
mod showing;

use std::convert::Infallible;
use std::sync::Arc;

use futures_util::future::try_join_all;
use http_body_util::{BodyExt as _, Full, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::header::{
    ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS, ACCESS_CONTROL_ALLOW_ORIGIN,
    ACCESS_CONTROL_MAX_AGE, HeaderValue,
};
use hyper::service::service_fn;
use hyper::{Method, Request, Response};
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use tokio::task::spawn_blocking;

pub use crate::access::Access;
pub use crate::document::{BadId, Document, Id};
pub use crate::grant::Grant;
pub use crate::key::{BadKey, Key, KeyId};
pub use crate::name::{BadIndexName, IndexName};
pub use crate::shelf::{Found, Hit, Kept, Shelf, Sourced, Unserved};
pub use oleaph_index::{Facet, Query, Words};

use crate::access::{Barred, Gate, Keys};
use crate::answer::{Answer, Shone};
use crate::asked::{Asked, Search, Unasked};
use crate::grant::Terms;

/// The longest body a request may have, in bytes: 32 MiB. What it
/// puts is one record of the log, which holds no more than 64 MiB.
pub const MOST_BODY: usize = 32 << 20;

/// How long a browser may take it that pages can ask, in seconds: a day,
/// which is the most that any keeps to.
const PREFLIGHT_KEPT: &str = "86400";

/// What answers requests from a shelf.
#[derive(Debug)]
pub struct Server<S> {
    shelf: Arc<S>,
    gate: Gate,
}

/// Why a request is not answered what it asks.
#[derive(Debug, thiserror::Error)]
enum Untold {
    #[error(transparent)]
    Unasked(#[from] Unasked),
    #[error(transparent)]
    Unserved(#[from] Unserved),
}

impl From<Barred> for Untold {
    fn from(barred: Barred) -> Self {
        Self::Unasked(barred.into())
    }
}

impl<S: Shelf> Server<S> {
    /// One that answers from `shelf` those that `access` lets in.
    ///
    /// # Errors
    ///
    /// When `shelf` does not tell which keys were made.
    pub async fn open(shelf: Arc<S>, access: &Access) -> Result<Self, Unserved> {
        let grants = match access {
            Access::Local => Vec::new(),
            Access::Keyed(_) => shelf.grants().await?,
        };
        let gate = Gate::new(access, grants);
        Ok(Self { shelf, gate })
    }

    /// Answers the HTTP/1.1 requests of every connection to `listener`,
    /// until the task that runs it is dropped.
    pub async fn serve(self, listener: TcpListener) -> Infallible {
        let server = Arc::new(self);
        loop {
            let stream = oleaph_doors::next(&listener).await;
            let answering = Arc::clone(&server);
            let service = service_fn(move |request| Arc::clone(&answering).respond(request));
            drop(tokio::spawn(async move {
                // A connection that breaks ends; the others go on.
                let _ended = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            }));
        }
    }

    /// The response to `request`.
    async fn respond(
        self: Arc<Self>,
        request: Request<Incoming>,
    ) -> Result<Response<Full<Bytes>>, Infallible> {
        let is_preflight = request.method() == Method::OPTIONS;
        let mut response = if is_preflight && self.gate.keys().is_ok() {
            // It has no key: the browser asks whether the page may show one.
            preflighted()
        } else {
            let answer = self.answer(request).await;
            let answer = answer.unwrap_or_else(|untold| match untold {
                Untold::Unasked(unasked) => Answer::unasked(&unasked),
                Untold::Unserved(unserved) => Answer::unserved(&unserved),
            });
            answer.into_response()
        };
        if self.gate.keys().is_ok() {
            // What lets a page ask is its key, not whose page it is.
            let every = HeaderValue::from_static("*");
            let _none = response
                .headers_mut()
                .insert(ACCESS_CONTROL_ALLOW_ORIGIN, every);
        }
        Ok(response)
    }

    async fn answer(&self, request: Request<Incoming>) -> Result<Answer, Untold> {
        Ok(match self.read(request).await? {
            Asked::Health => Answer::healthy(),
            Asked::Names(among) => {
                let mut names = self.shelf.names().await?;
                names.retain(|name| among.iter().all(|some| some.has(name)));
                Answer::names(&names)
            }
            Asked::Drop(index) => {
                self.shelf.drop_index(&index).await?;
                Answer::nothing()
            }
            Asked::Put(index, documents) => {
                let count = documents.len();
                Answer::stored(count, self.shelf.put(&index, documents).await?)
            }
            Asked::Get(index, id) => self.shelf.get(&index, &id).await?.map_or_else(
                || Answer::no_document(&index, &id),
                |document| Answer::document(&document),
            ),
            Asked::Remove(index, ids) => Answer::removed(self.shelf.remove(&index, ids).await?),
            Asked::Search(search) => {
                let found = self.found(search).await?;
                written(move || Answer::found(&found)).await?
            }
            Asked::Searches(searches) => {
                let found = searches.into_iter().map(|search| self.found(search));
                let found = try_join_all(found).await?;
                written(move || Answer::each_found(&found)).await?
            }
            Asked::Sources => Answer::sources(&self.shelf.sources().await?),
            Asked::Keys => Answer::keys(&self.gate.keys()?.made()),
            Asked::Make(terms) => self.make(self.gate.keys()?, terms).await?,
            Asked::Forget(id) => self.forget(self.gate.keys()?, &id).await?,
        })
    }

    async fn found(&self, search: Search) -> Result<Shone, Unserved> {
        let (index, query, showing) = search.into_parts();
        let found = self.shelf.search(&index, query).await?;
        Ok(Shone::new(found, showing))
    }

    /// What `request` asks, as far as whoever sent it may.
    async fn read(&self, request: Request<Incoming>) -> Result<Asked, Unasked> {
        let (parts, body) = request.into_parts();
        let (method, path) = (&parts.method, parts.uri.path());
        if self.gate.keys().is_ok() && path == "/health" {
            // What watches the server needs no key for it.
            return Asked::new(method, path, &[]);
        }
        // Before the body, which may be long.
        let pass = self.gate.pass(&parts.headers)?;
        let body = Limited::new(body, MOST_BODY).collect().await;
        let body = body.map_err(|_| Unasked::TooLong)?.to_bytes();
        Ok(pass.admit(Asked::new(method, path, &body)?)?)
    }

    /// Makes a key of `terms`.
    async fn make(&self, keys: &Keys, terms: Terms) -> Result<Answer, Unserved> {
        let key = Key::random().map_err(|error| Unserved::Failed(error.to_string()))?;
        let grant = Grant::new(&key, terms);
        self.shelf.keep(&grant).await?;
        let answer = Answer::made(&key, &grant);
        keys.add(grant);
        Ok(answer)
    }

    /// Has the key `id` open nothing any more, nor those made of it.
    async fn forget(&self, keys: &Keys, id: &KeyId) -> Result<Answer, Unserved> {
        if !keys.has(id) {
            return Ok(Answer::no_key(id));
        }
        self.shelf.forget(id).await?;
        keys.forget(id);
        Ok(Answer::nothing())
    }
}

/// The answer that `write` writes, on a thread of its own: documents may be
/// long, and there may be many.
async fn written(write: impl FnOnce() -> Answer + Send + 'static) -> Result<Answer, Unserved> {
    let written = spawn_blocking(write).await;
    written.map_err(|error| Unserved::Failed(error.to_string()))
}

/// The answer to a browser that asks what a page may ask.
fn preflighted() -> Response<Full<Bytes>> {
    let mut response = Answer::nothing().into_response();
    for (name, value) in [
        (ACCESS_CONTROL_ALLOW_METHODS, "GET, POST, DELETE"),
        (ACCESS_CONTROL_ALLOW_HEADERS, "authorization, content-type"),
        (ACCESS_CONTROL_MAX_AGE, PREFLIGHT_KEPT),
    ] {
        let value = HeaderValue::from_static(value);
        let _none = response.headers_mut().insert(name, value);
    }
    response
}

#[cfg(test)]
mod tests;
