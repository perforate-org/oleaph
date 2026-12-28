//! The doors by which clients that speak another protocol come in, and what
//! lets them trust the node, or it them.

mod certificate;
pub(super) mod http;
mod passing;
pub(super) mod postgres;
pub(super) mod standalone;

pub use certificate::{Certificate, Identity, Issued};
pub(crate) use certificate::{Held, Kept};
pub use http::{Entrances, Http, Pages};
pub use passing::Passing;
pub use postgres::Postgres;
pub use standalone::Answering;
