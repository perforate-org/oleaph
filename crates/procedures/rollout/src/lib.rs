//! How a new version of an app goes to everybody: to a few people first, then
//! to more of them, step by step.
//!
//! A [`Plan`] says who gets it at each step, and for how long. An
//! [`Underway`] is a version on its way by a plan: which step it is at, since
//! when, and whether someone holds it there. [`Evidence`] tells whether it
//! fails more people than the version before, from the first person on, however
//! often someone looks. A [`Rollout`] is what a shard that decides for itself
//! keeps of the last one.
//!
//! All of this is told by what it is given alone: no clock, no network, no
//! shard. The rules of who may move a version on are checked in
//! `specs/rollout`.

mod evidence;
mod record;
mod tally;
mod underway;

pub use oleaph_cohort::{BadPlan, Plan, SHADOW, Step};

pub use self::evidence::Evidence;
pub use self::record::{Elsewhere, Phase, Rollout};
pub use self::tally::{BadTally, Tally};
pub use self::underway::{Next, Pace, Stale, Underway};
