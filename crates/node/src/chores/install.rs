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
//! compiled is named as left alone.
//!
//! An app installed for the first time takes no call before the shard that
//! holds its first key set it up, by an [`Install::Setup`] of its own. The
//! leader of that shard tells the meta shard what came of it, which has the
//! others let the app take calls, or takes the app out of its records.
//!
//! What an app keeps is rewritten, as `rewriting` says, when a version of it
//! changes the format.
//!
//! Each node with a replica that does not lead starts to
//! compile the new version as soon as it sees it recorded.

pub mod discard;

use std::collections::{BTreeMap, BTreeSet};
use std::ops::ControlFlow;
use std::sync::Arc;
use std::time::SystemTime;

use oleaph_changes::{Change, Entry, History};
use oleaph_consensus::{Duty, Replicated as _};
use oleaph_meta::{
    Came, Day, Enrolled, Installing, Leaving, Meta, Misfit, Publishers, Registry, SpaceName,
    Started, module,
};
use oleaph_net::{Inbox, Quic, Replica};
use oleaph_raft::Deadline;
use oleaph_shard::{ShardId, ShardStateOn, SpaceId};
use oleaph_storage::{
    Abort, Allowance, AppName, Command, Config, Curb, Destinations, Digest, Editions, Grants,
    Install, Lineup, Listed, Medium, Outcome, Pauses, Pausing, Readiness, Recording, Revision,
    Searchable, Start, Unadmitted, Writers,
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
    /// A cft space's leaders answer reads.
    #[error(
        "the leader of each shard of {0} answers reads alone already: only a bft space takes `reads`"
    )]
    Led(SpaceName),
    /// The signatures of CI services make no version live there, or whoever
    /// asked is no controller.
    #[error(
        "{0} did not take it: this client is no controller there, or the charter lacks \
         `callers classical`. A quantum computer could forge what a CI service signs, so its jobs \
         only put candidates without that"
    )]
    Forgeable(SpaceName),
    /// The space shares its shard, whose spaces have no such publisher.
    #[error("{0} did not take it: {1}")]
    Crowded(SpaceName, String),
    /// The app of that name stands in for another one for a pull request.
    #[error(
        "{0} had an app of that name for a pull request, or has: it is free for another two \
         days after that one was closed"
    )]
    Lent(SpaceName),
    /// The version does not read all of the data that the app has.
    #[error("{0}: `migrations` tells which there are")]
    Misfit(#[from] Misfit),
    /// A committee keeps the space, and takes versions of its apps from its
    /// controllers alone.
    #[error("{0} is kept by a committee, and has no publishers")]
    Unpublished(SpaceName),
    /// The replicas of the space's shards believe whoever joined the cluster
    /// about who calls, so it has no use for a list.
    #[error(
        "{0} is a crash fault tolerant space: only a byzantine fault tolerant one lets daemons in by their principals"
    )]
    Unguarded(SpaceName),
    /// The meta shard keeps no history of the space's apps.
    #[error(
        "no history is kept here of {0}'s apps: a committee keeps it, which `oleaph apps` asks, or there is no such space"
    )]
    Untold(SpaceName),
    /// The app runs one version for everybody.
    #[error("no version of {1} is on its way in {0}")]
    Still(SpaceName, AppName),
    /// Another came first, or the version that was on its way is there.
    #[error("{0} has moved on meanwhile: ask again")]
    Moved(AppName),
    /// The number drawn for a publisher is another's.
    #[error("the number drawn is another publisher's: try again")]
    Taken,
    /// Something else came of it.
    #[error("unexpected {0}")]
    Unexpected(String),
}

/// `install`, if the meta shard records such a thing of the space `name`.
///
/// # Errors
///
/// When it is one for the committee of a space alone.
pub fn recordable(name: &SpaceName, install: Install) -> Result<Install, Unrecorded> {
    if matches!(install, Install::Daemons(_)) {
        return Err(Unrecorded::Unguarded(name.clone()));
    }
    Ok(install)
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
        Installing::Led(_) => Err(Unrecorded::Led(name)),
        Installing::Misfit(_, misfit) => Err(Unrecorded::Misfit(misfit)),
        Installing::Returning(_, format) => Ok(format!(
            "ok: {name}'s shards rewrite its data in format {format} first, which that version \
             reads: `migrations` tells how far they are"
        )),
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

/// The changes of the versions of `app` as whoever asked is told.
///
/// There is a line for each, the newest first: when, `live`, `tried`,
/// `switched` or what was paused, the version, who did it, and for a job where
/// the version came from.
#[must_use]
pub fn recounted(app: &AppName, history: &History) -> String {
    let line = |entry: &Entry| {
        let at = Deadline::from_millis(entry.at().saturating_mul(1000));
        let change = if let Change::Pausing(pausing) = entry.change() {
            pausing_told(pausing)
        } else {
            entry.change().to_string()
        };
        let (version, by) = (entry.version(), entry.by());
        format!("{} {change} {version} {by}", second(at))
    };
    let lines: Vec<String> = history.iter().map(line).collect();
    if lines.is_empty() {
        format!("ok: {app} has no history")
    } else {
        lines.join("\n")
    }
}

/// The second that `at` is in, such as `2027-01-15T08:00:00Z`.
fn second(at: Deadline) -> String {
    let at = Moment::at(at).to_string();
    let whole = at.split_once('.').map_or(&*at, |(whole, _part)| whole);
    format!("{whole}Z")
}

/// How what nobody may ask an app changed, in the words of a history.
fn pausing_told(pausing: &Pausing) -> String {
    match pausing {
        Pausing::Also(pause) => {
            format!("paused {} until {}", pause.asked(), second(pause.until()))
        }
        Pausing::Lift(asked) => format!("unpaused {asked}"),
        Pausing::Only(_) | _ => "unpaused".to_owned(),
    }
}

/// What nobody may ask `app` for at `now`, by its `pauses`: a line each, with
/// when it may be asked again.
pub(crate) fn paused(app: &AppName, pauses: &Pauses, now: Deadline) -> String {
    let each = pauses.at(now);
    let lines: Vec<_> = each
        .map(|(asked, until)| format!("{asked} until {}", second(until)))
        .collect();
    if lines.is_empty() {
        format!("ok: {app} is not paused")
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
            let (made, failed) = apply(&replica, changes).await;
            applied = applied.saturating_add(made);
            for started in failed.into_iter().chain(set_up(&replica, &registry)) {
                // The next round says it again if the meta shard did not hear.
                let _reported = Meta::new(&meta, ask).started(started).await;
            }
        } else {
            // What its leader would propose, read only to prepare the
            // versions here too.
            drop(wanted(&replica, &registry, ready));
        }
    }
    for looked in rewriting::rewrite(inbox, &registry).await {
        // So it does this, which the meta shard may have forgotten since.
        let _reported = Meta::new(&meta, ask).looked(looked).await;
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

/// Proposes `changes` on `replica`, which this node leads: how many applied,
/// and which apps' setups failed.
async fn apply(replica: &Replica, changes: Vec<Install>) -> (usize, Vec<Started>) {
    let space = replica.read_local(|state| state.shard().space());
    let mut applied = 0_usize;
    let mut failed = Vec::new();
    for change in changes {
        let mut steps = Steps::default();
        loop {
            let proposed = replica.propose(Command::Install(change.clone())).await;
            if let Ok(outcome) = &proposed {
                failed.extend(failure(space, &change, outcome));
            }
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
    (applied, failed)
}

/// That the setup of the app that `change` has `space` start failed, if that
/// is what its `outcome` says.
fn failure(space: SpaceId, change: &Install, outcome: &Outcome) -> Option<Started> {
    let Install::Setup { app, editions, .. } = change else {
        return None;
    };
    let (Start::Starting(number), Outcome::Aborted(Abort::Unstarted(reason))) =
        (editions.start(), outcome)
    else {
        return None;
    };
    let reason = String::from_utf8_lossy(reason).into_owned();
    Some(Started::new(
        (space, app.clone()),
        number,
        Came::Failed(reason),
    ))
}

/// The apps that `registry` records as starting and that the shard of
/// `replica` set up.
fn set_up(replica: &Replica, registry: &Registry) -> Vec<Started> {
    let (space, installed) = replica.read_local(|state| {
        let space = state.shard().space();
        (space, Shape::installed(state, registry.apps(space)))
    });
    installed.set_up(space, registry.apps(space))
}

/// What makes the shard of `replica` as `registry` records its
/// space, with the versions that are `ready`.
fn wanted(replica: &Replica, registry: &Registry, ready: impl Fn(Digest) -> bool) -> Vec<Install> {
    let (space, installed) = replica.read_local(|state| {
        let space = state.shard().space();
        (space, Shape::installed(state, registry.apps(space)))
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
        recording: registry.recording(space),
        grants: registry
            .grants(space)
            .map(|(app, grants)| (app.clone(), grants.clone()))
            .collect(),
        curbs: registry
            .curbs(space, Day::today())
            .map(|(app, curb)| (app.clone(), curb))
            .collect(),
        pauses: registry
            .pauses(space)
            .map(|(app, pauses)| (app.clone(), pauses.clone()))
            .collect(),
        configs: registry
            .configs(space)
            .map(|(app, config)| (app.clone(), config.clone()))
            .collect(),
        leaving,
        marks: BTreeMap::new(),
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
    /// Whether its replicas keep what each write changed.
    recording: Recording,
    /// What each app granted any keys outside its area may reach.
    grants: BTreeMap<AppName, Grants>,
    /// What curbs each app that spent more than its limits let it.
    curbs: BTreeMap<AppName, Curb>,
    /// What nobody may ask each app for a while, of those with any such.
    pauses: BTreeMap<AppName, Pauses>,
    /// What the setup of each app told anything is told.
    configs: BTreeMap<AppName, Config>,
    /// The apps that stood in for others, and are none of those above.
    leaving: BTreeMap<AppName, Leaving>,
    /// The recorded apps whose first key is on the shard: it sets them up.
    marks: BTreeMap<AppName, Mark>,
}

/// Whether a shard that holds an app's first key set the app up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    /// It did, or the one that it has the key from.
    Set,
    /// It is to.
    Unset,
}

impl Shape {
    /// What the shard of `state` has installed, whose space has `recorded`.
    fn installed<'a>(
        state: &ShardStateOn<impl Medium>,
        recorded: impl Iterator<Item = (&'a AppName, &'a Editions)>,
    ) -> Self {
        let kv = state.kv();
        let marks = recorded.filter_map(|(app, _)| {
            let key = oleaph_storage::group::setup_of(app.as_str());
            if !state.shard().keys().contains(&key) {
                return None;
            }
            // One that does not read is seen the next time.
            let is_set = kv.latest().get(&key).ok()?.is_some();
            let mark = if is_set { Mark::Set } else { Mark::Unset };
            Some((app.clone(), mark))
        });
        Self {
            revision: kv.revision(),
            apps: kv
                .apps()
                .map(|(app, editions)| (app.clone(), editions.clone()))
                .collect(),
            writers: kv.writers(),
            allowance: kv.allowance(),
            destinations: kv.destinations().clone(),
            searchable: kv.searchable(),
            recording: kv.recording(),
            grants: kv
                .grants()
                .map(|(app, grants)| (app.clone(), grants.clone()))
                .collect(),
            curbs: kv.curbs().map(|(app, curb)| (app.clone(), curb)).collect(),
            pauses: kv
                .pauses()
                .map(|(app, pauses)| (app.clone(), pauses.clone()))
                .collect(),
            configs: kv
                .configs()
                .map(|(app, config)| (app.clone(), config.clone()))
                .collect(),
            leaving: BTreeMap::new(),
            marks: marks.collect(),
        }
    }

    /// Whether the shard set `app` up at the versions `recorded`, which the
    /// meta shard has yet to hear.
    fn runs(&self, app: &AppName, recorded: &Editions) -> bool {
        self.marks.get(app) == Some(&Mark::Set)
            && self.apps.get(app) == Some(&recorded.clone().at(Start::Running))
    }

    /// Those of `recorded`, the apps of `space`, that the meta shard has as
    /// starting and that the shard set up.
    fn set_up<'a>(
        &self,
        space: SpaceId,
        recorded: impl Iterator<Item = (&'a AppName, &'a Editions)>,
    ) -> Vec<Started> {
        let starting = recorded.filter_map(|(app, editions)| match editions.start() {
            Start::Starting(number) if self.runs(app, editions) => {
                Some(Started::new((space, app.clone()), number, Came::Up))
            }
            Start::Starting(_) | Start::Running => None,
        });
        starting.collect()
    }

    /// Whether `app`, whose versions `recorded` says, is to be set up before
    /// it takes a call, and the shard is the one that does it.
    fn sets_up(&self, app: &AppName, recorded: &Editions) -> bool {
        recorded.start() != Start::Running && self.marks.contains_key(app)
    }
}

/// Whether each version that `editions` say an app is to run is `ready`, be it
/// for some people only.
///
/// One only tried may be no app at all, and holds nothing up: it begins to be
/// made ready. So does each of the others, whether the first is ready or not.
fn is_ready(editions: &Editions, ready: impl Fn(Digest) -> bool) -> bool {
    let _tried = editions
        .tried()
        .first()
        .is_some_and(|digest| ready(*digest));
    let lacking = editions.running().filter(|digest| !ready(*digest));
    lacking.count() == 0
}

/// The apps that `recorded` says, for a shard that has those `installed`,
/// with each version that is `ready`: an app of which a version to run is
/// not is left alone, for a later round, and so is one that the shard is to set up or
/// that goes with what it kept, by a change of its own. `None` when that would
/// change nothing.
fn lineup(recorded: &Shape, installed: &Shape, ready: impl Fn(Digest) -> bool) -> Option<Lineup> {
    let listed = |app: &AppName, editions: &Editions| {
        if installed.sets_up(app, editions) {
            return if installed.runs(app, editions) {
                Listed::Recorded(editions.clone().at(Start::Running))
            } else {
                Listed::Awaited
            };
        }
        if installed.apps.get(app) == Some(editions) || is_ready(editions, &ready) {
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

/// What gives a shard that has the apps `installed` those that `recorded`
/// says, with each version that is `ready`: first all but those that it is to
/// set up, then each of these.
fn versions(recorded: &Shape, installed: &Shape, ready: impl Fn(Digest) -> bool) -> Vec<Install> {
    // This node's replica of the meta shard may be behind what the shard took.
    if recorded.revision < installed.revision {
        return Vec::new();
    }
    let setups = recorded.apps.iter().filter(|(app, editions)| {
        installed.sets_up(app, editions)
            && !installed.runs(app, editions)
            && is_ready(editions, &ready)
    });
    let setups = setups.map(|(app, editions)| Install::Setup {
        revision: recorded.revision,
        app: app.clone(),
        editions: editions.clone(),
    });
    lineup(recorded, installed, &ready)
        .map(Install::Versions)
        .into_iter()
        .chain(setups)
        .collect()
}

/// What makes a shard that is as `installed` says as `recorded` says,
/// with each version that is `ready`.
fn changes(recorded: Shape, installed: &Shape, ready: impl Fn(Digest) -> bool) -> Vec<Install> {
    // An attack goes on while it waits for the rest.
    let mut changes: Vec<Install> = differing(&recorded.pauses, &installed.pauses)
        .map(|(app, pauses)| {
            let pausing = Pausing::Only(pauses);
            Install::Pause { app, pausing }
        })
        .collect();
    // A setup is told the one, and reaches what the other opens to it.
    let told = differing(&recorded.configs, &installed.configs);
    changes.extend(told.map(|(app, config)| Install::Config { app, config }));
    let granted = differing(&recorded.grants, &installed.grants);
    changes.extend(granted.map(|(app, grants)| Install::Grants { app, grants }));
    changes.extend(versions(&recorded, installed, ready));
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
    if recorded.recording != installed.recording {
        changes.push(Install::Recording(recorded.recording));
    }
    let curbed = differing(&recorded.curbs, &installed.curbs);
    changes.extend(curbed.map(|(app, curb)| Install::Curb { app, curb }));
    changes
}

/// What each app has by `recorded` and not by `installed`, in app name order:
/// one that is in neither, or in one alone, has the default there.
fn differing<'a, V: Clone + Default + PartialEq>(
    recorded: &'a BTreeMap<AppName, V>,
    installed: &'a BTreeMap<AppName, V>,
) -> impl Iterator<Item = (AppName, V)> + 'a {
    let apps: BTreeSet<&AppName> = recorded.keys().chain(installed.keys()).collect();
    apps.into_iter().filter_map(|app| {
        let value = recorded.get(app).cloned().unwrap_or_default();
        let had = installed.get(app).cloned().unwrap_or_default();
        (value != had).then(|| (app.clone(), value))
    })
}

pub(crate) mod asked;
pub mod finding;
pub mod makers;
pub(crate) mod rewriting;
pub mod shadow;
#[cfg(test)]
mod tests;
pub(crate) mod versions;
pub mod widening;
