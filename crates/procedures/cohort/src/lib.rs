//! Who gets a new version of an app before everybody does, and whom the
//! versions fail meanwhile.
//!
//! A [`Person`] is whoever a call is of. They have a number for each rollout,
//! which stays theirs while a larger [`Share`] of all gets the version, so
//! nobody goes back and forth between two. The [`Cohort`] is those who get it.
//! A shard works out whether someone is among them as it applies their call,
//! from who the call says it is of: the node that sent it may not know of the
//! rollout yet, or no longer. The rules are checked in `specs/rollout`.
//!
//! [`Failing`] counts whom either version failed, each once. A version may
//! also be tried in the shadow, on requests that the other has answered,
//! before anybody gets it: whom it would have failed counts apart.

mod cohort;
mod failing;
mod person;
mod share;

pub use self::cohort::Cohort;
pub use self::failing::{Failed, Failing};
pub use self::person::Person;
pub use self::share::{BadShare, Share};
