//! Queries over what a namespace holds: its graph, and the keys beside it.
//!
//! `oleaph-gql` takes a query from its text to its answer over any graph.
//! This crate asks it of a namespace, whichever shards hold it:
//! [`Catalogs`] keeps the names of the namespace's labels and properties in
//! the namespace itself, and [`Queries`] answers GQL and SQL as of one
//! moment.

mod catalogs;
mod grants;
mod indexing;
mod known;
mod numbers;
mod queries;
mod sent;
mod site;
mod tabling;
mod transaction;
mod unanswered;

pub use catalogs::{Catalogs, Error};
pub use grants::Ungranted;
pub use known::Known;
#[cfg(feature = "json")]
pub use oleaph_gql::json;
pub use oleaph_gql::{
    Answer, BadName, Catalog, Cause, Fault, Hop, Misread, Missing, Name, Named, NotStored, Refused,
    ResultColumn, Statement, Text, USER, Undeclared, Unfit, Unindexed, Unnamed, Value, Way, Why,
    ZONE, frame, numbered,
};
pub use oleaph_grants::Mistaken;
pub use queries::{Queries, Reads};
pub use transaction::{Saved, Transaction};
pub use unanswered::{Broken, Unanswered};
