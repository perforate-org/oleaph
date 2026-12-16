//! Installing on each shard the apps its namespace's records say.
//!
//! The operator records the apps of a namespace, who may write it, and
//! the fuel a call in it may burn, in the meta shard. The leader of each shard compares what its shard has
//! installed with those records every
//! [`KEPT_EVERY`](crate::namespace::KEPT_EVERY), and proposes an
//! [`Install`] for each difference: every replica of the shard then
//! switches at the same place in its log. A proposal that does not apply
//! is made again on the next round.

use std::collections::BTreeMap;

use oleaph_consensus::{Duty, Replicated as _};
use oleaph_meta::{Registry, module};
use oleaph_net::{Replica, Store};
use oleaph_shard::ShardId;
use oleaph_storage::{AppName, Command, Digest, Fuel, Install, Outcome, Writers};

/// Proposes what makes the apps, the writers and the fuel of each shard
/// this node leads those its namespace's records say.
///
/// How many changes applied; `None` when this node holds no replica of
/// the meta shard, or its records do not read.
pub async fn install(store: &Store) -> Option<usize> {
    let meta = store.inbox().replica(ShardId::META)?;
    let registry = meta.read_local(|state| Registry::read(state.kv())).ok()?;
    let body = |digest| {
        meta.read_local(|state| module(state.kv(), digest))
            .ok()
            .flatten()
    };
    let mut applied = 0_usize;
    for replica in store.replicas() {
        if led(&replica) {
            applied = applied.saturating_add(install_on(&replica, &registry, body).await);
        }
    }
    Some(applied)
}

/// Whether this node leads `replica`, of a shard that is not the meta
/// shard, which installs no apps.
fn led(replica: &Replica) -> bool {
    replica.shard_id() != ShardId::META && replica.is_initialized() && replica.duty() == Duty::Mine
}

/// Proposes on `replica`, which this node leads, what makes its shard
/// have the apps, the writers and the fuel `registry` records: how many
/// applied.
async fn install_on(
    replica: &Replica,
    registry: &Registry,
    body: impl Fn(Digest) -> Option<Vec<u8>>,
) -> usize {
    let (namespace, installed, writers, fuel) = replica.read_local(|state| {
        let kv = state.kv();
        let installed: BTreeMap<AppName, Digest> = kv
            .apps()
            .map(|(app, digest)| (app.clone(), digest))
            .collect();
        (
            state.shard().namespace(),
            installed,
            kv.writers(),
            kv.fuel(),
        )
    });
    let recorded: BTreeMap<AppName, Digest> = registry
        .apps(namespace)
        .map(|(app, digest)| (app.clone(), digest))
        .collect();
    let wanted = (
        &recorded,
        registry.writers(namespace),
        registry.fuel(namespace),
    );
    let mut applied = 0_usize;
    for change in changes(wanted, (&installed, writers, fuel), body) {
        if let Ok(Outcome::Committed(_)) = replica.propose(Command::Install(change)).await {
            applied = applied.saturating_add(1);
        }
    }
    applied
}

/// What makes a shard that has `installed`, lets `writers` write it and
/// gives each call `fuel` have the apps, the writers and the fuel its
/// namespace's records say, with the body of each version `body` finds:
/// a version whose body it does not find is left for a later round.
fn changes(
    (recorded, kept, given): (&BTreeMap<AppName, Digest>, Writers, Fuel),
    (installed, writers, fuel): (&BTreeMap<AppName, Digest>, Writers, Fuel),
    body: impl Fn(Digest) -> Option<Vec<u8>>,
) -> Vec<Install> {
    let mut changes: Vec<Install> = recorded
        .iter()
        .filter(|&(app, digest)| installed.get(app) != Some(digest))
        .filter_map(|(app, &digest)| {
            Some(Install::App {
                app: app.clone(),
                body: body(digest)?,
            })
        })
        .collect();
    changes.extend(
        installed
            .keys()
            .filter(|app| !recorded.contains_key(*app))
            .map(|app| Install::Removal(app.clone())),
    );
    if kept != writers {
        changes.push(Install::Writers(kept));
    }
    if given != fuel {
        changes.push(Install::Fuel(given));
    }
    changes
}

#[cfg(test)]
mod tests;
