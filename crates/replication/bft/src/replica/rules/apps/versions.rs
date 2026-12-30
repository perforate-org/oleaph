//! How the apps of a shard come by new versions, but for one that a
//! controller puts in place at once: CI jobs put some, and some go to a few
//! people first.

use oleaph_changes::Change;
use oleaph_storage::Digest;

mod publishing;
mod rollouts;

pub use self::publishing::{Commission, Delivered, Delivery, Enrolled, Pass, Sighting};
pub(crate) use self::publishing::{Publishing, Putting};
pub(crate) use self::rollouts::{Act, Rollouts};
pub use self::rollouts::{Finding, Report};

/// What was done with the version of an app that has this digest.
type Step = (Change, Digest);
