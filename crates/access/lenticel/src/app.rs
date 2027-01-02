//! The apps of a daemon's space, and of others that let it in, as services of
//! its program.

use std::sync::Arc;
use std::time::Duration;

use hyper::Request;
use hyper::body::Bytes;
use lenticel_core::{FailureKind, RecordedOutcome, RecordedResponse};
use lenticel_http::{RequestNumber, Service, Serving};
use oleaph_client::{Direct, Error, Shards};
use oleaph_crypto::{Chain, SigningKey};
use oleaph_http::{Inside, Outside, Signer};
use oleaph_shard::SpaceId;
use oleaph_storage::{Access, AppName, Call, DaemonCall, DaemonName, DaemonTurn, Interpreted};
use parking_lot::Mutex;
use tokio::runtime::Handle;
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep};

use crate::claim::Birth;
use crate::names::Names;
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

/// A Byzantine fault tolerant space that lets a daemon call its apps, though
/// the daemon is of another.
///
/// Its members know the daemon by its key alone.
#[derive(Debug)]
pub struct Abroad<S> {
    reached: Reached<S>,
    name: Box<str>,
    key: SigningKey,
}

impl<S: Shards + Send + Sync + 'static> Abroad<S> {
    /// The space called `name` that `shards` reaches through tasks of
    /// `runtime`, whose writes they sign with `key`, the daemon's.
    #[must_use]
    pub fn new(
        shards: Arc<S>,
        (space, name): (SpaceId, &str),
        key: SigningKey,
        runtime: Handle,
    ) -> Self {
        Self {
            reached: Reached::new(shards, space, runtime),
            name: name.into(),
            key,
        }
    }
}

/// What the tasks that make the calls share.
#[derive(Debug)]
struct Called<S> {
    /// What sends the requests that the app awaits, if anything does.
    outside: Option<Arc<Outside>>,
    shards: Arc<S>,
    space: SpaceId,
    app: Inside<S>,
    calling: Calling<S>,
}

/// A daemon that calls apps, and where its Plot is.
#[derive(Debug)]
pub(crate) struct Calling<S> {
    daemon: DaemonName,
    birth: Birth,
    plot: Reached<S>,
    /// A key of the Plot.
    at: Vec<u8>,
    /// The latest turn that no power loss takes from the Plot.
    firm: Mutex<Option<DaemonTurn>>,
}

impl<S: Shards + Send + Sync + 'static> Calling<S> {
    /// The daemon of `names`, made at its `birth`, whose Plot `plot` reaches
    /// and holds the key `at`.
    pub(crate) fn new((plot, at): (Reached<S>, Vec<u8>), names: &Names, birth: &Birth) -> Self {
        Self {
            daemon: names.daemon().clone(),
            birth: birth.clone(),
            plot,
            at,
            firm: Mutex::new(None),
        }
    }

    /// Waits until no power loss takes back that `turn` began: the apps would
    /// take the calls of another turn with its numbers for those of this one.
    async fn begun(&self, turn: DaemonTurn) -> Result<(), Error> {
        if *self.firm.lock() != Some(turn) {
            self.plot.firm(&self.at).await?;
            *self.firm.lock() = Some(turn);
        }
        Ok(())
    }

    /// Which call of the daemon's the request of `number` makes.
    fn numbered(&self, number: RequestNumber) -> (DaemonTurn, DaemonCall) {
        let (turn, since) = (number.turn().turn(), number.turn().since());
        let turn = DaemonTurn::new(self.birth.get(), turn.get(), since.get());
        let call = DaemonCall::new(self.daemon.clone(), turn, number.place());
        (turn, call)
    }
}

impl<S: Shards + Send + Sync + 'static> OleaphApp<S> {
    /// `app` of the daemon's own space, as `calling` calls it. `outside` sends
    /// the requests that the app awaits.
    pub(crate) fn new(calling: Calling<S>, app: AppName, outside: Option<Arc<Outside>>) -> Self {
        Self::called(calling.plot.clone(), app, calling, |app| (app, outside))
    }

    /// `app` of `abroad`, as `calling` calls it.
    pub(crate) fn abroad(abroad: &Abroad<S>, app: AppName, calling: Calling<S>) -> Self {
        let Abroad { reached, name, key } = abroad;
        Self::called(reached.clone(), app, calling, |app| {
            let chain = Chain::direct(key.verifying_key());
            // The members of its committee send what it awaits.
            (app.signing(name, Signer::new(chain, key.clone())), None)
        })
    }

    fn called(
        reached: Reached<S>,
        app: AppName,
        calling: Calling<S>,
        asked: impl FnOnce(Inside<S>) -> (Inside<S>, Option<Arc<Outside>>),
    ) -> Self {
        let (shards, space, runtime) = reached.into_parts();
        let (app, outside) = asked(Inside::new(Arc::clone(&shards), space, app));
        let called = Called {
            outside,
            shards,
            space,
            app,
            calling,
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
        let calling = &self.calling;
        let numbered = number.map(|number| calling.numbered(number));
        let run = |call: Call| {
            let (turn, numbered) = numbered.clone().unzip();
            self.run(call.from_daemon(calling.daemon.clone(), numbered), turn)
        };
        let (parts, body) = self.app.ask(request, run).await.into_parts();
        let headers = parts.headers.iter();
        let headers = headers.map(|(name, value)| (name.to_string(), value.as_bytes().to_vec()));
        RecordedResponse::new(parts.status.as_u16(), headers.collect(), body.into())
    }

    /// Runs `call`.
    async fn once(&self, call: Call) -> Result<Interpreted, Error> {
        let Some(outside) = &self.outside else {
            return Direct::new(&*self.shards).run_call(self.space, &call).await;
        };
        let (shards, space) = (Arc::clone(&self.shards), self.space);
        let calling = outside.calling(|sending| async move {
            let direct = Direct::new(&*shards).fetching(Some(&sending));
            direct.run_call(space, &call).await
        });
        calling.await
    }

    /// Runs `call`, again while no shard tells how it ended, if it then does
    /// no more than once. A call of a `turn` goes once that is sure to have
    /// begun.
    async fn run(&self, call: Call, turn: Option<DaemonTurn>) -> Result<Interpreted, Error> {
        let repeats = call.cause().is_some() || call.access() == Access::Read;
        let began = Instant::now();
        loop {
            let ready = match turn {
                Some(turn) => self.calling.begun(turn).await,
                None => Ok(()),
            };
            let ran = match ready {
                Ok(()) => self.once(call.clone()).await,
                Err(error) => Err(error),
            };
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
