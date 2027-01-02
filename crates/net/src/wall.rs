//! The runtime a client runs on over QUIC: the wall clock and Tokio's
//! timers, and how long it waits for what nobody may need any more.

use std::future::Future;
use std::time::{Duration, SystemTime};

use oleaph_client::{Task, Time};
use oleaph_storage::Deadline;
use tokio::runtime::Handle;

/// The wall clock, in nanoseconds since the Unix epoch, and Tokio's
/// timers.
///
/// Coordinators on different machines share this clock as well as their
/// clocks agree; one that is off only resolves a transaction too early or
/// too late.
#[derive(Debug, Clone, Copy, Default)]
#[non_exhaustive]
pub struct Wall;

impl Time for Wall {
    fn now(&self) -> Deadline {
        Deadline::of(SystemTime::now())
    }

    async fn pause(&self, length: Duration) {
        tokio::time::sleep(length).await;
    }

    async fn within<F>(&self, limit: Duration, future: F) -> Option<F::Output>
    where
        F: Future + Send,
        F::Output: Send,
    {
        tokio::time::timeout(limit, future).await.ok()
    }

    /// On the Tokio runtime the caller runs on, if it does.
    fn apart(task: Task) -> Result<(), Task> {
        let Ok(runtime) = Handle::try_current() else {
            return Err(task);
        };
        drop(runtime.spawn(task));
        Ok(())
    }
}

/// What `answering` comes to, unless whoever asked is `gone` before.
pub(crate) async fn while_there<T>(
    answering: impl Future<Output = T>,
    gone: impl Future,
) -> Option<T> {
    tokio::select! {
        biased;
        answer = answering => Some(answer),
        _ = gone => None,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_client::Time as _;

    use super::Wall;

    #[tokio::test]
    async fn the_wall_clock_runs_and_times_out() {
        let before = Wall.now();
        Wall.pause(Duration::from_millis(5)).await;
        assert!(Wall.now() > before, "time passed");
        assert!(before.millis() > 1_700_000_000_000, "since the epoch");
        let late = Wall
            .within(Duration::from_millis(1), std::future::pending::<()>())
            .await;
        assert_eq!(late, None, "timed out");
        let soon = Wall.within(Duration::from_secs(1), async { 3 }).await;
        assert_eq!(soon, Some(3), "in time");
    }

    #[test]
    fn a_task_runs_apart_on_the_runtime_alone() {
        let (said, hears) = std::sync::mpsc::channel();
        let task = Box::pin(async move { said.send(1).unwrap() });
        let Err(task) = Wall::apart(task) else {
            panic!("no runtime runs it");
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async {
            assert!(Wall::apart(task).is_ok(), "one does");
            assert!(hears.try_recv().is_err(), "nobody waited for it");
            tokio::task::yield_now().await;
            assert_eq!(hears.try_recv(), Ok(1), "it ran");
        });
    }
}
