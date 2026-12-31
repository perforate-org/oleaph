//! The answers of calls, on their way back to JavaScript.
//!
//! A promise of Node-API's own costs a thread-safe function for each call,
//! more than all else the call does on JavaScript's thread. So JavaScript
//! makes its promises itself and names each call by a number, and one
//! thread-safe function hands over every answer that is ready, all those of
//! calls that ended close together in one frame. `ts/calls.ts` is the other
//! side.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::sync::Arc;

use napi::Status;
use napi::bindgen_prelude::{Buffer, Function, spawn};
use napi::threadsafe_function::{ThreadsafeFunction, ThreadsafeFunctionCallMode};
use oleaph_driver::{Answer, Stop, Stopper, put_answer};
use parking_lot::Mutex;

/// JavaScript's function that takes a frame of answers. It holds no
/// program open: `ts/calls.ts` does while a call is under way.
type Take = ThreadsafeFunction<(), (), Buffer, Status, false, true>;

/// Where the answers of a cluster's calls wait for JavaScript's thread.
#[derive(Clone)]
pub(crate) struct Answers {
    /// The frame of those that wait.
    waiting: Arc<Mutex<Vec<u8>>>,
    take: Arc<Take>,
    /// The calls that JavaScript may stop, and what each goes by until it
    /// begins.
    stops: Arc<Mutex<HashMap<u32, (Stopper, Stop)>>>,
}

impl fmt::Debug for Answers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Answers")
            .field("waiting", &self.waiting)
            .finish_non_exhaustive()
    }
}

impl Answers {
    /// Answers handed over by calls of `take`.
    ///
    /// # Errors
    ///
    /// When JavaScript has no room for one more function.
    pub(crate) fn to(take: &Function<'_, Buffer, ()>) -> napi::Result<Self> {
        let waiting = Arc::new(Mutex::new(Vec::new()));
        let ready = Arc::clone(&waiting);
        let take = take
            .build_threadsafe_function::<()>()
            .weak::<true>()
            .build_callback(move |_| Ok(Buffer::from(std::mem::take(&mut *ready.lock()))))?;
        Ok(Self {
            waiting,
            take: Arc::new(take),
            stops: Arc::default(),
        })
    }

    /// Lets [`Answers::stop`] stop the call `id`, which is made next.
    pub(crate) fn stoppable(&self, id: u32) {
        let _none = self.stops.lock().insert(id, Stop::new());
    }

    /// What the call `id` is stopped by.
    pub(crate) fn stop_of(&self, id: u32) -> Stop {
        self.stops
            .lock()
            .get_mut(&id)
            .map_or_else(Stop::never, |(_, stop)| {
                std::mem::replace(stop, Stop::never())
            })
    }

    /// Stops the call `id`, if it only reads and did not end yet.
    pub(crate) fn stop(&self, id: u32) {
        let stopped = self.stops.lock().remove(&id);
        if let Some((stopper, _)) = stopped {
            stopper.stop();
        }
    }

    /// Answers the call `id` with what `work` ends with, done on Tokio's
    /// threads.
    pub(crate) fn answer(&self, id: u32, work: impl Future<Output = Answer> + Send + 'static) {
        let answers = self.clone();
        let _task = spawn(async move { answers.put(id, work.await) });
    }

    fn put(&self, id: u32, answer: Answer) {
        drop(self.stops.lock().remove(&id));
        let mut waiting = self.waiting.lock();
        let first = waiting.is_empty();
        put_answer(&mut waiting, id, answer);
        drop(waiting);
        if first {
            // Only a program that ends takes no more, and none waits then.
            let _status = self.take.call((), ThreadsafeFunctionCallMode::NonBlocking);
        }
    }
}
