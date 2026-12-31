//! Trying the new version of an app on requests that the one before it has
//! answered, before anybody gets it.
//!
//! What both versions make of a request is dropped, so nobody notices. The
//! new one is held to fail a request only if the one before it answers the
//! same on the same copy of the shard's state, and that twice over, on two
//! copies: a request that the first run of it left unanswerable, or that
//! fails now and then, is no evidence.
//!
//! The leader of each shard, or each member of its committee, tries what it
//! answered itself, one request at a time, and rests three times as long as each
//! took: at most a quarter of a core goes to it, which the app is not charged
//! for.

use std::sync::Arc;
use std::time::Duration;

use oleaph_consensus::{Duty, Replicated};
use oleaph_net::{Inbox, Replicas, Searching as _};
use oleaph_shard::{Reading, Source};
use oleaph_storage::{Medium, Searched, Shadowing, Trying};
use oleaph_turns::Whose;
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
    /// Starts trying versions on what the shards led in `inbox`'s store and the
    /// BFT shards of `replicas` answer, where those that only read search
    /// `indexes`.
    #[must_use]
    pub fn start(inbox: Inbox, replicas: Replicas, indexes: Indexes) -> Self {
        let task = tokio::spawn(async move {
            loop {
                let began = Instant::now();
                look_at_all(&inbox, &replicas, &indexes).await;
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

/// Tries a version on one request on each shard led in `inbox`'s store and each
/// of `replicas`, where one waits.
async fn look_at_all(inbox: &Inbox, replicas: &Replicas, indexes: &Indexes) {
    for replica in inbox.replicas() {
        // What another that leads answered, it has to try itself.
        if replica.duty() == Duty::Mine {
            look(&*replica, &indexes.index(replica.shard_id())).await;
        }
    }
    for (shard, replica) in replicas.all() {
        look(&*replica, &indexes.index(shard)).await;
    }
}

/// Tries a version on one request that `replica` answered, if one waits there,
/// where it searches `index`.
async fn look(replica: &impl Replicated, index: &Searched) {
    let next = replica.read(|state| state.kv().shadowing()).await;
    // One that cannot be read tells nothing.
    let Ok(Some(shadowing)) = next else {
        return;
    };
    let shadowing = Arc::new(shadowing);
    for last in [Trying::After, Trying::AfterForGood] {
        let (index, shadowing) = (index.clone(), Arc::clone(&shadowing));
        let trial = Whose::of("trials of new versions");
        let tried =
            replica.read_apart(trial, move |state| compare(state, &index, &shadowing, last));
        // Nor does one that could not be tried.
        if !matches!(tried.await, Ok(Compared::Worse)) {
            break;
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
        let kept = kept
            .answering(call.access(), Whose::of("trials of new versions"))
            .searching(index.clone());
        let now = shadowing.at().max(kv.now());
        let ran = kept.run_beside(call, now, (&mut kv, &mut sketch));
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
