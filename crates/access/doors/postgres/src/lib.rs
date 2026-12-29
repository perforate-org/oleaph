//! Oleaph DB's PostgreSQL-compatible entry point.
//!
//! `psql` and the drivers of `PostgreSQL` reach a space through it, as
//! a database, over version 3 of the protocol, and ask it SQL: a table is
//! a label of the graph, or one that is declared, as `oleaph-query` has it.
//!
//! - `frame` reads what a client sends, and `reply` writes what it is
//!   told.
//! - `kind` is a type that both know values by, and `value` writes and
//!   reads them as text and in binary.
//! - `connection` does what a client asks: a statement that comes by
//!   itself in the round trips that it takes and no more, and several as
//!   one transaction, which its `block` keeps.
//! - [`Channels`] hand what `NOTIFY` tells to those who `LISTEN`.
//! - [`serve`] takes clients over TCP, or over TLS on it (`line`, [`oleaph_tls::Tls`]),
//!   once a [`Guard`] let them in: [`Guests`] says whom, and a [`Pass`] who
//!   someone is.
//!
//! A transaction is serializable. One that others came before is refused
//! with `40001`, as `PostgreSQL` does, and is to be tried again; a
//! statement by itself is tried again here.

mod cancel;
mod connection;
mod frame;
mod guard;
mod guests;
mod kind;
mod line;
mod pass;
mod privacy;
mod refusal;
mod reply;
mod serve;
mod startup;
mod value;

pub use connection::Channels;
pub use guard::Guard;
pub use guests::{Guests, Known};
pub use pass::{MOST_AHEAD, Pass};
pub use serve::{Databases, serve};
