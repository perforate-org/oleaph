//! Stopping what another connection runs, as Ctrl-C in `psql` asks.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use futures_util::future::BoxFuture;
use oleaph_query::{Stop as Stopping, Unanswered};
use parking_lot::Mutex;
use tokio::sync::Notify;

use crate::frame::Key;
use crate::refusal::{Refusal, State};

/// The connections there are, by the keys that their clients were told.
#[derive(Debug, Default)]
pub(crate) struct Running(Mutex<BTreeMap<Key, Arc<Stop>>>);

/// What has a connection stop what it runs.
#[derive(Debug, Default)]
struct Stop {
    /// Someone asks for it.
    asked: Notify,
    /// It runs longer than it may, and this is said of it.
    late: Notify,
    why: Mutex<Option<Refusal>>,
    /// The client left, and once it has.
    leaves: Notify,
    left: OnceLock<()>,
}

/// What tells a connection that its client left.
#[derive(Debug)]
pub(crate) struct Leaving(Arc<Stop>);

impl Leaving {
    /// Stops what the connection runs, now and from here on, where nobody is there to
    /// read what it comes to, and it changes nothing.
    pub(crate) fn tell(self) {
        let _first = self.0.left.set(());
        self.0.leaves.notify_waiters();
    }
}

/// One of them, for as long as it is kept.
#[derive(Debug)]
pub(crate) struct Entry {
    running: Arc<Running>,
    key: Key,
    stop: Arc<Stop>,
}

impl Running {
    /// Adds a connection, under `key`, or one near it if another has that.
    pub(crate) fn enter(self: &Arc<Self>, mut key: Key) -> Entry {
        let stop = Arc::new(Stop::default());
        let mut running = self.0.lock();
        while running.contains_key(&key) {
            key.process = key.process.wrapping_add(1);
        }
        let _none = running.insert(key, Arc::clone(&stop));
        drop(running);
        Entry {
            running: Arc::clone(self),
            key,
            stop,
        }
    }

    /// Stops what the connection of `key` runs now, if there is one and it
    /// runs anything.
    pub(crate) fn stop(&self, key: Key) {
        if let Some(stop) = self.0.lock().get(&key) {
            stop.asked.notify_waiters();
        }
    }
}

impl Entry {
    /// What names it.
    pub(crate) const fn key(&self) -> Key {
        self.key
    }

    /// What `work` comes to, unless someone stops it first. Nothing is
    /// changed by one that is stopped, so it is not for work that may
    /// change something.
    ///
    /// # Errors
    ///
    /// That it was stopped, or the one of `work`.
    pub(crate) async fn unless_stopped<T, E>(
        &self,
        work: impl Future<Output = Result<T, E>>,
    ) -> Result<T, Refusal>
    where
        Refusal: From<E>,
    {
        tokio::select! {
            done = work => Ok(done?),
            why = self.stopped() => Err(why),
            () = self.left() => Err(Refusal::new(State::Canceled, "the client is gone")),
        }
    }

    /// Comes once the client left.
    async fn left(&self) {
        let leaves = self.stop.leaves.notified();
        if self.stop.left.get().is_none() {
            leaves.await;
        }
    }

    /// What is to tell it that the client left.
    pub(crate) fn leaving(&self) -> Leaving {
        Leaving(Arc::clone(&self.stop))
    }

    /// Comes once someone stops it after this was called, also between two
    /// polls, or it runs longer than it may: work that may not be
    /// dropped at any point looks at it wherever it may be.
    pub(crate) fn stopped(&self) -> impl Future<Output = Refusal> + '_ {
        let (asked, late) = (self.stop.asked.notified(), self.stop.late.notified());
        let why = self.stop.why.lock().clone();
        async move {
            if let Some(why) = why {
                return why;
            }
            tokio::select! {
                () = asked => {}
                () = late => {}
            }
            self.stop.why.lock().clone().unwrap_or_else(|| {
                Refusal::new(State::Canceled, "canceling statement due to user request")
            })
        }
    }

    /// What `work` comes to, which looks itself at what has it stop.
    pub(crate) async fn until_stopped<'s, T>(
        &'s self,
        work: impl FnOnce(Stopping<'s>) -> BoxFuture<'s, Result<T, Unanswered>>,
    ) -> Result<T, Refusal> {
        let why = Arc::new(OnceLock::new());
        let (stopped, told) = (self.stopped(), Arc::clone(&why));
        let done = work(Stopping::once(async move {
            let _first = told.set(stopped.await);
        }));
        match (done.await, why.get()) {
            (Err(Unanswered::Stopped), Some(why)) => Err(why.clone()),
            (done, _) => Ok(done?),
        }
    }

    /// What stops it once it runs longer than it may.
    pub(crate) fn timer(&self) -> Timer {
        Timer(Arc::clone(&self.stop))
    }
}

/// What stops what a connection runs once that runs longer than it may.
#[derive(Debug)]
pub(crate) struct Timer(Arc<Stop>);

impl Timer {
    /// What `work` comes to, which is stopped as soon as it may be after `limit`, for
    /// what that says.
    pub(crate) async fn during<T>(
        self,
        limit: impl Future<Output = Refusal>,
        mut work: BoxFuture<'_, T>,
    ) -> T {
        let why = tokio::select! {
            biased;
            done = &mut work => return done,
            why = limit => why,
        };
        *self.0.why.lock() = Some(why);
        self.0.late.notify_waiters();
        let done = work.await;
        *self.0.why.lock() = None;
        done
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        let _entry = self.running.0.lock().remove(&self.key);
    }
}

#[cfg(test)]
mod tests {
    use std::future::{pending, ready};
    use std::sync::Arc;

    use futures_util::FutureExt as _;
    use tokio::task::yield_now;

    use super::Running;
    use crate::frame::Key;
    use crate::refusal::{Refusal, State};

    #[test]
    fn a_connection_is_stopped_by_its_key_alone() {
        let running = Arc::new(Running::default());
        let key = Key {
            process: 7,
            secret: 7,
        };
        let one = running.enter(key);
        assert_eq!(one.key(), key);
        let two = running.enter(key);
        assert_ne!(one.key(), two.key());
        let mut waits = Box::pin(one.unless_stopped(pending::<Result<(), Refusal>>()));
        assert!(waits.as_mut().now_or_never().is_none());
        running.stop(two.key());
        let wrong = Key {
            secret: 8,
            ..one.key()
        };
        running.stop(wrong);
        assert!(waits.as_mut().now_or_never().is_none());
        running.stop(one.key());
        assert!(matches!(waits.as_mut().now_or_never(), Some(Err(_))));
        // It is stopped once, and what comes after runs.
        let next = one.unless_stopped(ready(Ok::<_, Refusal>(1)));
        assert_eq!(next.now_or_never(), Some(Ok(1)));
        drop(waits);
        // Nor is it lost when nobody looks at the time.
        let stopped = one.stopped();
        running.stop(one.key());
        assert!(stopped.now_or_never().is_some());
        assert!(one.stopped().now_or_never().is_none());
        // What runs too long is stopped wherever it looks, and what comes after runs.
        let endless = Box::pin(one.unless_stopped(pending::<Result<(), Refusal>>()));
        let why = || Refusal::new(State::Canceled, "too long");
        let late = one.timer().during(ready(why()), endless).now_or_never();
        assert_eq!(late, Some(Err(why())));
        let looks = Box::pin(async {
            yield_now().await;
            one.stopped().now_or_never().is_some()
        });
        let looked = one.timer().during(ready(why()), looks);
        assert_eq!(looked.now_or_never(), Some(true));
        assert!(one.stopped().now_or_never().is_none());
        // Nothing that only reads runs for a client that left, and it is known for good.
        let mut reads = Box::pin(one.unless_stopped(pending::<Result<(), Refusal>>()));
        assert!(reads.as_mut().now_or_never().is_none());
        one.leaving().tell();
        assert!(matches!(reads.as_mut().now_or_never(), Some(Err(_))));
        drop(reads);
        let another = one.unless_stopped(pending::<Result<(), Refusal>>());
        assert!(matches!(another.now_or_never(), Some(Err(_))));
        assert!(one.stopped().now_or_never().is_none(), "a change goes on");
        drop((one, two));
        assert!(running.0.lock().is_empty());
    }
}
