//! The address where the program finds its Redis server.

use std::io;
use std::net::TcpListener;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::thread::{Builder, JoinHandle};

use lenticel_core::PlotError;
use oleaph_client::Shards;
use oleaph_resp::{Databases, serve};
use tokio::runtime;
use tokio::sync::oneshot;

use crate::guard::failed;
use crate::space::Space;

/// How many databases the program may select, as many as a Redis server has
/// unless it is told otherwise.
const DATABASES: u32 = 16;

/// A listener, and who answers there for now.
#[derive(Debug)]
pub(crate) struct Redis<S> {
    listener: TcpListener,
    /// The thread that answers, and with what.
    serving: Option<(Serving, Space<S>)>,
}

impl<S: Shards + Send + 'static> Redis<S> {
    pub(crate) const fn new(listener: TcpListener) -> Self {
        Self {
            listener,
            serving: None,
        }
    }

    /// Closes every connection.
    pub(crate) fn stop(&mut self) {
        self.serving = None;
    }

    /// Answers with what `space` holds from now on.
    pub(crate) fn start(&mut self, space: Space<S>) -> Result<(), PlotError> {
        self.stop();
        let serving = Serving::start(&self.listener, &space).map_err(|error| failed(&error))?;
        self.serving = Some((serving, space));
        Ok(())
    }

    /// What it answers with, while it does.
    pub(crate) fn space(&self) -> Option<&Space<S>> {
        self.serving.as_ref().map(|(_, space)| space)
    }
}

/// A thread that answers the program. Dropping it closes the connections and
/// waits for the thread.
///
/// It is one thread because the commands block it: so each runs alone.
#[derive(Debug)]
struct Serving {
    /// Ends the thread when dropped.
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Serving {
    fn start<S: Shards + Send + 'static>(
        listener: &TcpListener,
        space: &Space<S>,
    ) -> io::Result<Self> {
        let listener = listener.try_clone()?;
        listener.set_nonblocking(true)?;
        let runtime = runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let listener = {
            let _inside = runtime.enter();
            tokio::net::TcpListener::from_std(listener)?
        };
        let more = (1..DATABASES).filter_map(NonZeroU32::new);
        let databases = more.fold(Databases::new(space.clone()), |databases, number| {
            databases.numbered(number, space.database(number.get()))
        });
        let (stop, stopped) = oneshot::channel::<()>();
        let thread = Builder::new()
            .name("oleaph-lenticel-redis".to_owned())
            .spawn(move || {
                // The connections are tasks of the runtime, which end with it.
                runtime.block_on(async move {
                    tokio::select! {
                        () = serve(listener, Arc::new(databases), Arc::default()) => {}
                        _ = stopped => {}
                    }
                });
            })?;
        Ok(Self {
            stop: Some(stop),
            thread: Some(thread),
        })
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            // The thread's panic was already reported by the panic hook.
            drop(thread.join());
        }
    }
}
