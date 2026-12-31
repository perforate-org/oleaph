//! Answers that a node keeps up to date.
//!
//! A [`Session`] follows some questions for one listener. A [`Source`] answers
//! each by reading the shards as of a moment, through a [`Listening`], which
//! asks their leaders to watch what it looks at
//! ([`oleaph_watches`]). A [`Keeper`] hears from each leader what changed, once,
//! and up to which moment nothing else did. What changed is asked again, and
//! the listener is told only of the answers that differ, all of them as of
//! one moment at which every answer it has is known to stand.
//! That is `specs/live/live.qnt`.
//!
//! Those who ask the same share the answer: the [`Keeper`] has it made once.

mod answered;
mod ear;
mod ears;
mod listening;
mod session;

pub use answered::{Found, Keeper, Source, Unfound};
pub use listening::Listening;
pub use session::{News, Session};

#[cfg(test)]
mod tests;
