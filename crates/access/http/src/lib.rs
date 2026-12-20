//! OleaphDB's HTTP entry point: a request calls a procedure of an app a
//! namespace installed.
//!
//! A request names the namespace, the app and the procedure in its path,
//! and the key prefixes the call may touch and its arguments in its
//! query:
//!
//! ```text
//! GET  /<namespace>/<app>/<procedure>?key=<prefix>&arg=<argument>
//! POST /<namespace>/<app>/<procedure>?key=<prefix>&arg=<argument>
//! ```
//!
//! The prefixes are named from the app's space, `app/<app>/`, as its
//! procedures name keys; a request that names none lets the call touch the
//! whole space. A `shared=<prefix>` field declares keys outside the space,
//! named as they are, which the namespace must grant the app (`403`
//! otherwise).
//!
//! An app that exports an HTTP handler (`wasi:http/incoming-handler`)
//! answers every request under its path instead, as the namespace
//! installed it ([`Apps::face`]):
//!
//! ```text
//! <any method> /<namespace>/<app>/<rest>?<query>
//! ```
//!
//! Its handler is asked for `/<rest>?<query>`, with the request's method,
//! headers and body, and its response is the answer: its status, its
//! headers but those of the connection, and its body. `GET` and `HEAD`
//! are queries; `POST`, `PUT`, `PATCH` and `DELETE` are updates; another
//! method answers `405`. A handler that traps, or gives no whole
//! response, answers `500` and says why.
//!
//! A `GET` of a namespace's `_search` searches its passages instead:
//!
//! ```text
//! GET /<namespace>/_search?q=<query>&most=<hits>&quality=<declared|fast|judged>
//! ```
//!
//! It answers `200 OK` with a JSON object, `{"hits": [{"key", "passage",
//! "text", "score"}, …]}`, best first, at most `most` of them (10 unless
//! given, and at most [`oleaph_client::MOST_HITS`]), ranked as `quality`
//! says ([`oleaph_client::Quality`]: unless given, as the namespace
//! declares, judged when it is searchable as `judged`). A key that is not
//! UTF-8 is shown with its bad bytes replaced. The namespace must be
//! searchable; `503` says that a shard's leader keeps no index of it.
//!
//! A `POST` to a namespace's `_ask` asks the question its body holds, in
//! UTF-8:
//!
//! ```text
//! POST /<namespace>/_ask?quality=<declared|fast|judged>
//! ```
//!
//! It answers `200 OK` with `{"answer": "passages", "passages": […]}`, the
//! hits of a search for the question as above; `answer` says how it was
//! answered.
//!
//! Each `key` and `arg` may repeat, and is percent-decoded into bytes
//! (`+` stays `+`). A body that is not empty is the last argument. `GET`
//! is a query: the call may only read, so a node that leads the shard
//! answers it without the log. `POST`, `PUT`, `PATCH` and `DELETE` are
//! updates: every replica runs the call as it applies it.
//!
//! The answer is the procedure's reply, `200 OK` when it ended well and
//! `422 Unprocessable Content` when it failed and wrote nothing. A call
//! the database could not run answers another status and says why:
//!
//! | Status | Why |
//! |--------|-----|
//! | 400 | the request is not of the form above, or the call touched a key under no prefix it declares, or its keys lie on several shards |
//! | 403 | only apps may write the namespace (not an app's call) |
//! | 404 | there is no such namespace, or it has not installed the app |
//! | 405 | another method |
//! | 409 | other writes came first, every time it tried |
//! | 413 | the body is longer than [`MOST_BODY`] |
//! | 429 | the app burned the fuel its namespace gives it for the day |
//! | 500 | the shard failed |
//! | 503 | no leader answered: the call did not apply |
//! | 504 | no leader answered once it was sent: the call may or may not have applied |
//! | 507 | the app stores more than its namespace lets it, and the call writes |

mod answer;
mod asked;
mod outcall;

use std::convert::Infallible;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use http_body_util::{BodyExt as _, Full, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use oleaph_client::Error;
use oleaph_client::{Answered, Hit, Quality, Search};
use oleaph_shard::NamespaceId;
use oleaph_storage::{AppName, Call, Face, Interpreted};
use tokio::net::TcpListener;

use crate::answer::Answer;
use crate::asked::{Asked, Visit};

pub use outcall::{Sender, Unmade, is_public};

/// The most bytes a request's body may hold.
pub const MOST_BODY: usize = 1 << 20;

/// How long [`serve`] pauses after it fails to accept a connection, so a
/// listener out of file descriptors does not spin.
const ACCEPT_PAUSE: Duration = Duration::from_millis(50);

/// The namespaces and the calls of their apps a server reaches.
pub trait Apps: Send + Sync + 'static {
    /// The namespace called `name`, if there is one.
    fn namespace(&self, name: &str) -> impl Future<Output = Option<NamespaceId>> + Send;

    /// How `app`, as `namespace` installed it, meets the web: by its
    /// procedures unless the server learns it has an HTTP handler.
    fn face(&self, _namespace: NamespaceId, _app: &AppName) -> impl Future<Output = Face> + Send {
        async { Face::Procedures }
    }

    /// Runs `call` on `namespace`: whether it ended well, and what it
    /// replied.
    fn call(
        &self,
        namespace: NamespaceId,
        call: Call,
    ) -> impl Future<Output = Result<Interpreted, Error>> + Send;

    /// The passages of `namespace` that best match `search`, best first,
    /// ranked as `quality` says.
    fn search(
        &self,
        namespace: NamespaceId,
        search: Search,
        quality: Quality,
    ) -> impl Future<Output = Result<Vec<Hit>, Error>> + Send;

    /// The answer to `question` from what `namespace` holds, a search
    /// for it ranked as `quality` says.
    fn ask(
        &self,
        namespace: NamespaceId,
        question: String,
        quality: Quality,
    ) -> impl Future<Output = Result<Answered, Error>> + Send;
}

/// Answers the HTTP/1.1 requests of every connection to `listener` with
/// the calls they ask `apps` for, until the task that runs it is
/// dropped.
pub async fn serve<A: Apps>(listener: TcpListener, apps: Arc<A>) {
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            tokio::time::sleep(ACCEPT_PAUSE).await;
            continue;
        };
        let apps = Arc::clone(&apps);
        let service = service_fn(move |request| answer(Arc::clone(&apps), request));
        drop(tokio::spawn(async move {
            // A connection that breaks ends; the others go on.
            let _ended = hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(stream), service)
                .await;
        }));
    }
}

/// The response to `request`.
async fn answer<A: Apps>(
    apps: Arc<A>,
    request: Request<Incoming>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    let (parts, body) = request.into_parts();
    let Ok(body) = Limited::new(body, MOST_BODY).collect().await else {
        return Ok(Answer::too_long().into_response());
    };
    let body = body.to_bytes().to_vec();
    let apps = apps.as_ref();
    let visit = Visit::of(&parts.uri);
    let handled = match &visit {
        Some(visit) => visit.handled(apps).await,
        None => None,
    };
    if let (Some(visit), Some(namespace)) = (visit, handled) {
        let answer = match visit.call(&parts.method, &parts.headers, body) {
            Ok(call) => Answer::visited(apps.call(namespace, call).await),
            Err(unasked) => Answer::unasked(unasked),
        };
        return Ok(answer.into_response());
    }
    let answer = match Asked::new(&parts.method, &parts.uri, body) {
        Ok(asked) => called(apps, asked).await,
        Err(unasked) => Answer::unasked(unasked),
    };
    Ok(answer.into_response())
}

/// The answer to `asked` that `apps` gives.
async fn called(apps: &impl Apps, asked: Asked) -> Answer {
    match asked {
        Asked::Call { namespace, call } => match apps.namespace(&namespace).await {
            Some(id) => Answer::of(apps.call(id, call).await),
            None => Answer::unnamed(&namespace),
        },
        Asked::Search {
            namespace,
            search,
            quality,
        } => match apps.namespace(&namespace).await {
            Some(id) => Answer::found(apps.search(id, search, quality).await),
            None => Answer::unnamed(&namespace),
        },
        Asked::Ask {
            namespace,
            question,
            quality,
        } => match apps.namespace(&namespace).await {
            Some(id) => Answer::answered(apps.ask(id, question, quality).await),
            None => Answer::unnamed(&namespace),
        },
    }
}

#[cfg(test)]
mod tests;
