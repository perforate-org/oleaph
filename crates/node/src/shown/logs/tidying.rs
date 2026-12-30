//! Removes the logs of apps that are gone, and tells the operator what kept a
//! log from being written.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use oleaph_consensus::Replicated as _;
use oleaph_logs::{Logs, Owner};
use oleaph_net::{Inbox, Replicas};
use oleaph_shard::Shard;
use oleaph_storage::KvStateOn;
use tokio::task::JoinSet;

use crate::chores::balance::fare::{SCARCE, lacks};
use crate::complaints::complain;

/// How often it is seen to.
const EVERY: Duration = Duration::from_secs(600);
/// How often the disk is looked at.
const ROOM: Duration = Duration::from_secs(10);

/// What each space has that logs, by the replicas of its shards here: a space
/// with none here is not among them.
type Installed = BTreeMap<u64, BTreeSet<Owner>>;

/// Sees to `logs`, those of the node that holds the replicas that `inbox`
/// reaches, and `committees`, until they close or what this gives is dropped.
#[must_use]
pub(crate) fn tidy(logs: &Arc<Logs>, inbox: Inbox, committees: Replicas) -> JoinSet<()> {
    let (logs, mut task) = (Arc::downgrade(logs), JoinSet::new());
    let _started = task.spawn(async move {
        let mut rounds = tokio::time::interval(EVERY);
        let mut absent = BTreeSet::new();
        loop {
            let _now = rounds.tick().await;
            let installed = installed(&inbox, &committees).await;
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
            if lacking == 0 {
                continue;
            }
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
        let apps = owner.space().and_then(|space| installed.get(&space));
        apps.is_some_and(|apps| !apps.contains(owner))
    });
    let gone: BTreeSet<Owner> = gone.collect();
    let (long, lately): (BTreeSet<_>, _) = gone.into_iter().partition(|app| absent.contains(app));
    *absent = lately;
    long.into_iter().try_for_each(|owner| logs.forget(owner))
}

/// The apps that the replicas of the node run.
async fn installed(inbox: &Inbox, committees: &Replicas) -> Installed {
    let mut installed = Installed::new();
    for replica in inbox.replicas() {
        if replica.is_initialized() {
            replica.read_local(|state| add(&mut installed, state.shard(), state.kv()));
        }
    }
    for replica in committees.all().into_values() {
        let read = replica.read(|state| {
            let mut own = Installed::new();
            add(&mut own, state.shard(), state.kv());
            own
        });
        // A replica that stopped tells nothing.
        for (space, apps) in read.await.unwrap_or_default() {
            installed.entry(space).or_default().extend(apps);
        }
    }
    installed
}

/// Adds the apps of the shard `shard`, whose keys are `kv`, to `installed`, and
/// the database, which every space has.
fn add<M>(installed: &mut Installed, shard: &Shard, kv: &KvStateOn<M>) {
    let space = shard.space().get().into();
    let apps = kv.apps();
    let apps = apps.filter_map(|(app, _)| Owner::new(space, app.as_str()));
    let of_space = installed.entry(space).or_default();
    of_space.extend(apps);
    let _database = of_space.insert(Owner::database(space));
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Arc;

    use oleaph_crypto::NodeSecret;
    use oleaph_logs::{Entry, Limits, Logs, Moment, Outcome, Owner, Trigger, Work};
    use oleaph_net::{Endpoint, Replicas, Store};
    use oleaph_raft::{Member, NodeId, Settings};

    use super::{Installed, installed, make_room, round, tidy};

    fn owner(space: u64, app: &str) -> Owner {
        Owner::new(space, app).unwrap()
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
        let without = Installed::from([(1, BTreeSet::from([owner(1, "shop")]))]);
        let with = Installed::from([(1, all.iter().take(2).cloned().collect())]);
        let mut absent = BTreeSet::new();
        for installed in [&without, &with, &without] {
            round(&logs, installed, &mut absent).unwrap();
            assert_eq!(logs.owners().unwrap(), all, "not twice in a row");
        }
        round(&logs, &without, &mut absent).unwrap();
        assert_eq!(logs.owners().unwrap(), all[1..]);
        assert!(absent.is_empty());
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
        let none = installed(&store.inbox(), &committees).await;
        assert_eq!(none, Installed::new(), "no space is here");
        store.found([(NodeId::new(1), peer)]).unwrap();
        let known = installed(&store.inbox(), &committees).await;
        let apps: Vec<_> = known.into_values().collect();
        let database = BTreeSet::from([Owner::database(0)]);
        assert_eq!(apps, [database], "the space of its first shard");

        let logs = Logs::open(dir.path().join("logs"), Limits::default()).unwrap();
        let logs = Arc::new(logs);
        let seeing = tidy(&logs, store.inbox(), committees);
        let shedding = make_room(&logs, dir.path().to_owned());
        assert_eq!([seeing, shedding].map(|tasks| tasks.len()), [1, 1]);
    }
}
