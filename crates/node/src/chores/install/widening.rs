//! Taking the versions of apps that are on their way to their next steps.
//!
//! The node that leads the meta shard looks at them after each of its
//! [beats](crate::chores::report): one whose step's time is over goes on if
//! every shard of its space has told that it has that step, which
//! [`widen`] sees to. Those that fail too many are stopped as the meta shard
//! is told of it, by whichever node tells.

use std::time::SystemTime;

use oleaph_consensus::{Duty, Replicated as _};
use oleaph_meta::{Registry, Reported, due, widen};
use oleaph_net::Inbox;
use oleaph_shard::{Shard, ShardId, ShardMap};
use oleaph_storage::Deadline;

/// Has each version that is due take its next step, if this node leads the
/// meta shard: how many did. One that does not is looked at again on the next
/// round.
pub async fn go_on(inbox: &Inbox) -> usize {
    let Some(meta) = inbox.replica(ShardId::META) else {
        return 0;
    };
    if meta.duty() != Duty::Mine {
        return 0;
    }
    let now = Deadline::of(SystemTime::now());
    let due = meta.read_local(|state| due(state.kv(), now));
    let due = due.unwrap_or_default();
    if due.is_empty() {
        return 0;
    }
    let Ok(registry) = meta.read_local(|state| Registry::read(state.kv())) else {
        return 0;
    };
    let mut went = 0_usize;
    for (space, app) in due {
        let map = registry.map(space);
        let shards = map.iter().flat_map(ShardMap::iter);
        let shards = shards.map(Shard::id).collect();
        let seconds = now.millis().checked_div(1_000).unwrap_or_default();
        let step = widen(&*meta, (space, &app), &shards, seconds).await;
        went = went.saturating_add(usize::from(matches!(step, Ok(Reported::Recorded))));
    }
    went
}
