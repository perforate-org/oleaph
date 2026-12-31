//! How often each statement was asked of a node, how long it took and how it
//! ended, by the hour.
//!
//! Nothing here tells a value that was in a statement, unless whoever looks
//! after the space asked for that [a while](Statements::reveal) ago: statements
//! that differ in values alone are counted as one, which has a `?` in their
//! place. It is
//! no part of any shard's state. Each node counts what it was asked itself,
//! and whoever wants to know asks all of them and [adds](Summary::add) it up.
//!
//! Counting takes a statement no lock that another is likely to hold: the
//! statements lie in many small tables, and one that was asked before in the
//! very same words is not worded again.
//!
//! One that fails, or takes longer than its [`Language`] lets, is written to the
//! logs of the space's database as well.
//!
//! ```text
//! <dir>/<hour>    what was asked in an hour since the Unix epoch
//! ```

mod hour;
mod language;
mod remarks;
mod revealed;
mod shape;
mod statement;
mod statements;
mod summary;

pub use language::Language;
pub use remarks::Noted;
pub use shape::shape;
pub use statement::Statement;
pub use statements::{Asked, Statements};
pub use summary::{Ended, Summary, Times};
