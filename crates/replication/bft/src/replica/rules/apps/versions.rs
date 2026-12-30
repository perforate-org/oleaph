//! How the apps of a shard come by new versions, but for one that a
//! controller puts in place at once: CI jobs put some, and some go to a few
//! people first.

mod publishing;
mod rollouts;

pub(crate) use self::publishing::{Approved, Publishing};
pub use self::publishing::{Commission, Delivered, Delivery, Enrolled, Pass, Sighting};
pub(crate) use self::rollouts::Rollouts;
pub use self::rollouts::{Finding, Report};
