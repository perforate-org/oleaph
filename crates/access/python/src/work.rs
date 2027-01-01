//! What calls are done on, and how Python is told that one failed.

use std::io;
use std::sync::OnceLock;

use oleaph_driver::Failure;
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use tokio::runtime::{Builder, Runtime};

/// The threads calls are done on, for as long as the program runs.
pub(crate) fn runtime() -> io::Result<&'static Runtime> {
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
