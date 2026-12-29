//! What a query asks that neither its parameters nor the graph say: what time
//! it is, who asks, and where. Whoever runs it gives these as parameters too.

use std::collections::BTreeMap;
use std::time::Duration;

use leaph_gql::Value;

use crate::catalog::table::preset::Occasion;

/// The parameter that says what time it is, a time with its zone: a query
/// that asks for it has one answer wherever parts of it run.
pub const NOW: &str = "session.now";

/// The parameter that says what time zone the clocks of whoever asks are set to,
/// a text as `SET TimeZone` has it. They are those of UTC where it is not given.
pub const ZONE: &str = "session.zone";

/// The parameter that says who asks, a text.
pub const USER: &str = "session.user";

/// The time `since` the Unix epoch, as [`NOW`] says it.
pub(crate) fn time(since: Duration) -> Value {
    let seconds = i64::try_from(since.as_secs()).unwrap_or(i64::MAX);
    Value::ZonedDateTime(seconds, since.subsec_nanos(), 0)
}

/// The parameters that say `occasion`.
pub(crate) fn told(occasion: &Occasion) -> BTreeMap<String, Value> {
    let by = occasion.by().map(|name| (USER.to_owned(), name.into()));
    let now = (NOW.to_owned(), time(occasion.now()));
    by.into_iter().chain([now]).collect()
}
