//! Changing the format of the data that the apps keep, while they run.
//!
//! When an app is to write its data in a newer format, the leader of each of
//! its shards tells the meta shard what the shard runs, and how far it is with
//! the values that it holds. The meta shard changes the format once every shard
//! runs the version, and forgets the old one once all is rewritten.
//!
//! A leader has its shard rewrite the values some at a time, each some in a
//! command of its own, so that calls run between them.

use std::collections::BTreeSet;
use std::time::Duration;

use futures_util::future::join_all;
use oleaph_consensus::{Duty, Replicated as _};
use oleaph_meta::{Left, Look, Looked, Registry};
use oleaph_net::{Inbox, Replica};
use oleaph_shard::ShardStateOn;
use oleaph_storage::{AppName, Command, Install, Medium, Outcome};
use tokio::time::timeout;

use super::installs;

/// For how long of a round a shard rewrites values: the rest is for what else
/// its leader does.
const LASTS: Duration = Duration::from_secs(2);

/// Has each shard that this node leads go on rewriting the values that are in a
/// format of before: how far each is then with the apps whose format changes by
/// `registry`.
pub(super) async fn rewrite(inbox: &Inbox, registry: &Registry) -> Vec<Looked> {
    let replicas = inbox.replicas();
    let led = replicas
        .iter()
        .filter(|replica| installs(replica))
        .filter(|replica| replica.duty() == Duty::Mine);
    let each = join_all(led.map(async |replica| {
        // What it did not come to is left for a later round.
        let _late = timeout(LASTS, rewrite_on(replica)).await;
        looks(replica, registry)
    }));
    each.await.into_iter().flatten().collect()
}

/// The same for the shard of `replica`, until none is left that it can rewrite.
async fn rewrite_on(replica: &Replica) {
    while let Some(app) = replica.read_local(next) {
        let proposed = replica
            .propose(Command::Install(Install::Rewriting(app)))
            .await;
        // A value that a transaction holds is looked at in a later round.
        let Ok(Outcome::Committed(_)) = proposed else {
            return;
        };
    }
}

/// An app of the shard of `state` with values left that it can rewrite.
fn next(state: &ShardStateOn<impl Medium>) -> Option<AppName> {
    let mut left = state.kv().rewritings();
    let (app, _) = left.find(|(_, rewriting)| rewriting.stopped().is_none())?;
    Some(app.clone())
}

/// How far the shard of `replica`, which this node leads, is with each app whose
/// format changes by `registry`.
fn looks(replica: &Replica, registry: &Registry) -> Vec<Looked> {
    let shard = replica.shard_id();
    replica.read_local(|state| {
        let (space, kv) = (state.shard().space(), state.kv());
        let changing: BTreeSet<_> = registry.changing(space).collect();
        let there = kv.apps().filter(|(app, _)| changing.contains(app));
        let looks = there.map(|(app, editions)| {
            let keys = app.keys().within(state.shard().keys());
            let look = Look::new(editions.writing(), keys, Left::of(kv.rewriting(app)));
            Looked::new((space, app.clone()), shard, look)
        });
        looks.collect()
    })
}
