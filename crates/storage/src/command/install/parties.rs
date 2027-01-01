//! Whom the apps of a space deal with, as the space says: where they may call
//! out to, which daemons may call them, and which apps of other spaces they
//! believe about who signed in.

mod daemons;
mod destinations;
mod sign_ins;

pub use daemons::{BadDaemonName, BadDaemons, DaemonName, Daemons};
pub use destinations::{BadDestination, Destination, Destinations};
pub use sign_ins::{BadSignIns, Given, SignInApp, SignIns};
