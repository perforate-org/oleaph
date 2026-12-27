//! Waiting for transactions in the way of a call that runs ahead.
//!
//! A shard refuses to prepare a part that changes what another transaction
//! prepared there is to change. On a Byzantine fault tolerant shard that
//! refusal takes as long as a part prepared, and what was prepared elsewhere
//! has to be aborted. So a client asks a member of each shard for the keys
//! that are locked while it runs the call ahead, which costs the call no
//! time, and lets those who hold one it touches finish first.
//!
//! What a member tells proves nothing: one that lies has the client wait
//! for a while, and one that is behind lets it run into the lock.

use std::collections::BTreeSet;
use std::iter::successors;
use std::ops::Bound;

use futures_util::future::join_all;
use oleaph_shard::{NamespaceId, ShardId};
use oleaph_storage::{Fate, Lock, Span};

use super::resolve::settle;
use crate::remote::{Call, Reply};
use crate::shards::Shards;
use crate::shards::pauses::pauses;

/// The most shards asked about one span.
const MOST_SHARDS: usize = 1 << 4;

/// How many times a client looks again for the locks to be gone before it
/// goes on: a tenth of a second or two, with the pauses between.
const LOOKS: usize = 8;

/// How many times it does before it asks what became of whose they are:
/// their coordinator tells the shard sooner, unless it stopped.
const TRUSTING: usize = 5;

/// A key that is locked on a shard.
pub(super) type Locked = (ShardId, Vec<u8>, Lock);

/// The keys in `spans` of `namespace` that are locked, as a replica of each
/// shard tells.
pub(super) async fn locked(
    shards: &impl Shards,
    namespace: NamespaceId,
    spans: Vec<Span>,
) -> Vec<Locked> {
    let on: BTreeSet<ShardId> = spans
        .iter()
        .flat_map(|span| holders(shards, namespace, span))
        .collect();
    let asked = on.into_iter().map(|shard| {
        let call = Call::Locked(spans.clone());
        async move { (shard, shards.call(shard, call).await) }
    });
    let told = join_all(asked).await.into_iter();
    told.flat_map(|(shard, reply)| {
        let keys = if let Some(Reply::Locked(keys)) = reply {
            keys
        } else {
            Vec::new()
        };
        keys.into_iter().map(move |(key, lock)| (shard, key, lock))
    })
    .collect()
}

/// The shards of `namespace` that hold `span`, as far as the client knows.
fn holders(shards: &impl Shards, namespace: NamespaceId, span: &Span) -> Vec<ShardId> {
    let holds = |part: &Span| {
        let shard = shards.located(namespace, part.start())?;
        let (_, after) = shard.keys().head(part)?;
        Some((shard.id(), after))
    };
    let parts = successors(holds(span), |(_, after)| holds(after.as_ref()?));
    parts.map(|(id, _)| id).take(MOST_SHARDS).collect()
}

/// Waits until none of the keys of `locked`, of `namespace`, is, or for a
/// while.
pub(super) async fn pass(shards: &impl Shards, namespace: NamespaceId, mut locked: Vec<Locked>) {
    let mut looks = 0_usize;
    for pause in pauses().take(LOOKS) {
        shards.pause(pause).await;
        if looks >= TRUSTING {
            let settled = locked
                .iter()
                .map(|(shard, _, lock)| settle(shards, *shard, lock));
            let _fates: Vec<Option<Fate>> = join_all(settled).await;
        }
        looks = looks.saturating_add(1);
        let keys = locked.iter().map(|(_, key, _)| Bound::Included(&**key));
        let keys = keys.filter_map(|key| Span::between(key, key));
        locked = self::locked(shards, namespace, keys.collect()).await;
        if locked.is_empty() {
            return;
        }
    }
}

#[cfg(test)]
mod tests;
