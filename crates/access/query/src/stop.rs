//! Stopping what runs for someone who does not wait for it any longer.

use std::fmt;

use futures_util::FutureExt as _;
use futures_util::future::{BoxFuture, Either, Shared, select};

use crate::unanswered::Unanswered;

/// What has a query stop, which only waits or looks by then. Once its changes
/// are being made, they are.
#[derive(Clone)]
pub struct Stop<'a>(Option<Shared<BoxFuture<'a, ()>>>);

impl fmt::Debug for Stop<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Stop").finish_non_exhaustive()
    }
}

impl<'a> Stop<'a> {
    /// Nothing: it runs to its end.
    #[must_use]
    pub const fn never() -> Self {
        Self(None)
    }

    /// Once `asked` comes.
    pub fn once(asked: impl Future<Output = ()> + Send + 'a) -> Self {
        Self(Some(asked.boxed().shared()))
    }

    /// What `work` comes to, which may be dropped wherever it waits.
    ///
    /// # Errors
    ///
    /// [`Unanswered::Stopped`], when it is to stop before.
    pub(crate) async fn unless<T>(&self, work: BoxFuture<'_, T>) -> Result<T, Unanswered> {
        let Some(asked) = &self.0 else {
            return Ok(work.await);
        };
        match select(asked.clone(), work).await {
            Either::Left(_) => Err(Unanswered::Stopped),
            Either::Right((done, _)) => Ok(done),
        }
    }
}
