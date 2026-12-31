//! What a node finds of the new versions of apps that are on their way in
//! Byzantine fault tolerant spaces, as a member of their shards' committees,
//! and tells each of those shards, which decides by it.
//!
//! It judges whom a version failed by what it answered itself, and asks the
//! committees of the other shards of the space how far they are. It goes on
//! asking once everybody has the version, until every shard says the same: one
//! that stopped it instead has the others go back. That all say the same it tells
//! its shard too, whose app then goes on to the version's format of its data.
//!
//! A space that shares its shard has no other: how a version of one of its apps
//! fares there is all there is to find.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use futures_util::future::join_all;
use oleaph_bft::{Finding, Report, Tenant};
use oleaph_client::{Client, Controller};
use oleaph_consensus::Replicated as _;
use oleaph_net::{BftReplica, Near, Replicas, Wall};
use oleaph_rollout::{Elsewhere, Evidence, Phase, Rollout};
use oleaph_shard::ShardId;
use oleaph_storage::{AppName, Deadline, Failing, Others};
use tokio::task::JoinSet;

/// How often a node looks at the versions on their way.
const EVERY: Duration = Duration::from_secs(2);

/// How long it waits for the other shards, or for its own to take what it
/// tells: it tries again on a later look.
const PATIENCE: Duration = Duration::from_secs(10);

/// The looks, which stop when this is dropped.
#[derive(Debug)]
pub struct Findings {
    _task: JoinSet<()>,
}

impl Findings {
    /// Starts looking at what the BFT shards of `replicas` have on its way,
    /// where `client` asks the other shards.
    #[must_use]
    pub fn start(client: Client<Near, Wall>, replicas: Replicas) -> Self {
        let mut task = JoinSet::new();
        let _abort = task.spawn(async move {
            let mut settled = Settled::default();
            loop {
                look_at_all(&client, &replicas, &mut settled).await;
                tokio::time::sleep(EVERY).await;
            }
        });
        Self { _task: task }
    }
}

/// An app of a shard, and the space whose it is where many share the shard.
type Housed = (ShardId, Option<Tenant>, AppName);

/// The last version of each app that every shard of its space gave everybody,
/// and whose shard was told so, by its turn.
#[derive(Debug, Default)]
struct Settled(BTreeMap<Housed, u64>);

impl Settled {
    /// Whether there may be something to find of `rollout`, the last one `of`
    /// an app on a shard.
    fn is_open(&self, of: &Housed, rollout: &Rollout) -> bool {
        match rollout.phase() {
            Phase::Underway(_) => true,
            Phase::Through => self.0.get(of) != Some(&rollout.turn()),
            Phase::Stopped => false,
        }
    }
}

/// What a look at a version came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Looked {
    /// It is to be looked at again.
    Again,
    /// Every shard gave the one of this turn to everybody, and this one was told:
    /// nothing comes of it any more.
    Over(u64),
}

/// Looks at each version on its way in the shards of `replicas` that is not
/// `settled`, and takes down those that are from now on.
async fn look_at_all(client: &Client<Near, Wall>, replicas: &Replicas, settled: &mut Settled) {
    let committees = replicas.all();
    let looks = committees.iter().flat_map(|(shard, replica)| {
        let rollouts = replica.rollouts().into_iter();
        rollouts.map(move |(space, app, rollout)| ((*shard, space, app), rollout, replica))
    });
    let looks = looks.filter(|(of, rollout, _)| settled.is_open(of, rollout));
    let looks = looks.map(|(of, rollout, replica)| {
        let (_, space, app) = of.clone();
        let looked = look(client, replica, (space, app, rollout));
        async { (of, tokio::time::timeout(PATIENCE, looked).await) }
    });
    for (of, looked) in join_all(looks).await {
        if let Ok(Looked::Over(turn)) = looked {
            let _before = settled.0.insert(of, turn);
        }
    }
}

/// Looks at `rollout`, which `replica`'s shard has of `app`, of `space` if that
/// is one of many there, and tells the shard what there is to find of it, asking
/// the other shards through `client`.
async fn look(
    client: &Client<Near, Wall>,
    replica: &Arc<BftReplica>,
    (space, app, rollout): (Option<Tenant>, AppName, Rollout),
) -> Looked {
    let area = space.map(Tenant::prefix);
    let of = (area.as_ref(), &app);
    let Ok(told) = replica.read(|state| state.kv().told(of)).await else {
        return Looked::Again;
    };
    let here = Here::of(
        &rollout,
        told.of_turn(rollout.turn()),
        Deadline::of(SystemTime::now()),
    );
    let elsewhere = match (here, space) {
        // It is to be stopped, however far the others are.
        (Here::Failing, _) => None,
        // Its space is on this shard alone.
        (Here::Early | Here::Ripe(_) | Here::Through, Some(_)) => Some(Elsewhere::There),
        (Here::Early | Here::Ripe(_) | Here::Through, None) => {
            let shard = replica.shard();
            let others = Controller::new(client);
            let others = others.elsewhere(&shard, &app).await;
            others.ok().and_then(|others| rollout.compared(&others))
        }
    };
    let turn = rollout.turn();
    if let Some(finding) = here.finds(elsewhere) {
        let report = Report::new(app, turn, finding).of(space);
        // What the shard did not take is told again on a later look.
        let reported = replica.report(&report).await;
        if reported.is_ok() && finding == Finding::Everywhere {
            return Looked::Over(turn);
        }
    }
    Looked::Again
}

/// How a version fares on a member's own shard, as far as the member can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Here {
    /// It fails more people than the version before.
    Failing,
    /// It is not to go on yet: its step takes longer, someone holds it, or
    /// those who do not get it fare worse than before too.
    Early,
    /// It may go on from the step of this number.
    Ripe(u8),
    /// Everybody has it.
    Through,
}

impl Here {
    /// How `rollout`, which is not stopped, fares at `now`, by whom the member
    /// has `seen` it fail, and how the others fared then.
    fn of(rollout: &Rollout, seen: Option<(&Failing, Others)>, now: Deadline) -> Self {
        let Phase::Underway(underway) = rollout.phase() else {
            return Self::Through;
        };
        if seen.is_some_and(|(failing, _)| Evidence::of(failing).is_enough()) {
            return Self::Failing;
        }
        let is_over = underway.over().is_some_and(|over| over <= now);
        let are_worse = seen.is_some_and(|(_, others)| others == Others::Worse);
        if is_over && !are_worse {
            Self::Ripe(underway.nth())
        } else {
            Self::Early
        }
    }

    /// What the member finds, where the other shards are `elsewhere` as far as
    /// they told: `None` while there is nothing to tell.
    const fn finds(self, elsewhere: Option<Elsewhere>) -> Option<Finding> {
        match (self, elsewhere) {
            (Self::Failing, _) => Some(Finding::Failing),
            (_, Some(Elsewhere::Stopped)) => Some(Finding::Stopped),
            (Self::Ripe(nth), Some(Elsewhere::There)) => Some(Finding::Onward(nth)),
            (Self::Through, Some(Elsewhere::There)) => Some(Finding::Everywhere),
            (Self::Early, Some(Elsewhere::There)) | (_, None) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_rollout::Underway;
    use oleaph_storage::Digest;

    use super::*;

    const NOW: Deadline = Deadline::from_millis(5_000);

    fn rollout() -> Rollout {
        let underway = Underway::new("5% 1m".parse().unwrap(), NOW).unwrap();
        let versions = (Digest::component(b"new"), Digest::component(b"old"));
        Rollout::new(3, versions, underway)
    }

    fn through() -> Rollout {
        let mut through = rollout();
        assert!(through.go_on(0, NOW).is_ok());
        through
    }

    #[test]
    fn a_version_may_go_on_once_its_time_is_over() {
        let here = |rollout: &Rollout, seconds| {
            let now = NOW.after(Duration::from_secs(seconds));
            Here::of(rollout, None, now)
        };
        assert_eq!(here(&rollout(), 59), Here::Early);
        assert_eq!(here(&rollout(), 60), Here::Ripe(0));
        let mut held = rollout();
        assert!(held.pace(oleaph_rollout::Pace::Held).is_ok());
        assert_eq!(here(&held, 60), Here::Early, "it is held");
        assert_eq!(here(&through(), 0), Here::Through);
    }

    #[test]
    fn a_version_waits_while_the_others_fare_worse_too() {
        let failing = Failing::new(3);
        let now = NOW.after(Duration::from_secs(60));
        for (others, here) in [
            (Others::AsBefore, Here::Ripe(0)),
            (Others::Worse, Here::Early),
        ] {
            assert_eq!(Here::of(&rollout(), Some((&failing, others)), now), here);
        }
    }

    #[test]
    fn what_is_found_goes_by_the_other_shards_too() {
        let (there, stopped) = (Some(Elsewhere::There), Some(Elsewhere::Stopped));
        for (here, elsewhere, finds) in [
            (Here::Failing, None, Some(Finding::Failing)),
            (Here::Early, there, None),
            (Here::Early, stopped, Some(Finding::Stopped)),
            (Here::Ripe(1), None, None),
            (Here::Ripe(1), there, Some(Finding::Onward(1))),
            (Here::Ripe(1), stopped, Some(Finding::Stopped)),
            (Here::Through, None, None),
            (Here::Through, there, Some(Finding::Everywhere)),
            (Here::Through, stopped, Some(Finding::Stopped)),
        ] {
            assert_eq!(here.finds(elsewhere), finds, "{here:?} {elsewhere:?}");
        }
    }

    #[test]
    fn one_that_every_shard_has_is_looked_at_no_more() {
        let of: Housed = (ShardId::new(2), None, "shop".parse().unwrap());
        let mut settled = Settled::default();
        assert!(settled.is_open(&of, &rollout()) && settled.is_open(&of, &through()));
        let _none = settled.0.insert(of.clone(), 3);
        assert!(!settled.is_open(&of, &through()));
        let of_a_space = (of.0, Some(Tenant::new(7)), of.2.clone());
        assert!(settled.is_open(&of_a_space, &through()), "of another");
        let _last = settled.0.insert(of.clone(), 2);
        assert!(settled.is_open(&of, &through()), "that was another");
        let mut stopped = rollout();
        let _was = stopped.stop();
        assert!(!settled.is_open(&of, &stopped));
    }
}
