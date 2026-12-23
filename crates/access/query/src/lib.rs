//! Queries over what a namespace holds: its graph, and the keys beside it.
//!
//! A graph knows its labels and properties by numbers; a query knows them
//! by names. The [`Catalog`] of a namespace says which number each name
//! goes by, and [`Catalogs`] keeps it in the namespace itself.
//!
//! [`Queries`] answers GQL. It reads so far, and changes nothing. A query
//! goes through four forms, each in a module of its own:
//!
//! 1. the text, which `leaph-gql` parses and `leaph-gql-planner` plans;
//! 2. `lower`: the plan in steps of this crate, its names resolved to
//!    numbers. What is not supported is refused here;
//! 3. `run`: rows through the steps, reading the graph as of one moment;
//! 4. `answer`: the rows as values, the graph shown as records.

mod answer;
mod catalog;
mod catalogs;
mod element;
#[cfg(feature = "json")]
pub mod json;
mod lower;
mod plan;
mod queries;
mod run;

pub use answer::Answer;
pub use catalog::name::{BadName, Name};
pub use catalog::{Catalog, Named, Unnamed};
pub use catalogs::{Catalogs, Error};
pub use leaph_gql::Value;
pub use lower::Refused;
pub use queries::{Known, Queries, Unanswered};
pub use run::Broken;
pub use run::fault::Fault;
