//! GQL over a graph, from the text of a query to its answer.
//!
//! The crate knows no shard and no client: whoever asks says how the graph
//! is read ([`Graph`]), so a query runs the same wherever that is.
//!
//! A graph knows its labels and properties by numbers; a query knows them
//! by names. A [`Catalog`] says which number each name goes by.
//!
//! It reads so far, and changes nothing. A query goes through four forms,
//! each in a module of its own:
//!
//! 1. [`Parsed`]: its text, which `leaph-gql` parses and
//!    `leaph-gql-planner` plans;
//! 2. [`Query`]: the plan in steps of this crate, its names resolved to
//!    numbers. What is not supported is refused here;
//! 3. [`Found`]: rows through the steps, reading the graph;
//! 4. [`Answer`]: the rows as values, the graph shown as records.

mod answer;
mod catalog;
mod element;
mod graph;
#[cfg(feature = "json")]
pub mod json;
mod lower;
mod plan;
mod query;
mod run;

pub use answer::{Answer, Answered};
pub use catalog::name::{BadName, Name};
pub use catalog::{Catalog, Named, Unnamed};
pub use graph::Graph;
pub use leaph_gql::Value;
pub use lower::Refused;
pub use query::{Found, Parsed, Query, Unfit};
pub use run::Broken;
pub use run::fault::Fault;
