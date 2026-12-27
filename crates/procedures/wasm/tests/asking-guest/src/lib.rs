//! An app that asks the engine it carries what its arguments say, and an
//! engine that does no more than ask the host: each built by its feature.

#[cfg(feature = "app")]
mod app;
#[cfg(feature = "engine")]
mod engine;
