//! Follows a table of a `PostgreSQL` database: copies its rows as JSON
//! documents, then keeps them as the table changes.
//!
//! [`follow`] does so for one [`Source`] until it is dropped, and gives the
//! documents to a [`Sink`]. Whenever either side stops, however suddenly, it
//! goes on from there, and once the table rests, the documents are its rows.
//!
//! The database tells of changes by its log, through a replication slot and
//! a publication that are made for it. Rows are copied in parts as changes
//! are taken, and no lock is held.

mod follower;
mod record;
mod rows;
mod seen;
mod sink;
mod source;
mod status;
mod table;
mod trouble;
mod wire;

pub use follower::follow;
pub use record::removal;
pub use sink::Sink;
pub use source::{BadSources, Source};
pub use status::{State, Status};
pub use wire::address::{Address, BadAddress};
