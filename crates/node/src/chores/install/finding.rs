//! What a node finds of the new versions of apps that are on their way in
//! Byzantine fault tolerant spaces, as a member of their shards' committees,
//! and tells each of those shards, which decides by it.
//!
//! It judges whom a version failed by what it answered itself, and asks the
//! committees of the other shards of the space how far they are. It goes on
//! asking once everybody has the version, until every shard says the same: one
//! that stopped it instead has the others go back.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use futures_util::future::join_all;
use oleaph_bft::{Finding, Report};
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

/// The last version of each app that every shard of its space gave everybody,
/// by its turn.
#[derive(Debug, Default)]
struct Settled(BTreeMap<(ShardId, AppName), u64>);

impl Settled {
    /// Whether there may be something to find of `rollout`, the last one `of`
    /// an app on a shard.
    fn is_open(&self, of: &(ShardId, AppName), rollout: &Rollout) -> bool {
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
    /// Every shard gave the one of this turn to everybody: nothing comes of it
    /// any more.
    Over(u64),
}

/// Looks at each version on its way in the shards of `replicas` that is not
/// `settled`, and takes down those that are from now on.
async fn look_at_all(client: &Client<Near, Wall>, replicas: &Replicas, settled: &mut Settled) {
    let committees = replicas.all();
    let looks = committees.iter().flat_map(|(shard, replica)| {
        let rollouts = replica.rollouts().into_iter();
        rollouts.map(move |(app, rollout)| ((*shard, app), rollout, replica))
    });
    let looks = looks.filter(|(of, rollout, _)| settled.is_open(of, rollout));
    let looks = looks.map(|(of, rollout, replica)| {
        let looked = look(client, replica, (of.1.clone(), rollout));
        async { (of, tokio::time::timeout(PATIENCE, looked).await) }
    });
    for (of, looked) in join_all(looks).await {
        if let Ok(Looked::Over(turn)) = looked {
            let _before = settled.0.insert(of, turn);
        }
    }
}

/// Looks at `rollout`, which `replica`'s shard has of `app`, and tells the
/// shard what there is to find of it, asking the other shards through `client`.
async fn look(
    client: &Client<Near, Wall>,
    replica: &Arc<BftReplica>,
    (app, rollout): (AppName, Rollout),
) -> Looked {
    let Ok(told) = replica.read(|state| state.kv().told(&app)).await else {
        return Looked::Again;
    };
    let here = Here::of(
        &rollout,
        told.of_turn(rollout.turn()),
        Deadline::of(SystemTime::now()),
    );
    let elsewhere = match here {
        // It is to be stopped, however far the others are.
        Here::Failing => None,
        Here::Early | Here::Ripe(_) | Here::Through => {
            let shard = replica.shard();
            let others = Controller::new(client);
            let others = others.elsewhere(&shard, &app).await;
            others.ok().and_then(|others| rollout.compared(&others))
        }
    };
    let turn = rollout.turn();
    if let Some(finding) = here.finds(elsewhere) {
        // What the shard did not take is told again on a later look.
        drop(replica.report(&Report::new(app, turn, finding)).await);
        return Looked::Again;
    }
    if here.is_settled(elsewhere) {
        Looked::Over(turn)
    } else {
        Looked::Again
    }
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

    /// Whether nothing comes of the version any more, where the other shards are
    /// `elsewhere`: every shard gave it to everybody.
    fn is_settled(self, elsewhere: Option<Elsewhere>) -> bool {
        self == Self::Through && elsewhere == Some(Elsewhere::There)
    }

    /// What the member finds, where the other shards are `elsewhere` as far as
    /// they told: `None` while there is nothing to tell.
    const fn finds(self, elsewhere: Option<Elsewhere>) -> Option<Finding> {
        match (self, elsewhere) {
            (Self::Failing, _) => Some(Finding::Failing),
            (_, Some(Elsewhere::Stopped)) => Some(Finding::Stopped),
            (Self::Ripe(nth), Some(Elsewhere::There)) => Some(Finding::Onward(nth)),
            (Self::Early | Self::Through, Some(Elsewhere::There)) | (_, None) => None,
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
        Rollout::new(3, Digest::component(b"new"), underway)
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
    fn a_version_is_settled_once_every_shard_gave_it_to_everybody() {
        let there = Some(Elsewhere::There);
        assert!(Here::Through.is_settled(there));
        assert!(!Here::Through.is_settled(None), "they did not say");
        assert!(!Here::Through.is_settled(Some(Elsewhere::Stopped)));
        assert!(!Here::Ripe(0).is_settled(there));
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
            (Here::Through, there, None),
            (Here::Through, stopped, Some(Finding::Stopped)),
        ] {
            assert_eq!(here.finds(elsewhere), finds, "{here:?} {elsewhere:?}");
        }
    }

    #[test]
    fn one_that_every_shard_has_is_looked_at_no_more() {
        let of = (ShardId::new(2), "shop".parse().unwrap());
        let mut settled = Settled::default();
        assert!(settled.is_open(&of, &rollout()) && settled.is_open(&of, &through()));
        let _none = settled.0.insert(of.clone(), 3);
        assert!(!settled.is_open(&of, &through()));
        let _last = settled.0.insert(of.clone(), 2);
        assert!(settled.is_open(&of, &through()), "that was another");
        let mut stopped = rollout();
        let _was = stopped.stop();
        assert!(!settled.is_open(&of, &stopped));
    }
}
