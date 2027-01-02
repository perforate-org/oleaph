//! What a query asks that neither its parameters nor the graph say: what time
//! it is, who asks, and where. Whoever runs it gives these as parameters too.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use leaph_gql::Value;

use crate::catalog::table::preset::Occasion;

/// The values of a query's parameters, by their names. All that carry the
/// query out share them.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Given(Arc<BTreeMap<String, Value>>);

impl Given {
    /// Those in `values`.
    pub(crate) fn new(values: BTreeMap<String, Value>) -> Self {
        Self(Arc::new(values))
    }

    /// That of the parameter `name`, if it has one.
    pub(crate) fn get(&self, name: &str) -> Option<&Value> {
        self.0.get(name)
    }

    /// All of them.
    pub(crate) fn all(&self) -> &BTreeMap<String, Value> {
        &self.0
    }
}

/// The parameter that says what time it is, a time with its zone: a query
/// that asks for it has one answer wherever parts of it run.
pub const NOW: &str = "session.now";

/// The parameter that says what time zone the clocks of whoever asks are set to,
/// a text as `SET TimeZone` has it. They are those of UTC where it is not given.
pub const ZONE: &str = "session.zone";

/// The parameter that says how whoever asks has intervals written, a text as
/// `SET IntervalStyle` has it: as `postgres` where it is not given.
pub const INTERVALS: &str = "session.intervals";

/// The parameter that says who asks, a text.
pub const USER: &str = "session.user";

/// Those of `given` that say when, where and by whom something is asked.
pub(crate) fn of_session(given: &BTreeMap<String, Value>) -> BTreeMap<String, Value> {
    let all = [NOW, ZONE, INTERVALS, USER].into_iter();
    let all = all.filter_map(|name| Some((name.to_owned(), given.get(name)?.clone())));
    all.collect()
}

/// The time `since` the Unix epoch, as [`NOW`] says it.
#[must_use]
pub fn time(since: Duration) -> Value {
    let seconds = i64::try_from(since.as_secs()).unwrap_or(i64::MAX);
    Value::ZonedDateTime(seconds, since.subsec_nanos(), 0)
}

/// The parameters that say when something is asked and by whom, where it does not matter.
pub(crate) fn some() -> BTreeMap<String, Value> {
    BTreeMap::from([
        (NOW.to_owned(), Value::ZonedDateTime(0, 0, 0)),
        (USER.to_owned(), Value::Text("anyone".to_owned())),
    ])
}

/// The parameters that say `occasion`.
pub(crate) fn told(occasion: &Occasion) -> BTreeMap<String, Value> {
    let by = occasion.by().map(|name| (USER.to_owned(), name.into()));
    let now = (NOW.to_owned(), time(occasion.now()));
    by.into_iter().chain([now]).collect()
}
