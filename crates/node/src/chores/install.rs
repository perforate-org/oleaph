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
//! proposed. The apps of a space go to its shards together, with how often
//! the records of them changed ([`Lineup`]), and one whose new version is not
//! compiled is named as left alone. Each node with a replica that does not lead starts to
//! compile the new version as soon as it sees it recorded.

pub mod discard;

use std::collections::{BTreeMap, BTreeSet};
use std::ops::ControlFlow;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use oleaph_consensus::{Duty, Replicated as _};
use oleaph_meta::{
    Day, Enrolled, Entry, History, Installing, Leaving, Meta, Publishers, Registry, SpaceName,
    module,
};
use oleaph_net::{Inbox, Quic, Replica};
use oleaph_raft::Deadline;
use oleaph_shard::ShardId;
use oleaph_storage::{
    Allowance, AppName, Command, Curb, Destinations, Digest, Edition, Editions, Grants, Install,
    Lineup, Listed, Outcome, Readiness, Revision, Searchable, Unadmitted, Writers,
};

use crate::args::archival::moment::Moment;
use crate::chores::KEPT_EVERY;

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
    /// The app of that name stands in for another one for a pull request.
    #[error(
        "{0} had an app of that name for a pull request, or has: it is free for another two \
         days after that one was closed"
    )]
    Lent(SpaceName),
    /// A committee keeps the space, and takes versions of its apps from its
    /// controllers alone.
    #[error("{0} is kept by a committee, and has no publishers")]
    Unpublished(SpaceName),
    /// The meta shard keeps no history of the space's apps.
    #[error("no history is kept of {0}'s apps: a committee keeps it, or there is no such space")]
    Untold(SpaceName),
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
        Installing::Lent(_) => Err(Unrecorded::Lent(name)),
        other @ (Installing::Lacking(_) | _) => Err(Unrecorded::Unexpected(format!("{other:?}"))),
    }
}

/// The publishers that the space `name` has, by what the meta shard did with
/// them.
///
/// # Errors
///
/// When the meta shard changed and told nothing, as [`Unrecorded`] says.
pub fn enlisted(name: &SpaceName, enrolled: Enrolled) -> Result<Publishers, Unrecorded> {
    let name = name.clone();
    match enrolled {
        Enrolled::Enrolled(_, publishers) => Ok(publishers),
        Enrolled::Taken(_) => Err(Unrecorded::Taken),
        Enrolled::Uncontrolled(_) => Err(Unrecorded::Uncontrolled(name)),
        Enrolled::Unrecorded(_) => Err(Unrecorded::Unpublished(name)),
        Enrolled::Unknown(unknown) => Err(Unrecorded::Unknown(unknown)),
        other => Err(Unrecorded::Unexpected(format!("{other:?}"))),
    }
}

/// `publishers` of the space `name` as whoever asked is told, a line each: the
/// number, the app and the publisher.
fn publishers_told(name: &SpaceName, publishers: &Publishers) -> String {
    match publishers.to_string().trim_end() {
        "" => format!("ok: {name} has no publishers"),
        lines => lines.to_owned(),
    }
}

/// `done`, which says that `install` was, with the version of the app it
/// brings or switches to, for whoever asked for it to know.
#[must_use]
pub fn naming(install: &Install, done: &str) -> String {
    let (app, digest) = if let Install::App { app, body } | Install::Trial { app, body } = install {
        (app, Digest::component(body))
    } else if let Install::Switch { app, digest } = install {
        (app, *digest)
    } else {
        return done.to_owned();
    };
    format!("{done}: version {} of {app}", Edition::of(digest))
}

/// The versions of an app that `kept` says are, a line each, the one it runs
/// first: `live`, `before` or `tried`, and the version.
#[must_use]
pub fn listed(kept: &Editions) -> String {
    let line = |stage: &str, digest: Digest| format!("{stage} {}", Edition::of(digest));
    std::iter::once(line("live", kept.live()))
        .chain(kept.before().iter().map(|digest| line("before", *digest)))
        .chain(kept.tried().iter().map(|digest| line("tried", *digest)))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The changes of the versions of `app` as whoever asked is told.
///
/// There is a line for each, the newest first: when, `live`, `tried` or
/// `switched`, the version, who did it, and for a job where the version came
/// from.
#[must_use]
pub fn recounted(app: &AppName, history: &History) -> String {
    let line = |entry: &Entry| {
        let at = Duration::from_secs(entry.at());
        let at = u64::try_from(at.as_nanos()).unwrap_or(u64::MAX);
        let at = Moment::at(Deadline::from_nanos(at)).to_string();
        // They are counted in whole seconds.
        let at = at.split_once('.').map_or(&*at, |(whole, _none)| whole);
        let (change, version, by) = (entry.change(), entry.version(), entry.by());
        format!("{at}Z {change} {version} {by}")
    };
    let lines: Vec<String> = history.iter().map(line).collect();
    if lines.is_empty() {
        format!("ok: {app} has no history")
    } else {
        lines.join("\n")
    }
}

/// Proposes what makes the apps, the writers and the fuel of each shard
/// this node leads those its space's records say.
///
/// How many changes applied; `None` when this node holds no replica of
/// the meta shard, or its records do not read. That replica may be behind,
/// and a later round sets right what it got wrong. What an app kept does not
/// come back, so before any is erased the meta shard's leader is asked, over
/// `ask`.
pub async fn install(inbox: &Inbox, ask: &Quic) -> Option<usize> {
    let meta = inbox.replica(ShardId::META)?;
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
    for replica in inbox
        .replicas()
        .into_iter()
        .filter(|replica| installs(replica))
    {
        if replica.duty() == Duty::Mine {
            let changes = wanted(&replica, &registry, ready);
            let latest = async {
                let newest = Meta::new(&meta, ask).registry().await.ok()?;
                Some(wanted(&replica, &newest, ready))
            };
            let changes = asserted(changes, latest).await;
            applied = applied.saturating_add(apply(&replica, changes).await);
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

/// The most commands of one round that erase what an app kept.
const ERASING: usize = 64;

/// Whether `change` erases what an app kept.
const fn erases(change: &Install) -> bool {
    matches!(change, Install::Erasure(_))
}

/// `changes`, if they erase nothing. Otherwise `latest`, which is what the
/// shard lacks by the records as the meta shard's leader has them; if it tells
/// none, those of `changes` that erase nothing.
async fn asserted(
    mut changes: Vec<Install>,
    latest: impl Future<Output = Option<Vec<Install>>>,
) -> Vec<Install> {
    if !changes.iter().any(erases) {
        return changes;
    }
    if let Some(latest) = latest.await {
        return latest;
    }
    changes.retain(|change| !erases(change));
    changes
}

/// What a command to change a shard came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// It did not apply.
    Refused,
    /// It applied, and some of what it erases is there yet.
    Partial,
    /// It applied, and nothing is left to do.
    Whole,
}

impl Step {
    /// What came of proposing `change`, by the answer and the names of the apps
    /// that are `installed` since: an app stays one until all it kept is
    /// erased, a part of it by each command.
    fn of<'a, E>(
        proposed: &Result<Outcome, E>,
        change: &Install,
        mut installed: impl Iterator<Item = &'a AppName>,
    ) -> Self {
        match (proposed, change) {
            (Ok(Outcome::Committed(_)), Install::Erasure(app))
                if installed.any(|name| name == app) =>
            {
                Self::Partial
            }
            (Ok(Outcome::Committed(_)), _) => Self::Whole,
            (Ok(_) | Err(_), _) => Self::Refused,
        }
    }
}

/// How many commands to make one change have applied.
#[derive(Debug, Default)]
struct Steps(usize);

impl Steps {
    /// Counts `step`: another one follows while there is more to erase, up to
    /// [`ERASING`] of them.
    fn after(&mut self, step: Step) -> ControlFlow<()> {
        if step != Step::Refused {
            self.0 = self.0.saturating_add(1);
        }
        if step == Step::Partial && self.0 < ERASING {
            ControlFlow::Continue(())
        } else {
            ControlFlow::Break(())
        }
    }
}

/// Proposes `changes` on `replica`, which this node leads: how many applied.
async fn apply(replica: &Replica, changes: Vec<Install>) -> usize {
    let mut applied = 0_usize;
    for change in changes {
        let mut steps = Steps::default();
        loop {
            let proposed = replica.propose(Command::Install(change.clone())).await;
            let step = replica.read_local(|state| {
                let installed = state.kv().apps().map(|(app, _)| app);
                Step::of(&proposed, &change, installed)
            });
            if steps.after(step).is_break() {
                break;
            }
        }
        applied = applied.saturating_add(steps.0);
    }
    applied
}

/// What makes the shard of `replica` as `registry` records its
/// space, with the versions that are `ready`.
fn wanted(replica: &Replica, registry: &Registry, ready: impl Fn(Digest) -> bool) -> Vec<Install> {
    let (space, installed) = replica.read_local(|state| {
        let kv = state.kv();
        let installed = Shape {
            revision: kv.revision(),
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
            leaving: BTreeMap::new(),
        };
        (state.shard().space(), installed)
    });
    let leaving: BTreeMap<AppName, Leaving> = registry
        .leaving(space, SystemTime::now())
        .map(|(app, how)| (app.clone(), how))
        .collect();
    let recorded = Shape {
        revision: registry.revision(space),
        apps: registry
            .apps(space)
            .filter(|(app, _)| !leaving.contains_key(*app))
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
        leaving,
    };
    changes(recorded, &installed, ready)
}

/// What a shard has installed, or what its space's records say it
/// should.
#[derive(Debug, Clone, Default)]
struct Shape {
    /// How often the records of the apps had changed.
    revision: Revision,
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
    /// The apps that stood in for others, and are none of those above.
    leaving: BTreeMap<AppName, Leaving>,
}

/// The apps that `recorded` says, for a shard that has those `installed`,
/// with each version that is `ready`: an app whose version to run is not is
/// left alone, for a later round, and so is one that goes with what it kept,
/// by a change of its own. `None` when that would change nothing.
fn lineup(recorded: &Shape, installed: &Shape, ready: impl Fn(Digest) -> bool) -> Option<Lineup> {
    // This node's replica of the meta shard may be behind what the shard took.
    if recorded.revision < installed.revision {
        return None;
    }
    let listed = |app: &AppName, editions: &Editions| {
        if installed.apps.get(app) == Some(editions) {
            return Listed::Recorded(editions.clone());
        }
        // One only tried may be no app at all, and holds nothing up: it
        // begins to be made ready.
        let _tried = editions
            .tried()
            .first()
            .is_some_and(|digest| ready(*digest));
        if ready(editions.live()) {
            Listed::Recorded(editions.clone())
        } else {
            Listed::Awaited
        }
    };
    let leaving = recorded.leaving.keys();
    let leaving = leaving.filter(|app| installed.apps.contains_key(*app));
    let apps = recorded
        .apps
        .iter()
        .map(|(app, editions)| (app.clone(), listed(app, editions)))
        .chain(leaving.map(|app| (app.clone(), Listed::Awaited)));
    let lineup = Lineup::new(recorded.revision, apps.collect());
    lineup
        .alters(&installed.apps, installed.revision)
        .then_some(lineup)
}

/// What makes a shard that is as `installed` says as `recorded` says,
/// with each version that is `ready`.
fn changes(recorded: Shape, installed: &Shape, ready: impl Fn(Digest) -> bool) -> Vec<Install> {
    let mut changes: Vec<Install> = lineup(&recorded, installed, ready)
        .map(Install::Versions)
        .into_iter()
        .collect();
    changes.extend(
        installed
            .apps
            .keys()
            .filter_map(|app| Some((app, recorded.leaving.get(app)?)))
            .map(|(app, how)| {
                if *how == Leaving::Erased {
                    Install::Erasure(app.clone())
                } else {
                    Install::Removal(app.clone())
                }
            }),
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
