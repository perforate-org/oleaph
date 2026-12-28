//! The keys an app reaches, where they lie, and what the host answers of
//! them.

#[cfg(any(test, feature = "testing"))]
pub(crate) mod memory;
pub(crate) mod pages;
pub(crate) mod place;
pub(crate) mod search;
