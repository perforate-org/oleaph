//! Queries over what a namespace holds: its graph, and the keys beside it.
//!
//! So far this is the ground they stand on. A graph knows its labels and
//! properties by numbers; a query knows them by names. The [`Catalog`] of
//! a namespace says which number each name goes by, and [`Catalogs`] keeps
//! it in the namespace itself.

mod catalog;
mod catalogs;

pub use catalog::name::{BadName, Name};
pub use catalog::{Catalog, Named, Unnamed};
pub use catalogs::{Catalogs, Error};
