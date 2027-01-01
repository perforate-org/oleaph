//! Reads that whoever asked no longer waits for.

use std::pin::pin;

use tokio::sync::oneshot;

use crate::failure::{Code, Failure};

/// What a long read is stopped by. A write goes on: stopped half way, it could
/// leave keys locked for a while.
#[derive(Debug)]
pub struct Stop(Option<oneshot::Receiver<()>>);

/// Stops what goes by its [`Stop`].
#[derive(Debug)]
pub struct Stopper(oneshot::Sender<()>);

impl Stop {
    /// One that never comes.
    #[must_use]
    pub const fn never() -> Self {
        Self(None)
    }

    /// One that comes when the [`Stopper`] says so.
    #[must_use]
    pub fn new() -> (Stopper, Self) {
        let (sender, receiver) = oneshot::channel();
        (Stopper(sender), Self(Some(receiver)))
    }

    /// Returns when it comes.
    async fn come(self) {
        let came = match self.0 {
            Some(receiver) => receiver.await.is_ok(),
            None => false,
        };
        if !came {
            std::future::pending::<()>().await;
        }
    }

    /// What `work` ends with, unless it comes first and `is_read` finds that
    /// the work only reads.
    pub(crate) async fn or<T, E: Into<Failure>>(
        self,
        work: impl Future<Output = Result<T, E>>,
        is_read: impl FnOnce() -> bool,
    ) -> Result<T, Failure> {
        let mut work = pin!(work);
        tokio::select! {
            biased;
            came = &mut work => return came.map_err(Into::into),
            () = self.come() => {}
        }
        if is_read() {
            return Err(Failure::new(Code::Closed, &"the call was given up"));
        }
        work.await.map_err(Into::into)
    }
}

impl Stopper {
    /// Stops it, unless it ended.
    pub fn stop(self) {
        let _ended = self.0.send(());
    }
}

#[cfg(test)]
mod tests {
    use std::future::{pending, ready};

    use futures_util::FutureExt as _;

    use super::Stop;
    use crate::failure::Failure;

    #[test]
    fn a_read_ends_when_it_is_stopped_and_a_write_goes_on() {
        let never = || pending::<Result<(), Failure>>();
        let done = || ready(Ok::<_, Failure>(7));
        assert_eq!(Stop::never().or(never(), || true).now_or_never(), None);
        assert_eq!(
            Stop::never().or(done(), || true).now_or_never(),
            Some(Ok(7))
        );
        let (forgotten, unmoved) = Stop::new();
        drop(forgotten);
        assert_eq!(
            unmoved.or(never(), || true).now_or_never(),
            None,
            "forgotten"
        );
        for (is_read, code) in [(true, Some("closed")), (false, None)] {
            let (stopper, stop) = Stop::new();
            stopper.stop();
            let came = stop.or(never(), || is_read).now_or_never();
            assert_eq!(came.map(|came| came.unwrap_err().code()), code);
        }
    }
}
