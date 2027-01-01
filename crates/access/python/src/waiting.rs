//! Calls whose program waits for their answers, as one without an event loop
//! does.

use std::cell::Cell;
use std::future::Future;
use std::time::{Duration, Instant};

use oleaph_driver::Failure;
use pyo3::exceptions::{PyOSError, PyTimeoutError};
use pyo3::prelude::*;

use crate::work::{raised, runtime};

/// How long the program waits before it looks whether it was interrupted, as by
/// Ctrl-C.
const LOOK: Duration = Duration::from_millis(100);

thread_local! {
    /// When the calls of the thread are given up, if ever.
    static UNTIL: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// How long the thread may still wait, if there is an end to it.
fn left() -> PyResult<Option<Duration>> {
    let Some(until) = UNTIL.get() else {
        return Ok(None);
    };
    match until.checked_duration_since(Instant::now()) {
        Some(left) if !left.is_zero() => Ok(Some(left)),
        _ => Err(PyTimeoutError::new_err(
            "the timeout is over: a write that was under way may still apply",
        )),
    }
}

/// What `work` ends with, done on Tokio's threads while other threads of the
/// program run.
///
/// It goes on when the program no longer waits: a write that stopped half way
/// could leave keys locked for a while.
///
/// # Errors
///
/// As `work`, when the [`Timeout`] that the thread is within is over, and with
/// what a signal of the program raises.
pub(crate) fn wait<T: Send + 'static>(
    py: Python<'_>,
    work: impl Future<Output = Result<T, Failure>> + Send + 'static,
) -> PyResult<T> {
    let mut most = left()?;
    let runtime = runtime().map_err(PyOSError::new_err)?;
    let mut task = runtime.spawn(work);
    loop {
        let look = most.map_or(LOOK, |most| most.min(LOOK));
        let came =
            py.detach(|| runtime.block_on(async { tokio::time::timeout(look, &mut task).await }));
        if let Ok(ended) = came {
            let ended = ended.unwrap_or_else(|error| Err(Failure::internal(&error)));
            return ended.map_err(|failure| raised(py, &failure));
        }
        py.check_signals()?;
        most = left()?;
    }
}

/// A `with` whose thread waits for its calls for a while only.
#[pyclass(frozen, module = "oleaph._native")]
#[derive(Debug)]
pub struct Timeout {
    most: Duration,
    /// When the calls around it are given up.
    around: parking_lot::Mutex<Option<Instant>>,
}

#[pymethods]
impl Timeout {
    /// One that is over `seconds` after it began.
    #[new]
    fn new(seconds: f64) -> PyResult<Self> {
        let most = Duration::try_from_secs_f64(seconds);
        Ok(Self {
            most: most.map_err(|error| {
                pyo3::exceptions::PyValueError::new_err(format!("a timeout: {error}"))
            })?,
            around: parking_lot::Mutex::default(),
        })
    }

    fn __enter__(&self) {
        let around = UNTIL.get();
        *self.around.lock() = around;
        // One that ends later than the clock can say never does.
        let until = Instant::now().checked_add(self.most);
        UNTIL.set(around.into_iter().chain(until).min());
    }

    fn __exit__(
        &self,
        _kind: Option<&Bound<'_, PyAny>>,
        _error: Option<&Bound<'_, PyAny>>,
        _at: Option<&Bound<'_, PyAny>>,
    ) {
        UNTIL.set(*self.around.lock());
    }
}
