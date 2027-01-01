//! Answers that a node keeps up to date.
//!
//! A [`Session`] follows some questions for one listener. A [`Source`] answers
//! each by reading the shards as of a moment, through a [`Listening`], which
//! asks their leaders to watch what it looks at
//! ([`oleaph_watches`]). A [`Keeper`] hears from each leader what changed, once,
//! and up to which moment nothing else did. No member of a committee is
//! believed alone: as many as one honest one takes read and watch the same, and
//! it stands for as long as all of them say so
//! (`specs/live/committee.qnt`). What changed is asked again, and
//! the listener is told only of the answers that differ, all of them as of
//! one moment at which every answer it has is known to stand.
//! That is `specs/live/live.qnt`.
//!
//! Those who ask the same share the answer: the [`Keeper`] has it made once.
//!
//! What a cache keeps of an answer is told of only as somebody asks for it
//! again: the [`Rest`] of what was read once ([`Keeper::once`]) says whether it
//! is still so.
//!
//! What apps work out from several shards is kept so ([`Worked`]) for the calls
//! after the one that asked for it.
//!
//! Whoever keeps copies of what they read by other ways has [`Tidings`] tell
//! them once that one may be wrong, and reads it only after. [`Copies`] does so
//! for the values of keys.

mod answered;
mod doubts;
mod ear;
mod ears;
mod listening;
mod rest;
mod session;
mod tidings;
mod worked;

pub use answered::{Found, Keeper, Source, Unfound};
pub use ear::Hears;
pub use listening::Listening;
pub use rest::{Once, Rest};
pub use session::{News, Session};
pub use tidings::{Copies, Minded, Tidings, Value};
pub use worked::Worked;

#[cfg(test)]
mod tests;
