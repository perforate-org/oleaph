//! Stopping what another connection runs, as Ctrl-C in `psql` asks.

use std::collections::BTreeMap;
use std::sync::Arc;

use parking_lot::Mutex;
use tokio::sync::Notify;

use crate::frame::Key;
use crate::refusal::{Refusal, State};

/// The connections there are, by the keys that their clients were told.
#[derive(Debug, Default)]
pub(crate) struct Running(Mutex<BTreeMap<Key, Arc<Notify>>>);

/// One of them, for as long as it is kept.
#[derive(Debug)]
pub(crate) struct Entry {
    running: Arc<Running>,
    key: Key,
    stop: Arc<Notify>,
}

impl Running {
    /// Adds a connection, under `key`, or one near it if another has that.
    pub(crate) fn enter(self: &Arc<Self>, mut key: Key) -> Entry {
        let stop = Arc::new(Notify::new());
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
            stop.notify_waiters();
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
        }
    }

    /// Comes once someone stops it after this was called, also between two
    /// polls: work that may not be dropped at any point looks at it wherever
    /// it may be.
    pub(crate) fn stopped(&self) -> impl Future<Output = Refusal> + '_ {
        let stopped = self.stop.notified();
        async move {
            stopped.await;
            let said = "canceling statement due to user request";
            Refusal::new(State::Canceled, said)
        }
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

    use super::Running;
    use crate::frame::Key;
    use crate::refusal::Refusal;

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
        drop((one, two));
        assert!(running.0.lock().is_empty());
    }
}
