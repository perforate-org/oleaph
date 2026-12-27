//! Oleaph's console in the browser, which each node serves to its
//! operators.
//!
//! The console answers with what the node itself knows, and who may open it
//! is kept in files in the node's own directory ([`Folder`]). So it opens
//! while a shard has no leader, which is when an operator needs it most:
//! nothing here waits for a majority of anything.
//!
//! The web app is in the crate itself: `web/build.sh` makes it, and
//! `build.rs` builds in what that left. Without it, the crate builds as
//! well, and a page says so.
//!
//! There are no passwords. Whoever has a shell on the node's machine makes
//! an [`Invitation`], a secret that is good once and for ten minutes, and
//! opens it as a link. The browser makes a key of its own, signs its request
//! with it as a caller of an app does ([`oleaph_http`]), and hands the secret
//! in: from then on that key is an operator's.
//!
//! ```text
//! GET  /<path>          the web app
//! POST /api/operators   signed by the new key, whose body is the secret
//! GET  /api/overview    signed by an operator: what the node sees, in JSON
//! GET  /api/history/<space>
//!                       signed by an operator: what the node served of it, each
//!                       minute of the last day, in JSON
//! ```
//!
//! | Status | Why |
//! |--------|-----|
//! | 401 | the request is not signed, or its signature does not check out |
//! | 403 | whoever signed it is no operator, or the invitation is not good |
//! | 404 | there is no such page |
//! | 405 | another method |
//! | 406 | the file is there only packed, as every browser takes it |
//! | 413 | the body is longer than a secret |
//! | 500 | the node's directory could not be read or written |
//!
//! A refusal says why, as `{"error": "…"}`. The secret of a link follows its
//! `#`, which a browser sends to no server, so that no log of a proxy holds
//! one. A browser signs only in a secure context: at `https`, or on the
//! machine itself ([`Origin`]).

mod answer;
mod folder;
mod history;
mod invitation;
mod origin;
mod site;

use std::convert::Infallible;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use http_body_util::{BodyExt as _, Full, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use oleaph_storage::Deadline;
use parking_lot::Mutex;
use serde::Serialize;
use tokio::net::TcpListener;

pub use folder::{Folder, Unenrolled};
pub use history::{Measure, Measures};
pub use invitation::{BadInvitation, Invitation, LASTS};
pub use origin::{BadOrigin, Origin};

use crate::history::Minute;
use crate::site::Site;

/// The most bytes the body of a request may hold: a secret, and some.
const MOST_BODY: usize = 256;

/// How often the node is measured.
const MEASURED: Duration = Duration::from_secs(10);

/// What a console shows: a node, as it sees itself and its cluster.
pub trait Watched: Send + Sync + 'static {
    /// The shape of what it tells the web app.
    type Overview: Serialize;

    /// What the node sees now. It answers from what the node holds, and
    /// waits for no other node.
    fn overview(&self) -> Self::Overview;

    /// What the node serves now of each space that it leads a shard of,
    /// averaged over the ten seconds before.
    fn measures(&self) -> Measures;
}

/// A console: who may open it, and what it shows them.
#[derive(Debug)]
struct Console<W> {
    folder: Folder,
    watched: W,
    site: Site,
    /// What this minute comes to so far.
    minute: Mutex<Minute>,
}

/// Serves the console of the node `watched` to the operators `folder`
/// keeps, over each connection to `listener`, until the task that runs it is
/// dropped.
pub async fn serve<W: Watched>(listener: TcpListener, folder: Folder, watched: W) {
    let console = Arc::new(Console {
        folder,
        watched,
        site: Site::BUILT,
        minute: Mutex::default(),
    });
    let _never = tokio::join!(
        accept(listener, Arc::clone(&console)),
        record(console, MEASURED, || Deadline::of(SystemTime::now()))
    );
}

/// Answers each connection to `listener` with `console`.
async fn accept<W: Watched>(listener: TcpListener, console: Arc<Console<W>>) -> Infallible {
    loop {
        let stream = oleaph_doors::next(&listener).await;
        let console = Arc::clone(&console);
        let service = service_fn(move |request| respond(Arc::clone(&console), request));
        drop(tokio::spawn(async move {
            // A connection that breaks ends; the others go on.
            let _ended = hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(stream), service)
                .await;
        }));
    }
}

/// Measures what `console` watches, `every` so often, and keeps what each
/// minute of `clock` came to.
async fn record<W, C>(console: Arc<Console<W>>, every: Duration, clock: C) -> Infallible
where
    W: Watched,
    C: Fn() -> Deadline + Send,
{
    let mut rounds = tokio::time::interval(every);
    loop {
        let _now = rounds.tick().await;
        let measures = console.watched.measures();
        let past = console.minute.lock().add(measures, clock());
        let Some(point) = past else {
            continue;
        };
        let history = console.folder.history();
        // A minute that the disk does not take is missing, and no more.
        let _kept = tokio::task::spawn_blocking(move || history.keep(&point)).await;
    }
}

/// The response of `console` to `request`, made on a thread that may wait
/// for a disk.
async fn respond<W: Watched>(
    console: Arc<Console<W>>,
    request: Request<Incoming>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    let (parts, body) = request.into_parts();
    let Ok(body) = Limited::new(body, MOST_BODY).collect().await else {
        let refused = answer::refused(StatusCode::PAYLOAD_TOO_LARGE, "the body is too long");
        return Ok(refused);
    };
    let body = body.to_bytes();
    let answering = tokio::task::spawn_blocking(move || {
        let now = Deadline::of(SystemTime::now());
        console.answer(&parts, &body, now)
    });
    Ok(answering.await.unwrap_or_else(|_| {
        answer::refused(StatusCode::INTERNAL_SERVER_ERROR, "the console failed")
    }))
}

#[cfg(test)]
mod tests;
