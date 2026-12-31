//! How the apps of a shard come by new versions, but for one that a
//! controller puts in place at once: CI jobs put some, and some go to a few
//! people first.

use oleaph_changes::Change;
use oleaph_storage::Digest;

mod lineups;
mod publishing;
mod rollouts;

pub(crate) use self::lineups::Lineups;
pub(crate) use self::publishing::{Arrival, Publishing, Putting, Telling, history};
pub use self::publishing::{Commission, Consignment, Delivered, Delivery, Pass, Sighting, Step};
pub(crate) use self::rollouts::{Act, Rollouts, housed};
pub use self::rollouts::{Finding, Report};

/// What was done with the version of an app that has this digest.
type Done = (Change, Digest);
