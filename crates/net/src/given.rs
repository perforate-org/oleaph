//! What a node gives its server to answer clients with, beside its
//! replicas.

mod hold;
mod log;
mod route;
mod run;
mod search;
mod tell;

pub(crate) use self::hold::shared;
pub use self::hold::{Holding, Offer};
pub(crate) use self::log::logged;
pub use self::log::{Asker, Logging};
pub use self::route::Routing;
pub(crate) use self::run::ran;
pub use self::run::{Gone, Running};
pub use self::search::{Judges, Scoring, Searching, Told, Unsearched};
pub use self::tell::Telling;
