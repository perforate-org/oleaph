//! The doors by which clients that speak another protocol come in, and what
//! lets them trust the node, or it them.

mod certificate;
pub(super) mod http;
mod listing;
pub(crate) mod passing;
pub(super) mod postgres;
mod redis;
pub(super) mod standalone;

pub use certificate::{Certificate, Identity, Issued};
pub(crate) use certificate::{Held, Kept};
pub use http::{Entrances, Http, Pages};
pub use listing::Listing;
pub use passing::Passing;
pub use postgres::Postgres;
pub(super) use redis::{Databases, gateway};
pub use redis::{Guarding, LetIn, Numbered, Redis, Served};
pub use standalone::Answering;
