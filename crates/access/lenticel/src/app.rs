//! The apps of a daemon's space, as services of its program.

use std::sync::Arc;
use std::time::Duration;

use hyper::Request;
use hyper::body::Bytes;
use lenticel_core::{FailureKind, RecordedOutcome, RecordedResponse};
use lenticel_http::{RequestNumber, Service, Serving};
use oleaph_client::{Direct, Error, Shards};
use oleaph_http::Inside;
use oleaph_shard::SpaceId;
use oleaph_storage::{Access, AppName, Call, DaemonCall, DaemonName, DaemonTurn, Interpreted};
use tokio::runtime::Handle;
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep};

use crate::claim::Birth;
use crate::reached::Reached;

/// How long a call is made again while no shard tells how it ended: enough
/// for one whose leader died to elect another, and less than Lenticel waits
/// for the response.
const PATIENCE: Duration = Duration::from_secs(60);

/// How long it waits before it makes a call again.
const PAUSE: Duration = Duration::from_millis(200);

/// An app that a daemon's program calls, by requests to a host of its own.
///
/// The app's shard keeps what it replied to the calls of the daemon's latest
/// turn, in the same write as what they changed. So a turn that starts over
/// finds the replies of the calls it had made, and none of them runs twice.
#[derive(Debug)]
pub struct OleaphApp<S>(Arc<Called<S>>, Handle);

/// What the tasks that make the calls share.
#[derive(Debug)]
struct Called<S> {
    shards: Arc<S>,
    space: SpaceId,
    app: Inside<S>,
    daemon: DaemonName,
    birth: Birth,
}

impl<S: Shards + Send + Sync + 'static> OleaphApp<S> {
    /// `app` of the space that `reached` reaches, as `daemon`, made at its
    /// birth, calls it.
    pub(crate) fn new(
        reached: Reached<S>,
        app: AppName,
        (daemon, birth): (DaemonName, Birth),
    ) -> Self {
        let (shards, space, runtime) = reached.into_parts();
        let app = Inside::new(Arc::clone(&shards), space, app);
        let called = Called {
            shards,
            space,
            app,
            daemon,
            birth,
        };
        Self(Arc::new(called), runtime)
    }
}

impl<S: Shards + Send + Sync + 'static> Service for OleaphApp<S> {
    fn serve(&self, request: Request<Bytes>, number: Option<RequestNumber>) -> Serving {
        let called = Arc::clone(&self.0);
        let mut task = JoinSet::new();
        let answering = async move { called.answer(request, number).await };
        let _abort = task.spawn_on(answering, &self.1);
        Box::pin(async move {
            // The task ends with this future, if nobody waits any more.
            match task.join_next().await {
                Some(Ok(response)) => RecordedOutcome::Response(response),
                Some(Err(_)) | None => RecordedOutcome::TransportFailure {
                    kind: FailureKind::Refused,
                    detail: "the call of the app ended without an answer".to_owned(),
                },
            }
        })
    }
}

impl<S: Shards + Send + Sync + 'static> Called<S> {
    async fn answer(
        &self,
        request: Request<Bytes>,
        number: Option<RequestNumber>,
    ) -> RecordedResponse {
        let numbered = number.map(|number| self.numbered(number));
        let run = |call: Call| self.run(call.from_daemon(self.daemon.clone(), numbered));
        let (parts, body) = self.app.ask(request, run).await.into_parts();
        let headers = parts.headers.iter();
        let headers = headers.map(|(name, value)| (name.to_string(), value.as_bytes().to_vec()));
        RecordedResponse::new(parts.status.as_u16(), headers.collect(), body.into())
    }

    /// Which call of the daemon's the request of `number` makes.
    fn numbered(&self, number: RequestNumber) -> DaemonCall {
        let (turn, since) = (number.turn().turn(), number.turn().since());
        let turn = DaemonTurn::new(self.birth.get(), turn.get(), since.get());
        DaemonCall::new(self.daemon.clone(), turn, number.place())
    }

    /// Runs `call`, again while no shard tells how it ended, if it then does
    /// no more than once.
    async fn run(&self, call: Call) -> Result<Interpreted, Error> {
        let repeats = call.cause().is_some() || call.access() == Access::Read;
        let began = Instant::now();
        loop {
            let ran = Direct::new(&*self.shards).run_call(self.space, &call).await;
            let untold = matches!(
                ran,
                Err(Error::Uncertain | Error::Unanswered | Error::Contended)
            );
            if !(untold && repeats) || began.elapsed() >= PATIENCE {
                return ran;
            }
            sleep(PAUSE).await;
        }
    }
}
