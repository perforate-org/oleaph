//! Calls that reach no server of this crate: those that an app makes of other
//! servers, and those that a client at hand makes of an app.

mod inside;
mod outcall;
mod outside;

pub use self::inside::{Inside, inside_host};
pub use self::outcall::{Allowed, BadModels, Models, Sender, Unmade, is_public};
pub use self::outside::{Calling, Outside, Sending};
