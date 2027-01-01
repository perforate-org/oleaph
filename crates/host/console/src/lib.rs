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
//! GET  /api/logs/<space>?<option>=<value>…
//!                       signed by an operator: what the apps of it logged last on
//!                       the nodes that answer, in JSON
//! GET  /api/apps/<space>
//!                       signed by an operator: the apps of it, with what puts
//!                       their versions and what became of them, in JSON
//! GET  /api/labels/<space>
//!                       signed by an operator: the labels of its graph that they
//!                       were granted to see, in JSON
//! POST /api/queries     signed by an operator, whose body asks a graph something
//!                       in JSON: what it answers them, as they were granted
//! POST /api/links       signed by an operator, whose body names a repository
//!                       in JSON: has its CI jobs put the versions of an app
//! POST /api/rollouts    signed by an operator, whose body says in JSON what is
//!                       to become of an app's version on its way to everybody
//! ```
//!
//! The last two do more than look, and wait for others: for the leader of the
//! meta shard, and the first of them for the service that keeps the repository.
//! What is asked of a graph waits for the shards that hold it.
//!
//! Being an operator lets nobody see what a space keeps: whoever signs is
//! shown of its graph what the space itself granted them.
//!
//! | Status | Why |
//! |--------|-----|
//! | 400 | logs are asked for with an option there is not |
//! | 401 | the request is not signed, or its signature does not check out |
//! | 403 | whoever signed it is no operator, or the invitation is not good |
//! | 404 | there is no such page |
//! | 405 | another method |
//! | 406 | the file is there only packed, as every browser takes it |
//! | 413 | the body is longer than a secret, or than what names some work |
//! | 422 | what was asked for makes no sense, or was not done |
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

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::{Request, Response, StatusCode};
use oleaph_crypto::Principal;
use oleaph_edge::{Arriving, Entrance};
use oleaph_storage::Deadline;
use parking_lot::Mutex;
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::net::TcpListener;

pub use folder::{Folder, Unenrolled};
pub use history::{Measure, Measures};
pub use invitation::{BadInvitation, Invitation, LASTS};
pub use origin::{BadOrigin, Origin};

use crate::history::Minute;
use crate::site::Site;

/// The most bytes the body of a request may hold: a secret, and some.
const MOST_BODY: usize = 256;

/// The same, where it names what an operator wants done.
const MOST_WORK: usize = 16_384;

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

    /// The shape of what it tells of the apps of a space.
    type Apps: Serialize;

    /// The apps of the space with the id `space`, if the node knows one. It
    /// answers from what the node holds, as [`overview`](Self::overview) does.
    fn apps(&self, space: u64) -> Option<Self::Apps>;

    /// The shape of what it tells of the labels of a graph.
    type Labels: Serialize;

    /// The labels of the graph of the space with the id `space` that the
    /// operator `by` was granted to see, or why they are not to be had.
    fn labels(
        &self,
        by: &Principal,
        space: u64,
    ) -> impl Future<Output = Result<Self::Labels, String>>;

    /// The shape of what an operator asks a graph.
    type Question: DeserializeOwned;

    /// The shape of what it answers.
    type Found: Serialize;

    /// What a graph answers the operator `by` to `question`, as they were
    /// granted to see it, or why it does not.
    fn query(
        &self,
        by: &Principal,
        question: Self::Question,
    ) -> impl Future<Output = Result<Self::Found, String>>;

    /// The shape of what names a repository, and the app that its jobs are to
    /// put versions of.
    type Link: DeserializeOwned;

    /// The shape of what the operator is to add to the repository.
    type Linked: Serialize;

    /// Has the jobs of the repository that `link` names put versions of its
    /// app, or says why not.
    fn link(&self, link: Self::Link) -> impl Future<Output = Result<Self::Linked, String>>;

    /// The shape of what is to become of a version of an app on its way to
    /// everybody.
    type Steer: DeserializeOwned;

    /// The shape of how far that version is then.
    type Steered: Serialize;

    /// Does what `steer` says, or says why not.
    fn steer(&self, steer: Self::Steer) -> impl Future<Output = Result<Self::Steered, String>>;

    /// The shape of what it tells the web app of logs.
    type Logs: Serialize;

    /// What the apps of the space with the id `space` logged last, as
    /// `options` narrow it down, each a name and its value: `None` when they
    /// do not. It is called on a thread that may wait, as it does for other
    /// nodes, though for none for long.
    fn logs(&self, space: u64, options: Vec<(String, String)>) -> Option<Self::Logs>;

    /// The shape of what an operator has it do with its GitHub App.
    type Errand: DeserializeOwned;

    /// The shape of what comes of that.
    type Ran: Serialize;

    /// Does the `errand` of the operator `by`, or says why not.
    fn github(
        &self,
        by: &Principal,
        errand: Self::Errand,
    ) -> impl Future<Output = Result<Self::Ran, String>>;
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
    let each = move |request| respond(Arc::clone(&console), request);
    Entrance::plain(listener).each(each).await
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
/// for a disk, and for others.
async fn respond<W: Watched>(
    console: Arc<Console<W>>,
    request: Request<Arriving>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    let (parts, body) = request.into_parts();
    let (body, _load) = match body.whole(answer::most(parts.uri.path())).await {
        Ok(whole) => whole,
        Err(unread) => return Ok(answer::refused(unread.status(), &unread.to_string())),
    };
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
