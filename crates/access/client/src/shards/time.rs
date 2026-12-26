//! What a client needs of the runtime it runs on.

use std::future::Future;
use std::time::Duration;

use oleaph_storage::Deadline;

use crate::shards::untold::Task;

/// A clock and a timer: the runtime a client runs on.
pub trait Time: Sync {
    /// Now, on the clock that coordinators share.
    fn now(&self) -> Deadline;

    /// Waits `length`.
    fn pause(&self, length: Duration) -> impl Future<Output = ()> + Send;

    /// Runs `future` for at most `limit`: its output, or `None` when it
    /// took longer.
    fn within<F>(
        &self,
        limit: Duration,
        future: F,
    ) -> impl Future<Output = Option<F::Output>> + Send
    where
        F: Future + Send,
        F::Output: Send;

    /// Runs `task` apart from the caller, who does not wait for it.
    ///
    /// # Errors
    ///
    /// The task, when the runtime does not run it: the caller is to.
    fn apart(task: Task) -> Result<(), Task> {
        Err(task)
    }
}
