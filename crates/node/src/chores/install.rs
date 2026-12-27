//! Installing on each shard the apps its space's records say.
//!
//! The operator records the apps of a space, who may write it, the
//! fuel a call in it may burn, where its apps may call out to, whether
//! its replicas index its values for search, what its apps may reach
//! outside their areas and what they may spend, in the meta shard,
//! which judges by the latter what curbs each app. The leader of each
//! shard compares what its shard has installed with those records every
//! [`KEPT_EVERY`], and proposes an [`Install`] for each difference: every
//! replica of the shard then
//! switches at the same place in its log. A proposal that does not apply
//! is made again on the next round. A version is named by its digest
//! alone: every node finds the body in its own replica of the meta shard.
//!
//! A new version of an app is proposed only once this node has compiled
//! it, so the shard runs the version before until then rather than wait
//! on the compilation in its log; one that does not compile is never
//! proposed. Each node with a replica that does not lead starts to
//! compile the new version as soon as it sees it recorded.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use oleaph_consensus::{Duty, Replicated as _};
use oleaph_meta::{Day, Enrolled, Installing, Registry, SpaceName, module};
use oleaph_net::{Replica, Store};
use oleaph_shard::ShardId;
use oleaph_storage::{
    Allowance, AppName, Command, Curb, Destinations, Digest, Editions, Grants, Install, Outcome,
    Readiness, Searchable, Unadmitted, Writers,
};

use crate::space::KEPT_EVERY;

/// The meta shard recorded nothing to install in a space.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unrecorded {
    /// Its committee trusts no meta shard's record.
    #[error("{0}'s apps are its controllers' to install, with `oleaph apps`")]
    Chartered(SpaceName),
    /// There is no space of this name.
    #[error("there is no space {0}")]
    Unknown(SpaceName),
    /// The space lets no app be so.
    #[error("{0} takes no such app: {1}")]
    Unadmitted(SpaceName, Unadmitted),
    /// The app is not installed, or the space keeps no such version of
    /// it.
    #[error("{0} has no such app, or keeps no such version of it: `versions` tells those it keeps")]
    Unkept(SpaceName),
    /// Whoever asked is no controller of the space.
    #[error("this client is no controller of {0}: its operator names them with `controllers`")]
    Uncontrolled(SpaceName),
    /// That guards the machines the space is on.
    #[error("only {0}'s operator says that, at the console")]
    Reserved(SpaceName),
    /// A committee keeps the space, and takes versions of its apps from its
    /// controllers alone.
    #[error("{0} is kept by a committee, and has no publishers")]
    Unpublished(SpaceName),
    /// The number drawn for a publisher is another's.
    #[error("the number drawn is another publisher's: try again")]
    Taken,
    /// Something else came of it.
    #[error("unexpected {0}")]
    Unexpected(String),
}

/// What the meta shard did with what the space `name` was to install,
/// as whoever asked is told.
///
/// # Errors
///
/// When it recorded nothing, as [`Unrecorded`] says.
pub fn told(name: &SpaceName, installing: Installing) -> Result<String, Unrecorded> {
    let name = name.clone();
    match installing {
        Installing::Installed(_) => Ok(format!(
            "ok: {name}'s shards install it within {}s",
            KEPT_EVERY.as_secs()
        )),
        Installing::Uninstalled(_) => Err(Unrecorded::Chartered(name)),
        Installing::Unknown(unknown) => Err(Unrecorded::Unknown(unknown)),
        Installing::Unadmitted(_, unadmitted) => Err(Unrecorded::Unadmitted(name, unadmitted)),
        Installing::Unkept(_) => Err(Unrecorded::Unkept(name)),
        Installing::Uncontrolled(_) => Err(Unrecorded::Uncontrolled(name)),
        Installing::Reserved(_) => Err(Unrecorded::Reserved(name)),
        other @ (Installing::Lacking(_) | _) => Err(Unrecorded::Unexpected(format!("{other:?}"))),
    }
}

/// The publishers of the space `name` as whoever asked is told, a line each:
/// the number, the app and the publisher.
///
/// # Errors
///
/// When the meta shard changed and told nothing, as [`Unrecorded`] says.
pub fn enlisted(name: &SpaceName, enrolled: Enrolled) -> Result<String, Unrecorded> {
    let name = name.clone();
    match enrolled {
        Enrolled::Enrolled(_, publishers) => {
            let lines = publishers.to_string();
            Ok(match lines.trim_end() {
                "" => format!("ok: {name} has no publishers"),
                lines => lines.to_owned(),
            })
        }
        Enrolled::Taken(_) => Err(Unrecorded::Taken),
        Enrolled::Uncontrolled(_) => Err(Unrecorded::Uncontrolled(name)),
        Enrolled::Unrecorded(_) => Err(Unrecorded::Unpublished(name)),
        Enrolled::Unknown(unknown) => Err(Unrecorded::Unknown(unknown)),
        other => Err(Unrecorded::Unexpected(format!("{other:?}"))),
    }
}

/// Proposes what makes the apps, the writers and the fuel of each shard
/// this node leads those its space's records say.
///
/// How many changes applied; `None` when this node holds no replica of
/// the meta shard, or its records do not read.
pub async fn install(store: &Store) -> Option<usize> {
    let meta = store.inbox().replica(ShardId::META)?;
    let registry = meta.read_local(|state| Registry::read(state.kv())).ok()?;
    // Whether each version recorded is ready to run here.
    let ready = |digest| {
        // The body is read once: a round while it is prepared needs none.
        let readiness = oleaph_storage::readiness(digest).or_else(|| {
            let kept = meta.read_local(|state| module(state.kv(), digest));
            let body = kept.ok().flatten()?.body()?;
            Some(oleaph_storage::prepare(digest, Arc::from(body)))
        });
        readiness == Some(Readiness::Ready)
    };
    let mut applied = 0_usize;
    for replica in store
        .replicas()
        .into_iter()
        .filter(|replica| installs(replica))
    {
        if replica.duty() == Duty::Mine {
            applied = applied.saturating_add(install_on(&replica, &registry, ready).await);
        } else {
            // What its leader would propose, read only to prepare the
            // versions here too.
            drop(wanted(&replica, &registry, ready));
        }
    }
    Some(applied)
}

/// Whether `replica` is of a shard that installs apps: any shard but the
/// meta shard, once it started.
fn installs(replica: &Replica) -> bool {
    replica.shard_id() != ShardId::META && replica.is_initialized()
}

/// Proposes on `replica`, which this node leads, what makes its shard
/// as `registry` records its space: how many changes applied.
async fn install_on(
    replica: &Replica,
    registry: &Registry,
    ready: impl Fn(Digest) -> bool,
) -> usize {
    let mut applied = 0_usize;
    for change in wanted(replica, registry, ready) {
        if let Ok(Outcome::Committed(_)) = replica.propose(Command::Install(change)).await {
            applied = applied.saturating_add(1);
        }
    }
    applied
}

/// What makes the shard of `replica` as `registry` records its
/// space, with the versions that are `ready`.
fn wanted(replica: &Replica, registry: &Registry, ready: impl Fn(Digest) -> bool) -> Vec<Install> {
    let (space, installed) = replica.read_local(|state| {
        let kv = state.kv();
        let installed = Shape {
            apps: kv
                .apps()
                .map(|(app, editions)| (app.clone(), editions.clone()))
                .collect(),
            writers: kv.writers(),
            allowance: kv.allowance(),
            destinations: kv.destinations().clone(),
            searchable: kv.searchable(),
            grants: kv
                .grants()
                .map(|(app, grants)| (app.clone(), grants.clone()))
                .collect(),
            curbs: kv.curbs().map(|(app, curb)| (app.clone(), curb)).collect(),
        };
        (state.shard().space(), installed)
    });
    let recorded = Shape {
        apps: registry
            .apps(space)
            .map(|(app, editions)| (app.clone(), editions.clone()))
            .collect(),
        writers: registry.writers(space),
        allowance: registry.allowance(space),
        destinations: registry.destinations(space),
        searchable: registry.searchable(space),
        grants: registry
            .grants(space)
            .map(|(app, grants)| (app.clone(), grants.clone()))
            .collect(),
        curbs: registry
            .curbs(space, Day::today())
            .map(|(app, curb)| (app.clone(), curb))
            .collect(),
    };
    changes(recorded, &installed, ready)
}

/// What a shard has installed, or what its space's records say it
/// should.
#[derive(Debug, Clone, Default)]
struct Shape {
    /// The apps, each with the versions of it kept.
    apps: BTreeMap<AppName, Editions>,
    /// Who may write the shard.
    writers: Writers,
    /// What a call may use.
    allowance: Allowance,
    /// Where its apps may call out to.
    destinations: Destinations,
    /// Whether its replicas index its values for search.
    searchable: Searchable,
    /// What each app granted any keys outside its area may reach.
    grants: BTreeMap<AppName, Grants>,
    /// What curbs each app that spent more than its limits let it.
    curbs: BTreeMap<AppName, Curb>,
}

/// What makes a shard that is as `installed` says as `recorded` says,
/// with each version that is `ready`: an app whose version to run is not is
/// left for a later round.
fn changes(recorded: Shape, installed: &Shape, ready: impl Fn(Digest) -> bool) -> Vec<Install> {
    let mut changes: Vec<Install> = recorded
        .apps
        .iter()
        .filter(|(app, editions)| {
            if installed.apps.get(*app) == Some(*editions) {
                return false;
            }
            // One only tried may be no app at all, and holds nothing up: it
            // begins to be made ready.
            let _tried = editions
                .tried()
                .first()
                .is_some_and(|digest| ready(*digest));
            ready(editions.live())
        })
        .map(|(app, editions)| Install::Versions {
            app: app.clone(),
            editions: editions.clone(),
        })
        .collect();
    changes.extend(
        installed
            .apps
            .keys()
            .filter(|app| !recorded.apps.contains_key(*app))
            .map(|app| Install::Removal(app.clone())),
    );
    if recorded.writers != installed.writers {
        changes.push(Install::Writers(recorded.writers));
    }
    let (may, might) = (recorded.allowance, installed.allowance);
    if may.fuel() != might.fuel() {
        changes.push(Install::Fuel(may.fuel()));
    }
    if may.read_fuel() != might.read_fuel() {
        changes.push(Install::ReadFuel(may.read_fuel()));
    }
    if may.heap() != might.heap() {
        changes.push(Install::Heap(may.heap()));
    }
    if may.bodies() != might.bodies() {
        changes.push(Install::Bodies(may.bodies()));
    }
    if recorded.destinations != installed.destinations {
        changes.push(Install::Destinations(recorded.destinations));
    }
    if recorded.searchable != installed.searchable {
        changes.push(Install::Searchable(recorded.searchable));
    }
    let apps: BTreeSet<&AppName> = recorded
        .grants
        .keys()
        .chain(installed.grants.keys())
        .collect();
    changes.extend(apps.into_iter().filter_map(|app| {
        let grants = recorded.grants.get(app);
        (grants != installed.grants.get(app)).then(|| Install::Grants {
            app: app.clone(),
            grants: grants.cloned().unwrap_or_default(),
        })
    }));
    let curbed: BTreeSet<&AppName> = recorded
        .curbs
        .keys()
        .chain(installed.curbs.keys())
        .collect();
    changes.extend(curbed.into_iter().filter_map(|app| {
        let curb = recorded.curbs.get(app).copied().unwrap_or_default();
        (curb != installed.curbs.get(app).copied().unwrap_or_default()).then(|| Install::Curb {
            app: app.clone(),
            curb,
        })
    }));
    changes
}

pub(crate) mod asked;
#[cfg(test)]
mod tests;
