//! Trying the new version of an app on requests that the one before it has
//! answered, before anybody gets it.
//!
//! What both versions make of a request is dropped, so nobody notices. The
//! new one is held to fail a request only if the one before it answers the
//! same on the same copy of the shard's state, and that twice over, on two
//! copies: a request that the first run of it left unanswerable, or that
//! fails now and then, is no evidence.
//!
//! The leader of each shard tries what it answered itself, one request at a
//! time, and rests three times as long as each took: at most a quarter of a
//! core goes to it, which the app is not charged for.

use std::sync::Arc;
use std::time::Duration;

use oleaph_consensus::{Duty, Replicated as _};
use oleaph_net::{Inbox, Searching as _};
use oleaph_shard::{Reading, Source};
use oleaph_storage::{Medium, Searched, Shadowing, Trying};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::chores::index::Indexes;

/// How often a node looks for requests to try, when there were none.
const EVERY: Duration = Duration::from_millis(500);
/// How many times as long as it took to try some requests the node rests.
const REST: u32 = 3;

/// The trials, which stop when this is dropped.
#[derive(Debug)]
pub struct Shadows {
    task: JoinHandle<()>,
}

impl Shadows {
    /// Starts trying versions on what the shards led in `inbox`'s store
    /// answer, where those that only read search `indexes`.
    #[must_use]
    pub fn start(inbox: Inbox, indexes: Indexes) -> Self {
        let task = tokio::spawn(async move {
            loop {
                let began = Instant::now();
                round(&inbox, &indexes).await;
                let rest = began.elapsed().saturating_mul(REST);
                tokio::time::sleep(rest.max(EVERY)).await;
            }
        });
        Self { task }
    }
}

impl Drop for Shadows {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Tries a version on one request of each shard, if one waits there.
async fn round(inbox: &Inbox, indexes: &Indexes) {
    for replica in inbox.replicas() {
        let next = replica.read_local(|state| (state.shard().id(), state.kv().shadowing()));
        let (shard, Some(shadowing)) = next else {
            continue;
        };
        // Another leads by now, which has requests of its own to try.
        if replica.duty() != Duty::Mine {
            continue;
        }
        let shadowing = Arc::new(shadowing);
        for last in [Trying::After, Trying::AfterForGood] {
            let (index, shadowing) = (indexes.index(shard), Arc::clone(&shadowing));
            let tried = replica.read_apart(move |state| compare(state, &index, &shadowing, last));
            // One that could not be tried tells nothing.
            if !matches!(tried.await, Ok(Compared::Worse)) {
                break;
            }
        }
    }
}

/// How the new version did on a request beside the one before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Compared {
    /// It alone failed.
    Worse,
    /// It did not, or that cannot be told.
    NoWorse,
}

/// Runs the version before and then the new one, as `last` says, on
/// `shadowing` and on `state`, if that is a copy.
fn compare<M: Medium>(
    state: Reading<'_, M>,
    index: &Searched,
    shadowing: &Shadowing,
    last: Trying,
) -> Compared {
    let answers = |trying| {
        let (mut kv, mut sketch) = (state.kv(), state.sketch());
        let kept = kv.in_shadow(shadowing, trying)?;
        let call = shadowing.call();
        let kept = kept.answering(call.access()).searching(index.clone());
        let now = shadowing.at().max(kv.now());
        let ran = call.run_beside(now, (&mut kv, &mut sketch), &kept);
        let (reply, ..) = ran.ok()?.ok()?.into_parts();
        Some(call.is_answered_by(&reply))
    };
    let is_copy = state.source() == Source::Copy;
    if is_copy && answers(Trying::Before) == Some(true) && answers(last) == Some(false) {
        Compared::Worse
    } else {
        Compared::NoWorse
    }
}

#[cfg(test)]
mod tests {
    use super::Shadows;

    #[tokio::test]
    async fn the_trials_stop_with_what_holds_them() {
        let (held, ended) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let _held = held;
            std::future::pending::<()>().await;
        });
        let mut shadows = Some(Shadows { task });
        tokio::task::yield_now().await;
        drop(shadows.take());
        let within = std::time::Duration::from_secs(10);
        let ended = tokio::time::timeout(within, ended).await;
        assert!(ended.is_ok_and(|told| told.is_err()), "it went on");
    }
}
