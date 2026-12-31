//! The answers of calls, on their way back to Python.
//!
//! A call returns a future of the event loop its cluster was joined on. If
//! the thread that ends a call settled its future, it would wait for the
//! interpreter's lock, and take it from the event loop, once for each call.
//! So it only puts the answer where the loop's own thread finds it, and
//! rings a bell when there was none before it: the loop then settles all that
//! are ready at once.

use std::fmt;
use std::future::Future;
use std::io;
use std::sync::{Arc, OnceLock};

use oleaph_driver::{Failure, Stop, Stopper};
use parking_lot::Mutex;
use pyo3::exceptions::PyOSError;
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::{IntoPyObjectExt as _, intern};
use tokio::runtime::{Builder, Runtime};

use crate::bell::Bell;

/// The threads calls are done on, for as long as the program runs.
fn runtime() -> io::Result<&'static Runtime> {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    if let Some(runtime) = RUNTIME.get() {
        return Ok(runtime);
    }
    let runtime = Builder::new_multi_thread().enable_all().build()?;
    Ok(RUNTIME.get_or_init(|| runtime))
}

/// The exception, of `oleaph.errors`, that says `failure`.
pub(crate) fn raised(py: Python<'_>, failure: &Failure) -> PyErr {
    static RAISED: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
    RAISED
        .import(py, "oleaph.errors", "failure")
        .and_then(|raised| raised.call1((failure.code(), failure.message())))
        .map_or_else(|error| error, PyErr::from_value)
}

/// What a future is settled with, made on the event loop's thread.
type Settled = Box<dyn FnOnce(Python<'_>) -> PyResult<Py<PyAny>> + Send>;

/// A call that ended.
struct Ended {
    future: Py<PyAny>,
    settled: Settled,
}

impl Ended {
    /// Settles its future, unless whoever awaited it gave it up.
    fn settle(self, py: Python<'_>) -> PyResult<()> {
        let future = self.future.bind(py);
        if future.call_method0(intern!(py, "done"))?.is_truthy()? {
            return Ok(());
        }
        let _none = match (self.settled)(py) {
            Ok(value) => future.call_method1(intern!(py, "set_result"), (value,)),
            Err(error) => future.call_method1(intern!(py, "set_exception"), (error,)),
        }?;
        Ok(())
    }
}

/// What the event loop's thread and those that end calls share.
struct Shared {
    event_loop: Py<PyAny>,
    ended: Mutex<Vec<Ended>>,
    /// What the event loop listens for: each call under way, and the
    /// cluster while it is joined, since telling the loop anew for each call
    /// would cost as much as the call. It listens no more once there is none,
    /// so that a program that left the cluster leaves nothing open.
    holds: Mutex<usize>,
    bell: Bell,
}

impl Shared {
    /// Puts a call that ended where the event loop finds it.
    fn put(self: &Arc<Self>, call: Ended) {
        let mut ended = self.ended.lock();
        let first = ended.is_empty();
        ended.push(call);
        drop(ended);
        if first {
            self.bell.ring(&self.event_loop, || Take(Arc::clone(self)));
        }
    }

    /// Lets go of `count` holds: the event loop stops at the last.
    fn release(&self, py: Python<'_>, count: usize) -> PyResult<()> {
        let mut holds = self.holds.lock();
        let left = holds.saturating_sub(count);
        let was = std::mem::replace(&mut *holds, left);
        drop(holds);
        if was > 0 && left == 0 {
            self.bell.ignore(self.event_loop.bind(py))?;
        }
        Ok(())
    }
}

/// What the event loop calls when the bell was rung.
#[pyclass(frozen, module = "oleaph._native")]
struct Take(Arc<Shared>);

#[pymethods]
impl Take {
    fn __call__(&self, py: Python<'_>) -> PyResult<()> {
        // First, so that a call that ends after rings again.
        self.0.bell.hush();
        let ended = std::mem::take(&mut *self.0.ended.lock());
        let count = ended.len();
        let settled = ended.into_iter().map(|call| call.settle(py));
        // A future that cannot be settled leaves the others to be.
        let settled = settled.fold(Ok(()), Result::and);
        self.0.release(py, count)?;
        settled
    }
}

/// Where the answers of a cluster's calls wait for its event loop.
#[derive(Clone)]
pub(crate) struct Answers(Arc<Shared>);

impl fmt::Debug for Answers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Answers")
            .field("holds", &self.0.holds)
            .finish_non_exhaustive()
    }
}

impl Answers {
    /// Answers handed over on `event_loop`.
    ///
    /// # Errors
    ///
    /// When no socket opens.
    pub(crate) fn on(event_loop: Py<PyAny>) -> io::Result<Self> {
        Ok(Self(Arc::new(Shared {
            event_loop,
            ended: Mutex::default(),
            holds: Mutex::default(),
            bell: Bell::new()?,
        })))
    }

    /// Has the event loop listen to the bell until a [`Answers::release`] more.
    pub(crate) fn hold(&self, py: Python<'_>) -> PyResult<()> {
        let mut holds = self.0.holds.lock();
        let was = *holds;
        *holds = was.saturating_add(1);
        drop(holds);
        if was == 0 {
            let take = Take(Arc::clone(&self.0));
            self.0.bell.listen(self.0.event_loop.bind(py), take)?;
        }
        Ok(())
    }

    /// Lets go of `count` holds.
    pub(crate) fn release(&self, py: Python<'_>, count: usize) -> PyResult<()> {
        self.0.release(py, count)
    }

    /// The future of what `work` ends with, done on Tokio's threads, as
    /// `shown` hands it to Python.
    pub(crate) fn answer<'py, T: Send + 'static>(
        &self,
        py: Python<'py>,
        work: impl Future<Output = Result<T, Failure>> + Send + 'static,
        shown: impl FnOnce(Python<'_>, T) -> PyResult<Py<PyAny>> + Send + 'static,
    ) -> PyResult<Bound<'py, PyAny>> {
        let runtime = runtime().map_err(PyOSError::new_err)?;
        let future = self
            .0
            .event_loop
            .bind(py)
            .call_method0(intern!(py, "create_future"))?;
        self.hold(py)?;
        let (shared, awaited) = (Arc::clone(&self.0), future.clone().unbind());
        let _task = runtime.spawn(async move {
            let ended = work.await;
            shared.put(Ended {
                future: awaited,
                settled: Box::new(move |here| match ended {
                    Ok(value) => shown(here, value),
                    Err(failure) => Err(raised(here, &failure)),
                }),
            });
        });
        Ok(future)
    }

    /// The future of the bytes `work` ends with, or of `None`.
    pub(crate) fn bytes<'py>(
        &self,
        py: Python<'py>,
        work: impl Future<Output = oleaph_driver::Answer> + Send + 'static,
    ) -> PyResult<Bound<'py, PyAny>> {
        self.answer(py, work, |py, held| held.as_deref().into_py_any(py))
    }

    /// [`Answers::bytes`] of what `begin` does, which stops if it only reads
    /// and whoever awaits it gives it up.
    pub(crate) fn long<'py, W>(
        &self,
        py: Python<'py>,
        begin: impl FnOnce(Stop) -> W,
    ) -> PyResult<Bound<'py, PyAny>>
    where
        W: Future<Output = oleaph_driver::Answer> + Send + 'static,
    {
        let (stopper, stop) = Stop::new();
        let future = self.bytes(py, begin(stop))?;
        let given_up = GivenUp(Mutex::new(Some(stopper)));
        let _none = future.call_method1(intern!(py, "add_done_callback"), (given_up,))?;
        Ok(future)
    }
}

/// What a future calls when it is done, to stop its call if it was cancelled.
#[pyclass(frozen, module = "oleaph._native")]
struct GivenUp(Mutex<Option<Stopper>>);

#[pymethods]
impl GivenUp {
    fn __call__(&self, py: Python<'_>, future: &Bound<'_, PyAny>) -> PyResult<()> {
        if future.call_method0(intern!(py, "cancelled"))?.is_truthy()?
            && let Some(stopper) = self.0.lock().take()
        {
            stopper.stop();
        }
        Ok(())
    }
}
