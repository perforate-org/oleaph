//! Word of the first change of what somebody minds.

use std::collections::BTreeMap;
use std::io;
use std::pin::pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use futures_util::future::{Either, pending, select};
use oleaph_client::{AsOf, Findings, Look, Mind, Read, Shards, Sight};
use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::{Deadline, Reads};
use parking_lot::Mutex;
use tokio::sync::Notify;

use crate::ear::{Bell, Hears, PATIENCE};
use crate::ears::{BEHIND, Came, Ears, Watch};

pub use self::copies::{Copies, Value};

mod copies;

/// How long to wait at most before the clock is looked at again: it may be set
/// forward.
const LOOK: Duration = Duration::from_secs(1);

/// How long something is believed to stand by the last word of it.
const BELIEVED: Duration = BEHIND.saturating_add(PATIENCE);

/// Tells once that what somebody minds may be another than it was: whoever
/// keeps a copy of what they read after they minded it hears before the copy
/// stays wrong. That is `specs/live/mind.qnt`.
#[derive(Debug)]
pub struct Tidings<S> {
    shards: S,
    ears: Ears,
    ends: Arc<Ends>,
}

/// Something that is minded for as long as this is there.
#[derive(Debug)]
pub struct Minded {
    watch: Watch,
    end: Option<End>,
}

impl Minded {
    /// Whether it is known at `now` to be what it was, by a word that is not
    /// too old: nobody is told of anything while the process sleeps.
    fn stands(&self, now: Deadline) -> bool {
        self.end.as_ref().is_none_or(|end| now < end.at.0)
            && self.watch.through() >= now.ago(BELIEVED)
    }
}

impl<S: Shards> Tidings<S> {
    /// Of what `shards` hold.
    ///
    /// # Errors
    ///
    /// When the system gives no random number to be known to the leaders by.
    pub fn new(shards: S) -> io::Result<Self> {
        Ok(Self {
            shards,
            ears: Ears::new()?,
            ends: Arc::default(),
        })
    }

    /// Hears what changes, for as long as it is polled: nobody is told of
    /// anything without it.
    pub async fn listen(&self) {
        let heard = pin!(self.ears.listen(&self.shards));
        let ended = pin!(self.ends.listen(&self.shards));
        match select(heard, ended).await {
            Either::Left(((), _)) | Either::Right(((), _)) => {}
        }
    }

    /// Minds `mind` of `space`: `hears` is told once that may be another than
    /// whoever reads it after this finds. `None` when nobody watches it, or it
    /// changed already.
    pub async fn mind(&self, space: SpaceId, mind: Mind, hears: Weak<dyn Hears>) -> Option<Minded> {
        let shard = self.shards.locate(space, mind.span().start())?;
        let (minded, _nothing) = self.look((shard, Look::Mind(mind)), hears).await?;
        Some(minded)
    }

    /// The value of `key` in `space`, which one leader answers for, and minds
    /// it: the newest there is, by the leader that tells of the next. `None` as
    /// for [`Self::mind`].
    async fn value(
        &self,
        (space, key): (SpaceId, &[u8]),
        hears: Weak<dyn Hears>,
    ) -> Option<(Minded, Option<Vec<u8>>)> {
        let shard = self.shards.locate(space, key)?;
        let look = Look::Value(key.to_vec());
        let (minded, sight) = self.look((shard, look), hears).await?;
        let Sight::Value(value) = sight else {
            return None;
        };
        Some((minded, value))
    }

    /// What `look` finds on `shard`, once that is minded.
    async fn look(
        &self,
        (shard, look): (ShardId, Look),
        hears: Weak<dyn Hears>,
    ) -> Option<(Minded, Sight)> {
        let read = Read::Looks(AsOf::new(self.shards.now(), vec![look]));
        let bell = Arc::new(Bell::of(Weak::clone(&hears)));
        let asked = (shard, read, Reads::Agreed);
        let came = self.ears.read(&self.shards, asked, &bell).await?;
        let Came::Found {
            findings: Findings::Sights(mut sights),
            until,
            watch: Some(watch),
        } = came
        else {
            return None;
        };
        if watch.end().is_some() {
            return None;
        }
        let end = until.map(|until| Ends::add(&self.ends, until, hears));
        Some((Minded { watch, end }, sights.pop()?))
    }
}

/// Who is to be told once a moment comes at which something is gone though
/// nobody writes.
#[derive(Debug, Default)]
struct Ends {
    ahead: Mutex<BTreeMap<(Deadline, u64), Weak<dyn Hears>>>,
    numbers: AtomicU64,
    /// Woken once there is an earlier one than before.
    is_sooner: Notify,
}

/// One of them, who is not told once this is dropped.
#[derive(Debug)]
struct End {
    ends: Arc<Ends>,
    at: (Deadline, u64),
}

impl Drop for End {
    fn drop(&mut self) {
        let _hears = self.ends.ahead.lock().remove(&self.at);
    }
}

impl Ends {
    fn add(ends: &Arc<Self>, until: Deadline, hears: Weak<dyn Hears>) -> End {
        let at = (until, ends.numbers.fetch_add(1, Ordering::Relaxed));
        let mut ahead = ends.ahead.lock();
        let _none = ahead.insert(at, hears);
        if ahead
            .first_key_value()
            .is_some_and(|(first, _)| *first == at)
        {
            ends.is_sooner.notify_one();
        }
        drop(ahead);
        End {
            ends: Arc::clone(ends),
            at,
        }
    }

    /// Tells each in time, for as long as it is polled.
    async fn listen(&self, shards: &impl Shards) {
        loop {
            let now = shards.now();
            for hears in self.due(now) {
                hears.changed();
            }
            let next = self.ahead.lock().keys().next().map(|(until, _)| *until);
            let sooner = pin!(self.is_sooner.notified());
            let next = pin!(async {
                match next {
                    Some(next) => shards.pause(next.since(now).min(LOOK)).await,
                    None => pending().await,
                }
            });
            match select(sooner, next).await {
                Either::Left(((), _)) | Either::Right(((), _)) => {}
            }
        }
    }

    /// Those whose moment came by `now`, who are not told again.
    fn due(&self, now: Deadline) -> Vec<Arc<dyn Hears>> {
        let mut ahead = self.ahead.lock();
        let later = ahead.split_off(&(now.next(), 0));
        let due = std::mem::replace(&mut *ahead, later);
        drop(ahead);
        due.into_values()
            .filter_map(|hears| hears.upgrade())
            .collect()
    }
}
