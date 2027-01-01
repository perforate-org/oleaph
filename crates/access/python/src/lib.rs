//! The native half of `oleaph`, Oleaph DB's client for Python.
//!
//! It binds what every language's client shares (`oleaph_driver`) as an
//! extension module, `oleaph._native`. Python lays keys and values out
//! itself, so only bytes cross between the two, one `bytes` each way a call.
//!
//! - [`bridge`] is what Python sees.
//! - `answers` settles the futures calls are awaited by, those ready at once
//!   together. `waiting` is for programs without an event loop, whose calls
//!   wait. `work` is what both do calls on.

mod answers;
mod bell;
pub mod bridge;
pub mod waiting;
mod work;

use pyo3::prelude::*;

/// What `oleaph` wraps.
#[pymodule]
fn _native(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_function(wrap_pyfunction!(bridge::connect, module)?)?;
    module.add_function(wrap_pyfunction!(bridge::connect_now, module)?)?;
    module.add_function(wrap_pyfunction!(bridge::public_key, module)?)?;
    module.add_function(wrap_pyfunction!(bridge::new_key, module)?)?;
    module.add_function(wrap_pyfunction!(bridge::principal_of, module)?)?;
    module.add_function(wrap_pyfunction!(bridge::shape, module)?)?;
    module.add_class::<waiting::Timeout>()?;
    module.add_class::<bridge::Cluster>()?;
    module.add_class::<bridge::Space>()?;
    module.add_class::<bridge::Graph>()?;
    module.add_class::<bridge::Snapshot>()?;
    module.add_class::<bridge::Transaction>()?;
    module.add_class::<bridge::Live>()?;
    module.add_class::<bridge::Rows>()?;
    module.add_class::<bridge::Look>()
}
