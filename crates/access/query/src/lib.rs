//! Queries over what a space holds: its graph, and the keys beside it.
//!
//! `oleaph-gql` takes a query from its text to its answer over any graph.
//! This crate asks it of a space, whichever shards hold it:
//! [`Catalogs`] keeps the names of the space's labels and properties in
//! the space itself, and [`Queries`] answers GQL and SQL as of one
//! moment.

mod asker;
mod catalogs;
mod grants;
mod indexing;
mod numbers;
mod queries;
mod sent;
mod site;
mod stop;
mod tabling;
mod unanswered;

pub use catalogs::{Catalogs, Error};
pub use grants::Ungranted;
#[cfg(feature = "json")]
pub use oleaph_gql::json;
pub use oleaph_gql::{
    Answer, BadName, Bounding, Bulletin, Catalog, Cause, CheckedAt, Fault, Hop, INTERVALS, Misread,
    Missing, Name, Named, NotStored, Notice, Path, Refused, ResultColumn, Room, Statement,
    TEMPORARY, Text, Timing, USER, Undeclared, Unfit, Unindexed, Unnamed, Value, Way, Why, ZONE,
    frame, numbered, time,
};
pub use oleaph_grants::Mistaken;
pub use queries::{Glimpse, Known, Labels, Locking, Paging, Queries, Saved, Transaction, Voice};
pub use stop::Stop;
pub use unanswered::{Broken, Denial, Letters, State, Unanswered, Unchanged};
