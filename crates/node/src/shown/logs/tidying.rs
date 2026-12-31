//! Removes the logs of apps that are gone, and tells the operator what kept a
//! log from being written.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use std::time::Duration;

use oleaph_bft::{Residence, Tenancy};
use oleaph_consensus::Replicated as _;
use oleaph_logs::{Logs, Owner, Place};
use oleaph_net::{Inbox, Replicas};
use oleaph_shard::Shard;
use oleaph_storage::{AppName, FieldedState, KvStateOn};
use tokio::task::JoinSet;

use super::{tenant_in, whose};
use crate::chores::balance::fare::{SCARCE, lacks};
use crate::complaints::complain;

/// How often it is seen to.
const EVERY: Duration = Duration::from_secs(600);
/// How often it is noted whose the areas are that have logs since: sooner than
/// a space moves on that just came.
const NOTED: Duration = Duration::from_secs(5);
/// How often the disk is looked at.
const ROOM: Duration = Duration::from_secs(10);

/// What logs in each place, by the replicas of its shards here: a space with
/// none here is not among them, nor one that shares a shard and left it.
type Installed = BTreeMap<Place, BTreeSet<Owner>>;

/// Sees to `logs`, those of the node that holds the replicas that `inbox`
/// reaches, and `committees`, until they close or what this gives is dropped.
#[must_use]
pub(crate) fn tidy(logs: &Arc<Logs>, inbox: Inbox, committees: Replicas) -> JoinSet<()> {
    let (logs, mut task) = (Arc::downgrade(logs), JoinSet::new());
    let _started = task.spawn(async move {
        let mut rounds = tokio::time::interval(EVERY);
        let mut notes = tokio::time::interval(NOTED);
        let mut absent = BTreeSet::new();
        loop {
            let _now = tokio::select! {
                now = rounds.tick() => now,
                _now = notes.tick() => {
                    if note(&logs, &committees).await.is_none() {
                        return;
                    }
                    continue;
                }
            };
            let Some(owners) = logs.upgrade().map(|logs| logs.owners()) else {
                return;
            };
            // One that is not listed is looked for on the next round.
            let owners = owners.unwrap_or_default();
            let places = owners.iter().filter_map(Owner::place).cloned().collect();
            let installed = installed(&inbox, (&committees, places)).await;
            let Some(logs) = logs.upgrade() else { return };
            // What a round leaves undone the next does.
            let done = round(&logs, &installed, &mut absent);
            let undone = done.err().map(|error| error.to_string());
            let trouble = logs.trouble();
            drop(logs);
            for why in undone.into_iter().chain(trouble) {
                drop(complain(&format!("the logs: {why}")).await);
            }
        }
    });
    task
}

/// Has `logs` keep whose the areas are that have some and do not say, as
/// `committees` know. `None` once they are closed.
async fn note(logs: &Weak<Logs>, committees: &Replicas) -> Option<()> {
    for place in unsaid(&*logs.upgrade()?) {
        if let Some(tenancy) = whose(committees, &place).await {
            let mut writers = Vec::new();
            let known = Tenancy::new(tenancy.writers()).encode(&mut writers);
            // What is not written now is on the next round.
            let _next = known.and_then(|()| {
                let logs = logs.upgrade();
                logs.map_or(Ok(()), |logs| logs.own(&place, &writers))
            });
        }
    }
    Some(())
}

/// The areas that `logs` has some of and does not say whose they are.
fn unsaid(logs: &Logs) -> BTreeSet<Place> {
    // One that is not listed is looked for on the next round.
    let owners = logs.owners().unwrap_or_default();
    let places = owners.iter().filter_map(Owner::place);
    let areas = places.filter(|place| matches!(place, Place::Area { .. }));
    let unsaid = areas.filter(|place| matches!(logs.whose(place), Ok(None)));
    unsaid.cloned().collect()
}

/// Removes the oldest of `logs` whenever the disk that `dir` is on is about to
/// be full, until they close or what this gives is dropped.
#[must_use]
pub(crate) fn make_room(logs: &Arc<Logs>, dir: PathBuf) -> JoinSet<()> {
    let (logs, mut task) = (Arc::downgrade(logs), JoinSet::new());
    let _started = task.spawn(async move {
        let mut rounds = tokio::time::interval(ROOM);
        rounds.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let _now = rounds.tick().await;
            let lacking = lacks(&dir, SCARCE);
            let Some(logs) = logs.upgrade() else { return };
            let shed = tokio::task::spawn_blocking(move || logs.shed(lacking));
            let what = match shed.await {
                Ok(Ok(0)) | Err(_) => continue,
                Ok(Ok(bytes)) => format!("{bytes} bytes were removed: the disk is nearly full"),
                Ok(Err(why)) => why.to_string(),
            };
            drop(complain(&format!("the logs: {what}")).await);
        }
    });
    task
}

/// Removes the logs of the apps that are not `installed` and were `absent`
/// the round before already: a replica that is behind the others may not know
/// of an app yet. Those that are absent now are the next round's.
fn round(logs: &Logs, installed: &Installed, absent: &mut BTreeSet<Owner>) -> io::Result<()> {
    let gone = logs.owners()?.into_iter().filter(|owner| {
        let apps = owner.place().and_then(|place| installed.get(place));
        apps.is_some_and(|apps| !apps.contains(owner))
    });
    let gone: BTreeSet<Owner> = gone.collect();
    let (long, lately): (BTreeSet<_>, _) = gone.into_iter().partition(|app| absent.contains(app));
    *absent = lately;
    long.into_iter().try_for_each(|owner| logs.forget(owner))
}

/// The apps that the replicas of the node run: in the shards they hold, and of
/// those that spaces share, in `places` alone.
async fn installed(inbox: &Inbox, (committees, places): (&Replicas, BTreeSet<Place>)) -> Installed {
    let mut installed = Installed::new();
    for replica in inbox.replicas() {
        if replica.is_initialized() {
            let own = replica.read_local(|state| own(state.shard(), state.kv()));
            merge(&mut installed, own);
        }
    }
    for replica in committees.all().into_values() {
        let places = places.clone();
        let read = replica.read(move |state| known(state.shard(), state.kv(), &places));
        // A replica that stopped tells nothing.
        merge(&mut installed, read.await.unwrap_or_default());
    }
    installed
}

/// The apps that a replica of `shard` of a committee knows of, whose keys are
/// `kv`: its own, and those in the `places` that are of the shard.
fn known(shard: &Shard, kv: &FieldedState, places: &BTreeSet<Place>) -> Installed {
    let on = shard.id().get();
    let areas = places
        .iter()
        .filter(|place| matches!(place, Place::Area { shard: of, .. } if *of == on));
    let housed = areas.filter_map(|place| Some((place.clone(), housed(kv, place)?)));
    own(shard, kv).into_iter().chain(housed).collect()
}

/// Adds `more` to `installed`.
fn merge(installed: &mut Installed, more: Installed) {
    for (place, apps) in more {
        installed.entry(place).or_default().extend(apps);
    }
}

/// The apps of the space of `shard`, whose keys are `kv`.
fn own<M>(shard: &Shard, kv: &KvStateOn<M>) -> Installed {
    let place = Place::Space(shard.space().get().into());
    let apps = owners(&place, kv.apps().map(|(app, _)| app));
    Installed::from([(place, apps)])
}

/// The apps of the space whose place in the shard that holds `kv` is `place`,
/// if it is there.
fn housed(kv: &FieldedState, place: &Place) -> Option<BTreeSet<Owner>> {
    let apps = Residence::apps(kv, tenant_in(place)?).ok()??;
    Some(owners(place, apps.iter()))
}

/// Those that `apps` are in `place`, and the database, which every space has.
fn owners<'app>(place: &Place, apps: impl Iterator<Item = &'app AppName>) -> BTreeSet<Owner> {
    apps.filter_map(|app| Owner::new(place.clone(), app.as_str()))
        .chain([Owner::database(place.clone())])
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Arc;

    use oleaph_crypto::NodeSecret;
    use oleaph_logs::{Entry, Limits, Logs, Moment, Outcome, Owner, Place, Trigger, Work};
    use oleaph_net::{Endpoint, Replicas, Store};
    use oleaph_raft::{Member, NodeId, Settings};

    use oleaph_bft::{Tenancy, Tenant};
    use oleaph_shard::{Epoch, Shard, ShardId, SpaceId};
    use oleaph_storage::{Command, End, FieldedState, Install, Span, Version, WriteBatch};

    use super::{Installed, installed, known, make_room, round, tidy, unsaid};

    fn owner(space: u64, app: &str) -> Owner {
        Owner::new(Place::Space(space), app).unwrap()
    }

    #[test]
    fn the_logs_of_an_app_that_stays_away_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let logs = Logs::open(dir.path(), Limits::default()).unwrap();
        let all = [owner(1, "gone"), owner(1, "shop"), owner(2, "far")];
        for owner in &all {
            let work = Work::new([0; 32], Trigger::Http, "/");
            let failed = Outcome::Failed("why".to_owned());
            let now = Moment::from_millis(u64::MAX >> 16);
            let entry = Entry::new(now, work, failed, oleaph_logs::Lines::NONE);
            logs.of(owner.clone()).keep(entry);
        }
        for owner in &all {
            let found = logs.find(owner, &oleaph_logs::Query::last(1)).unwrap();
            assert_eq!(found.entries().len(), 1, "{owner:?}");
        }
        // No shard of the other space is here, whose apps nobody knows.
        let without = Installed::from([(Place::Space(1), BTreeSet::from([owner(1, "shop")]))]);
        let with = Installed::from([(Place::Space(1), all.iter().take(2).cloned().collect())]);
        let mut absent = BTreeSet::new();
        for installed in [&without, &with, &without] {
            round(&logs, installed, &mut absent).unwrap();
            assert_eq!(logs.owners().unwrap(), all, "not twice in a row");
        }
        round(&logs, &without, &mut absent).unwrap();
        assert_eq!(logs.owners().unwrap(), all[1..]);
        assert!(absent.is_empty());
    }

    #[test]
    fn whose_an_area_is_is_noted_once_it_has_logs() {
        let dir = tempfile::tempdir().unwrap();
        let logs = Logs::open(dir.path(), Limits::default()).unwrap();
        assert_eq!(unsaid(&logs), BTreeSet::new());
        let area = oleaph_storage::place_of(90, &Tenant::new(7).prefix());
        let shop = Owner::new(area.clone(), "shop").unwrap();
        for owner in [owner(1, "shop"), shop] {
            let work = Work::new([0; 32], Trigger::Http, "/");
            let failed = Outcome::Failed("why".to_owned());
            let now = Moment::from_millis(u64::MAX >> 16);
            let entry = Entry::new(now, work, failed, oleaph_logs::Lines::NONE);
            logs.of(owner).keep(entry);
        }
        assert_eq!(unsaid(&logs), BTreeSet::from([area.clone()]));
        logs.own(&area, b"ann").unwrap();
        assert_eq!(logs.whose(&area).unwrap().unwrap(), b"ann");
        assert_eq!(unsaid(&logs), BTreeSet::new());
    }

    /// The logs of a space that left are those of the shard it was on.
    #[test]
    fn a_shard_knows_the_apps_of_the_spaces_that_share_it() {
        let [here, gone] = [7, 8].map(Tenant::new);
        let mut kv = FieldedState::default();
        let mut apply = |command| {
            let version = Version::new(kv.version().get().strict_add(1));
            let _outcome = kv.apply(version, command);
        };
        for tenant in [here, gone] {
            let app = "shop".parse().unwrap();
            let install = Install::App {
                app,
                body: b"body".to_vec(),
            };
            apply(Command::Install(install).under(&tenant.prefix()).unwrap());
        }
        // One that has been here since it was opened.
        let mut record = [[1].as_slice(), &[0; 8]].concat();
        Tenancy::new([]).encode(&mut record).unwrap();
        apply(Command::Kv(WriteBatch::new().put(here.record(), record)));

        let span = Span::new("", End::Unbounded).unwrap();
        let shard = Shard::new(SpaceId::DEFAULT, ShardId::new(90), span, Epoch::ZERO);
        let place = |on, tenant: Tenant| oleaph_storage::place_of(on, &tenant.prefix());
        let places = [
            place(90, here),
            place(90, gone),
            place(91, here),
            Place::Space(5),
        ];
        let known = known(&shard, &kv, &places.clone().into());
        let own = Place::Space(SpaceId::DEFAULT.get().into());
        let [there, ..] = places;
        let shop = Owner::new(there.clone(), "shop").unwrap();
        let [database, theirs] = [&own, &there].map(|at| Owner::database(at.clone()));
        let expected = [
            (own, BTreeSet::from([database])),
            (there, BTreeSet::from([shop, theirs])),
        ];
        assert_eq!(known, Installed::from(expected));
    }

    #[tokio::test]
    async fn a_node_knows_of_the_apps_of_the_shards_it_holds_alone() {
        let member = Member::new(NodeId::new(1), NodeSecret::from_seed([1; 32]));
        let loopback = "127.0.0.1:0".parse().unwrap();
        let endpoint = Endpoint::bind(loopback, member.secret(), BTreeMap::new()).unwrap();
        let peer = member.peer(endpoint.local_addr().unwrap());
        let (dir, located) = (tempfile::tempdir().unwrap(), member.at(peer.addr()));
        let settings = Settings::default();
        let store = Store::open(located, dir.path(), settings, endpoint.transport()).unwrap();
        let committees = Replicas::default();
        let none = installed(&store.inbox(), (&committees, BTreeSet::new())).await;
        assert_eq!(none, Installed::new(), "no space is here");
        store.found([(NodeId::new(1), peer)]).unwrap();
        let known = installed(&store.inbox(), (&committees, BTreeSet::new())).await;
        let apps: Vec<_> = known.into_values().collect();
        let database = BTreeSet::from([Owner::database(Place::Space(0))]);
        assert_eq!(apps, [database], "the space of its first shard");

        let logs = Logs::open(dir.path().join("logs"), Limits::default()).unwrap();
        let logs = Arc::new(logs);
        let seeing = tidy(&logs, store.inbox(), committees);
        let shedding = make_room(&logs, dir.path().to_owned());
        assert_eq!([seeing, shedding].map(|tasks| tasks.len()), [1, 1]);
    }
}
