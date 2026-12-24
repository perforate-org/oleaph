//! Telling the shards of a transaction across them how it came out, once
//! its primary decided.
//!
//! One that committed did so once the primary said so, and its client is
//! answered then: the other shards are told behind that answer
//! ([`Telling::tell_behind`]). Whoever runs into the locks a shard holds
//! until it is told asks the primary (`super::glance`), or, on a Byzantine
//! fault tolerant shard, may read values a little old; the client itself
//! waits ([`caught_up`]).
//!
//! A client that stops half way leaves the locks to those who run into them,
//! as one that stops while it commits does.

use std::sync::Arc;

use futures_util::future::join_all;
use oleaph_shard::ShardId;
use oleaph_storage::{Decide, Decided};

use super::resolve::{decide, proving};
use crate::shards::Shards;
use crate::shards::untold::{Changed, Owed, Task, Untold};

/// What a coordinator tells the shards of a transaction that its primary
/// decided, all but the primary.
#[derive(Debug)]
pub(super) struct Telling {
    primary: ShardId,
    outcome: Decide,
    others: Vec<ShardId>,
    changed: Arc<Changed>,
}

impl Telling {
    /// The `outcome` of a transaction that `changed` keys, which `primary`
    /// decided, for `others`.
    pub(super) fn new(
        (primary, outcome): (ShardId, Decide),
        others: Vec<ShardId>,
        changed: Changed,
    ) -> Self {
        Self {
            primary,
            outcome,
            others,
            changed: Arc::new(changed),
        }
    }

    /// Tells them all at once, and waits until they are.
    pub(super) async fn tell(self, shards: &impl Shards) {
        let told = self
            .others
            .iter()
            .map(|other| self.tell_one(shards, *other));
        let _told: Vec<Option<Decided>> = join_all(told).await;
    }

    /// Tells them behind the caller, where what may outlive the caller can
    /// ([`Shards::shared`], [`Untold::apart`]) and the client owes few
    /// enough; otherwise as [`Telling::tell`] does.
    pub(super) async fn tell_behind(self, shards: &impl Shards) {
        let behind = shards.shared().zip(shards.untold());
        let behind = behind.and_then(|(shared, untold)| Some((shared, untold, self.owe(untold)?)));
        let Some((shared, untold, owed)) = behind else {
            return self.tell(shards).await;
        };
        let task: Task = Box::pin(async move { self.tell_owed(owed, &shared).await });
        if let Err(task) = untold.apart(task) {
            task.await;
        }
    }

    /// Notes in `untold` that they are to be told, until what this returns
    /// for each of them is dropped: `None` when `untold` takes no more.
    fn owe(&self, untold: &Untold) -> Option<Vec<Owed>> {
        let others = self.others.iter();
        others
            .map(|other| untold.owe(*other, &self.changed))
            .collect()
    }

    /// Tells them all at once, each of which one of `owed` stands for: who
    /// waits for one hears as it is told.
    async fn tell_owed(self, owed: Vec<Owed>, shards: &impl Shards) {
        let others = self.others.iter().zip(owed);
        let told = others.map(|(other, debt)| async {
            let _decided: Option<Decided> = self.tell_one(shards, *other).await;
            drop(debt);
        });
        let _told: Vec<()> = join_all(told).await;
    }

    /// Tells `other`: how it says the transaction came out there.
    async fn tell_one(&self, shards: &impl Shards, other: ShardId) -> Option<Decided> {
        let primary = [self.primary];
        let assurance = shards.assurance(self.outcome.primary().namespace());
        let witnesses = proving(assurance, &primary);
        decide(shards, other, self.outcome.clone(), witnesses).await
    }
}

/// Waits until `shards` are told of all of this client's transactions that
/// `matters`, by the shard and what changed there.
pub(crate) async fn caught_up(
    shards: &impl Shards,
    matters: impl Fn(ShardId, &Changed) -> bool + Send,
) {
    if let Some(untold) = shards.untold() {
        untold.told(matters).await;
    }
}

/// [`caught_up`] for what changed on `shard`, as far as it `matters`.
pub(crate) async fn caught_up_on(
    shards: &impl Shards,
    shard: ShardId,
    matters: impl Fn(&Changed) -> bool + Send,
) {
    caught_up(shards, move |on, changed| on == shard && matters(changed)).await;
}

#[cfg(test)]
pub(super) mod tests;
