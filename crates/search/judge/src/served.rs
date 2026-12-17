//! The judge a node runs beside it: llama.cpp's server on a model file
//! named by its digest, started again whenever it stops.

use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use oleaph_infer::{LoadError, ModelFile};
use tokio::process::{Child, Command};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::endpoint::{Endpoint, Misjudged};
use crate::{Judged, Passage};

/// How long a server may take to load its model before it is started
/// again: a model of gigabytes is read and moved to the GPU first.
const LOADING: Duration = Duration::from_secs(600);

/// How often a loading server is asked whether it is ready.
const POLL: Duration = Duration::from_millis(250);

/// How long the judge waits before it starts a server that stopped; the
/// wait doubles each time one stops again before it was ready, up to
/// [`MOST_PAUSE`].
const FIRST_PAUSE: Duration = Duration::from_millis(500);

/// The longest wait before a server that stopped is started again.
const MOST_PAUSE: Duration = Duration::from_secs(60);

/// How long the judge waits for an answer once ready.
const PATIENCE: Duration = Duration::from_secs(120);

/// The context, in tokens, the server reads a request in: what
/// [`PER_REQUEST`](crate::PER_REQUEST) passages need.
const CONTEXT: &str = "16384";

/// How a node runs its judge: llama.cpp's `llama-server`, or a program
/// that takes its options, on a model file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    program: PathBuf,
    model: ModelFile,
}

impl Launch {
    /// `program` serving the decision model `model`.
    #[must_use]
    pub fn new(program: impl Into<PathBuf>, model: ModelFile) -> Self {
        Self {
            program: program.into(),
            model,
        }
    }

    /// The server on a free local port, its output but errors left out:
    /// a node's own output is its console's.
    fn start(&self) -> Option<(Child, Endpoint)> {
        let port = free_port()?;
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let model = self.model.digest().to_string();
        let child = Command::new(&self.program)
            .arg("--model")
            .arg(self.model.path())
            .args(["--alias", &model, "--host", "127.0.0.1"])
            .args(["--port", &port.to_string()])
            .args(["--ctx-size", CONTEXT, "--batch-size", CONTEXT])
            .args(["--ubatch-size", CONTEXT])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .ok()?;
        Some((child, Endpoint::new(addr, model, PATIENCE)))
    }
}

/// A port no one listens on now. Another program may take it before the
/// server does; the server then stops, and is started again on another.
fn free_port() -> Option<u16> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).ok()?;
    listener.local_addr().ok().map(|addr| addr.port())
}

/// Whether the judge answers now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Readiness {
    /// Its server is loading the model, or starting again.
    Loading,
    /// It answers.
    Ready,
}

/// The judge a node runs: its server, started again whenever it stops,
/// and stopped once this is dropped.
#[derive(Debug)]
pub struct Judge {
    ready: watch::Receiver<Option<Endpoint>>,
    watching: JoinHandle<()>,
}

impl Judge {
    /// Starts the judge `launch` says on this runtime, once the model's
    /// bytes have the digest that names it: reading a model of gigabytes
    /// takes seconds, so call it where blocking is allowed.
    ///
    /// # Errors
    ///
    /// As [`ModelFile::verify`].
    pub fn serve(launch: Launch) -> Result<Self, LoadError> {
        launch.model.verify()?;
        let (tell, ready) = watch::channel(None);
        let watching = tokio::spawn(watch_over(launch, tell));
        Ok(Self { ready, watching })
    }

    /// Whether it answers now.
    #[must_use]
    pub fn readiness(&self) -> Readiness {
        if self.ready.borrow().is_some() {
            Readiness::Ready
        } else {
            Readiness::Loading
        }
    }

    /// As [`Endpoint::judged`], once the server is ready.
    ///
    /// # Errors
    ///
    /// [`Misjudged::Loading`] until then, and as [`Endpoint::judged`].
    pub async fn judged(
        &self,
        question: &str,
        passages: &[Passage<'_>],
    ) -> Result<Vec<Judged>, Misjudged> {
        let endpoint = self.ready.borrow().clone().ok_or(Misjudged::Loading)?;
        endpoint.judged(question, passages).await
    }
}

impl Drop for Judge {
    fn drop(&mut self) {
        // The server is killed as its task drops it.
        self.watching.abort();
    }
}

/// Runs the server `launch` says, telling `tell` where it answers while
/// it does, and starts it again whenever it stops.
async fn watch_over(launch: Launch, tell: watch::Sender<Option<Endpoint>>) {
    let mut pause = FIRST_PAUSE;
    loop {
        if let Some((mut child, endpoint)) = launch.start()
            && loaded(&endpoint, &mut child).await == Readiness::Ready
        {
            let _loading = tell.send_replace(Some(endpoint));
            pause = FIRST_PAUSE;
            let _exited = child.wait().await;
            let _ready = tell.send_replace(None);
        }
        tokio::time::sleep(pause).await;
        pause = pause.saturating_mul(2).min(MOST_PAUSE);
    }
}

/// Whether `child`'s server, at `endpoint`, loads its model in time,
/// rather than stopping or taking too long.
async fn loaded(endpoint: &Endpoint, child: &mut Child) -> Readiness {
    let asking = async {
        while !endpoint.healthy().await {
            tokio::time::sleep(POLL).await;
        }
    };
    tokio::select! {
        () = asking => Readiness::Ready,
        _exited = child.wait() => Readiness::Loading,
        () = tokio::time::sleep(LOADING) => Readiness::Loading,
    }
}

#[cfg(test)]
mod tests;
