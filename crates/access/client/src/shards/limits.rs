//! How long a client waits for the answer to what it asks.

use std::time::Duration;

use crate::remote::{Call, Request, Takes};

/// How long a client waits for a call on a shard, retries included.
pub(crate) const CALL_TIMEOUT: Duration = Duration::from_secs(3);

/// The same, for a call that takes long: twice what the most fuel a space
/// lets a read burn takes on a machine that runs it four at a time.
pub(crate) const RUN_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a client waits for one member of a committee before it asks
/// another in its place.
pub(crate) const ASK_TIMEOUT: Duration = Duration::from_secs(1);

/// How long a client waits for `call`, retries included.
pub(crate) fn whole(call: &Call) -> Duration {
    waited(call, CALL_TIMEOUT)
}

/// How long a client waits for one member's reply to `request`.
pub(crate) fn once(request: &Request) -> Duration {
    match request {
        Request::Shard(_, call) => waited(call, ASK_TIMEOUT),
        Request::Map | Request::Judge(_) | Request::Share(..) => ASK_TIMEOUT,
    }
}

/// How long to wait for `call`, where one that takes moments is waited for
/// `moments`.
fn waited(call: &Call, moments: Duration) -> Duration {
    match call.takes() {
        Takes::Moments => moments,
        Takes::Long => RUN_TIMEOUT,
    }
}
