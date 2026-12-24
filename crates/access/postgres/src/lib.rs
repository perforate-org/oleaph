//! OleaphDB's PostgreSQL-compatible entry point.
//!
//! `psql` and the drivers of `PostgreSQL` reach a namespace through it, as
//! a database, over version 3 of the protocol, and ask it SQL: a table is
//! a label of the graph, or one that is declared, as `oleaph-query` has it.
//!
//! - `frame` reads what a client sends, and `reply` writes what it is
//!   told.
//! - `kind` is a type that both know values by, and writes and reads them
//!   as text and in binary.
//! - `connection` does what a client asks: a statement that comes by
//!   itself in the round trips that it takes and no more, and several as
//!   one transaction, which `block` keeps.
//! - [`serve`] takes clients over TCP.
//!
//! A transaction is serializable. One that others came before is refused
//! with `40001`, as `PostgreSQL` does, and is to be tried again; a
//! statement by itself is tried again here.

mod block;
mod cancel;
mod connection;
mod frame;
mod kind;
mod portal;
mod prepared;
mod refusal;
mod reply;
mod serve;
mod settings;
mod startup;

pub use serve::{Databases, serve};
