//! What a node gives its server to answer clients with, beside its
//! replicas.

mod hold;
mod route;
mod run;
mod search;

pub use self::hold::Holding;
pub use self::route::Routing;
pub use self::run::Running;
pub(crate) use self::run::ran;
pub use self::search::{Judges, Searching, Unsearched};
