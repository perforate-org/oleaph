//! Simulated time, as clients and replicas read it.

use std::future::Future;
use std::time::Duration;

use oleaph_raft::openraft::{AsyncRuntime as _, Instant as _};
use oleaph_storage::Deadline;
use openraft_rt_sim::{SimInstant, SimRuntime};

/// The simulator's clock, for a [`oleaph_client::Client`]: time is
/// simulated time since the start, and waits jump ahead to it.
#[derive(Debug, Clone, Copy, Default)]
#[non_exhaustive]
pub struct SimClock;

impl oleaph_client::Time for SimClock {
    fn now(&self) -> Deadline {
        now()
    }

    async fn pause(&self, length: Duration) {
        SimRuntime::sleep(length).await;
    }

    async fn within<F>(&self, limit: Duration, future: F) -> Option<F::Output>
    where
        F: Future + Send,
        F::Output: Send,
    {
        SimRuntime::timeout(limit, future).await.ok()
    }
}

/// Simulated time since the start.
pub(crate) fn elapsed() -> Duration {
    SimInstant::now().elapsed_since_start()
}

/// Now on the clock the clients share: simulated time since the start.
pub(crate) fn now() -> Deadline {
    Deadline::new(u64::try_from(elapsed().as_millis()).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_client::Time as _;
    use oleaph_raft::openraft::AsyncRuntime as _;
    use openraft_rt_sim::SimRuntime;

    use super::{SimClock, elapsed};

    #[test]
    fn a_pause_waits_simulated_time() {
        SimRuntime::with_seed(1).block_on(async {
            let start = elapsed();
            SimClock.pause(Duration::from_secs(2)).await;
            assert!(elapsed() >= start + Duration::from_secs(2), "waited");
            let late = SimClock
                .within(
                    Duration::from_secs(1),
                    SimRuntime::sleep(Duration::from_secs(5)),
                )
                .await;
            assert_eq!(late, None, "cut short");
        });
    }
}
