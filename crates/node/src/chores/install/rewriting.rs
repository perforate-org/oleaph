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
use std::time::{Duration, Instant};

use futures_util::future::join_all;
use oleaph_consensus::{Duty, Replicated as _};
use oleaph_meta::{Far, Left, Look, Looked, Migration, Registry};
use oleaph_net::{Inbox, Replica};
use oleaph_shard::{ShardId, ShardStateOn};
use oleaph_storage::{AppName, Command, Install, Medium, Outcome};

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
        .filter(|replica| installs(replica) && replica.duty() == Duty::Mine);
    let each = join_all(led.map(async |replica| {
        rewrite_on(replica).await;
        looks(replica, registry)
    }));
    each.await.into_iter().flatten().collect()
}

/// The same for the shard of `replica`, for [`LASTS`].
async fn rewrite_on(replica: &Replica) {
    let since = Instant::now();
    while let Some(app) = replica.read_local(next) {
        let proposed = replica
            .propose(Command::Install(Install::Rewriting(app)))
            .await;
        // A value that a transaction holds is looked at in a later round.
        if !matches!(proposed, Ok(Outcome::Committed(_))) || since.elapsed() >= LASTS {
            return;
        }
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
        let changing: BTreeSet<_> = registry.changing(space).map(|(app, _)| app).collect();
        let there = kv.apps().filter(|(app, _)| changing.contains(app));
        let looks = there.map(|(app, editions)| {
            let keys = app.keys().within(state.shard().keys());
            let look = Look::new(editions.writing(), keys, Left::of(kv, app));
            Looked::new((space, app.clone()), shard, look)
        });
        looks.collect()
    })
}

/// How far `app` is with its data as whoever asked is told: which format it
/// writes, those that its data may be in, what it is to come to, and a line for
/// each shard while its format changes.
#[must_use]
pub(crate) fn rewritten(migration: &Migration) -> String {
    let data = migration.data();
    let present: Vec<String> = data.present().map(|format| format.to_string()).collect();
    let mut lines = vec![
        format!("writes {}", migration.writing()),
        format!("holds {}", present.join(" ")),
    ];
    if let Some(goal) = data.goal() {
        lines.push(match data.back() {
            Some(version) => format!("next {goal}, then back to version {version}"),
            None => format!("next {goal}, once every shard runs this version"),
        });
    }
    lines.extend(migration.shards().map(|(shard, far)| of_shard(shard, far)));
    lines.join("\n")
}

/// The line that tells how `far` a `shard` is.
#[must_use]
pub(crate) fn of_shard(shard: ShardId, far: Far<'_>) -> String {
    match far {
        Far::Behind => format!("{shard} waits for this version"),
        Far::Rewriting => format!("{shard} rewrites"),
        Far::Stopped(reason) => format!("{shard} stopped {reason}"),
        Far::Done | _ => format!("{shard} done"),
    }
}
