//! That a connection is still there, as long as it holds locks.

use std::convert::Infallible;
use std::time::Duration;

use oleaph_client::Shards;
use oleaph_shard::NamespaceId;
use oleaph_storage::Deadline;
use parking_lot::Mutex;
use tokio::sync::Notify;

use super::kept::{Holder, Kept, TERM};

/// How long before the end of its term a holder says again that it is there.
pub(super) const EARLY: Duration = Duration::from_secs(13);

/// How long to wait after it could not.
const AGAIN: Duration = Duration::from_millis(500);

/// Whether and until when a connection may hold locks.
#[derive(Debug, Default)]
pub(super) struct Stay {
    standing: Mutex<Standing>,
    changed: Notify,
}

/// How it stands with the locks of a connection.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Standing {
    /// It holds none, and need not say that it is there.
    #[default]
    Idle,
    /// It is known as this holder for so long at least.
    Known(Known),
    /// It could not say in time that it is there: what it held, others may.
    Lost,
}

/// A holder that is known to be there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Known {
    holder: Holder,
    until: Deadline,
    needs: Needs,
}

/// Whether a holder is to stay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Needs {
    /// It holds something.
    Staying,
    /// It holds nothing: if it takes a lock soon, it is still known.
    Nothing,
}

/// The connection lost its locks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Lost;

impl Stay {
    fn now(&self) -> Standing {
        *self.standing.lock()
    }

    /// The holder that the connection is, if it is one `now` and has long
    /// enough to go to take a lock.
    ///
    /// # Errors
    ///
    /// It was one, and lost what it held.
    pub(super) fn known(&self, now: Deadline) -> Result<Option<Holder>, Lost> {
        match self.now() {
            Standing::Idle => Ok(None),
            Standing::Known(known) if known.until > now.after(EARLY) => Ok(Some(known.holder)),
            Standing::Known(known) if known.needs == Needs::Nothing => Ok(None),
            Standing::Known(known) if known.until > now => Ok(Some(known.holder)),
            Standing::Known(_) | Standing::Lost => Err(Lost),
        }
    }

    /// The holder that the connection is or was, if it held anything.
    pub(super) fn holder(&self) -> Option<Holder> {
        match self.now() {
            Standing::Known(known) => Some(known.holder),
            Standing::Idle | Standing::Lost => None,
        }
    }

    /// Whether what the connection holds is still its own `now`.
    ///
    /// # Errors
    ///
    /// It is not.
    pub(super) fn check(&self, now: Deadline) -> Result<(), Lost> {
        match self.now() {
            Standing::Idle => Ok(()),
            Standing::Known(known) if known.needs == Needs::Nothing || known.until > now => Ok(()),
            Standing::Known(_) | Standing::Lost => Err(Lost),
        }
    }

    /// The connection said at `since` that it is there, as `holder`.
    pub(super) fn enter(&self, holder: Holder, since: Deadline) {
        self.set(Standing::Known(Known {
            holder,
            until: since.after(TERM),
            needs: Needs::Nothing,
        }));
    }

    /// What it holds has it need this from now on.
    pub(super) fn need(&self, needs: Needs) {
        if let Standing::Known(known) = self.now() {
            *self.standing.lock() = Standing::Known(Known { needs, ..known });
        }
        self.changed.notify_waiters();
    }

    fn set(&self, standing: Standing) {
        *self.standing.lock() = standing;
        self.changed.notify_waiters();
    }

    /// `holder` said at `since` that it is still there, and it was, or not.
    fn told(&self, holder: Holder, since: Deadline, was: Result<(), Lost>) {
        let mut standing = self.standing.lock();
        if let Standing::Known(known) = &mut *standing
            && known.holder == holder
        {
            match was {
                Ok(()) => known.until = since.after(TERM),
                Err(Lost) => *standing = Standing::Lost,
            }
        }
    }

    /// Says again and again that the connection to `namespace` on `shards` is
    /// there, while it holds anything.
    pub(super) async fn keep<S: Shards>(&self, shards: &S, namespace: NamespaceId) -> Infallible {
        loop {
            let changed = self.changed.notified();
            let known = match self.now() {
                Standing::Known(known) if known.needs == Needs::Staying => known,
                Standing::Known(_) | Standing::Idle | Standing::Lost => {
                    changed.await;
                    continue;
                }
            };
            let now = shards.now();
            let left = known.until.ago(EARLY).since(now);
            if !left.is_zero() {
                tokio::select! {
                    () = shards.pause(left) => {}
                    () = changed => {}
                }
                continue;
            }
            let holder = known.holder;
            match Kept::new(shards, namespace, holder).stay().await {
                Ok(true) => self.told(holder, now, Ok(())),
                Ok(false) => self.told(holder, now, Err(Lost)),
                Err(_) => shards.pause(AGAIN).await,
            }
        }
    }
}
