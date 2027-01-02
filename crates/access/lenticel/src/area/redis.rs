//! The address where the program finds its Redis server.

use std::io;
use std::net::TcpListener;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::thread::{Builder, JoinHandle};

use lenticel_core::PlotError;
use oleaph_client::Shards;
use oleaph_passes::{Password, Passwords};
use oleaph_resp::{Databases, Guard, Guests, Known, serve};
use tokio::runtime;
use tokio::sync::oneshot;

use super::Area;
use crate::claim::failed;

/// How many databases the program may select, as many as a Redis server has
/// unless it is told otherwise.
const DATABASES: u32 = 16;

/// What each of them is called where it is asked what the program may do.
const DATA: &str = "data";

/// A listener, and who answers there for now.
#[derive(Debug)]
pub(crate) struct Redis<S> {
    listener: TcpListener,
    /// Lets the program in alone.
    guard: Guard,
    /// The thread that answers, and with what.
    serving: Option<(Serving, Area<S>)>,
}

impl<S: Shards + Send + 'static> Redis<S> {
    /// At `listener`, for whoever shows `password`.
    pub(crate) fn new(listener: TcpListener, password: &Password) -> Self {
        let known = Known::of((0..DATABASES).map(|number| (number, DATA.to_owned())));
        known.renew(Passwords::of_program(password, DATA));
        Self {
            listener,
            guard: Guard::new(Guests::Known(known), None),
            serving: None,
        }
    }

    /// Closes every connection.
    pub(crate) fn stop(&mut self) {
        self.serving = None;
    }

    /// Answers with what `area` holds from now on.
    pub(crate) fn start(&mut self, area: Area<S>) -> Result<(), PlotError> {
        self.stop();
        let serving = Serving::start(&self.listener, self.guard.clone(), &area)
            .map_err(|error| failed(&error))?;
        self.serving = Some((serving, area));
        Ok(())
    }

    /// What it answers with, while it does.
    pub(crate) fn area(&self) -> Option<&Area<S>> {
        self.serving.as_ref().map(|(_, area)| area)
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
        guard: Guard,
        area: &Area<S>,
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
        let databases = more.fold(Databases::new(area.clone()), |databases, number| {
            databases.numbered(number, area.database(number.get()))
        });
        let (stop, stopped) = oneshot::channel::<()>();
        let thread = Builder::new()
            .name("oleaph-lenticel-redis".to_owned())
            .spawn(move || {
                // The connections are tasks of the runtime, which end with it.
                runtime.block_on(async move {
                    tokio::select! {
                        () = serve(listener, Arc::new(databases), (Arc::default(), guard)) => {}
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
