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
//! A search is `{"q": <words>, "limit": <count>}`, for at most `limit`
//! documents ([`Search::DEFAULT_LIMIT`] unless given, and at most
//! [`Search::MOST`]), and answers
//!
//! ```text
//! {"hits": [{"id": "a1", "score": 0.93, "text": "…", "document": {…}}, …]}
//! ```
//!
//! best first. `text` is the passage of the document that matched best.
//! Scores compare only within one answer.
//!
//! What cannot be answered is told as RFC 9457 has it, in
//! `application/problem+json`: `{"status": 404, "title": "Not Found",
//! "detail": "there is no index shoes"}`.
//!
//! Nobody is asked who they are yet, so the server is to listen on the
//! machine's own addresses alone, and turns away what a web page the user
//! visits could send it there (`403`): a request with an `Origin`, or to a
//! `Host` that is not the machine itself.

mod answer;
mod asked;
mod document;
mod name;
mod shelf;

use std::convert::Infallible;
use std::sync::Arc;

use http_body_util::{BodyExt as _, Full, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;

pub use crate::document::{BadId, Document, Id};
pub use crate::name::{BadIndexName, IndexName};
pub use crate::shelf::{Hit, Kept, Search, Shelf, Unserved};

use crate::answer::Answer;
use crate::asked::{Asked, Unasked, is_local};

/// The longest body a request may have, in bytes: 32 MiB. What it
/// puts is one record of the log, which holds no more than 64 MiB.
pub const MOST_BODY: usize = 32 << 20;

/// Answers the HTTP/1.1 requests of every connection to `listener` from
/// `shelf`, until the task that runs it is dropped.
pub async fn serve<S: Shelf>(listener: TcpListener, shelf: Arc<S>) {
    loop {
        let stream = oleaph_doors::next(&listener).await;
        let shelf = Arc::clone(&shelf);
        let service = service_fn(move |request| respond(Arc::clone(&shelf), request));
        drop(tokio::spawn(async move {
            // A connection that breaks ends; the others go on.
            let _ended = hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(stream), service)
                .await;
        }));
    }
}

/// The response to `request`.
async fn respond<S: Shelf>(
    shelf: Arc<S>,
    request: Request<Incoming>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    let answer = match read(request).await {
        Ok(asked) => done(shelf.as_ref(), asked).await,
        Err(unasked) => Answer::unasked(&unasked),
    };
    Ok(answer.into_response())
}

/// What `request` asks.
async fn read(request: Request<Incoming>) -> Result<Asked, Unasked> {
    let (parts, body) = request.into_parts();
    if !is_local(&parts.headers) {
        return Err(Unasked::Elsewhere);
    }
    let body = Limited::new(body, MOST_BODY).collect().await;
    let body = body.map_err(|_| Unasked::TooLong)?.to_bytes();
    Asked::new(&parts.method, parts.uri.path(), &body)
}

/// The answer to `asked` from `shelf`.
async fn done(shelf: &impl Shelf, asked: Asked) -> Answer {
    let answer = match asked {
        Asked::Health => Ok(Answer::healthy()),
        Asked::Names => shelf.names().await.map(|names| Answer::names(&names)),
        Asked::Drop(index) => shelf.drop_index(&index).await.map(|()| Answer::nothing()),
        Asked::Put(index, documents) => {
            let count = documents.len();
            let kept = shelf.put(&index, documents).await;
            kept.map(|kept| Answer::stored(count, kept))
        }
        Asked::Get(index, id) => match shelf.get(&index, &id).await {
            Ok(Some(document)) => Ok(Answer::document(&document)),
            Ok(None) => Ok(Answer::no_document(&index, &id)),
            Err(unserved) => Err(unserved),
        },
        Asked::Remove(index, ids) => shelf.remove(&index, ids).await.map(Answer::removed),
        Asked::Search(index, search) => {
            let hits = shelf.search(&index, search).await;
            hits.map(|hits| Answer::found(&hits))
        }
    };
    answer.unwrap_or_else(|unserved| Answer::unserved(&unserved))
}

#[cfg(test)]
mod tests;
