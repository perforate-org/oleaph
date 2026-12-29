//! New versions of the apps of a Byzantine fault tolerant space on their way to
//! everybody, some people first, as a controller steers them: it tells each
//! shard, whose committee decides by itself from then on.

use oleaph_client::{Client, Controller};
use oleaph_meta::SpaceName;
use oleaph_net::{Quic, Wall};
use oleaph_rollout::{Pace, Phase, Plan, Rollout, Underway};
use oleaph_shard::SpaceId;
use oleaph_storage::{AppName, Edition, Editions, Steer as Told};

use crate::NodeError;
use crate::args::installation::Steer;
use crate::chores::install::Unrecorded;
use crate::chores::install::versions::{now, on_its_way, settled};

/// An app of a space whose shards are kept by committees.
#[derive(Debug)]
pub(super) struct Committee<'a> {
    controller: Controller<'a, Client<Quic, Wall>>,
    space: (&'a SpaceName, SpaceId),
    app: &'a AppName,
}

impl<'a> Committee<'a> {
    /// The app `app` of `space`, which `client` reaches as a controller.
    pub(super) const fn new(
        client: &'a Client<Quic, Wall>,
        space: (&'a SpaceName, SpaceId),
        app: &'a AppName,
    ) -> Self {
        Self {
            controller: Controller::new(client),
            space,
            app,
        }
    }

    /// Does what `steer` says with the version of the app that is on its way,
    /// and says how far it is then.
    pub(super) async fn steer(&self, steer: Steer) -> Result<String, NodeError> {
        let (name, space) = self.space;
        let told = match steer {
            Steer::Tell => None,
            Steer::Begin(version, plan) => {
                self.begin(version, plan).await?;
                None
            }
            Steer::Next | Steer::Pace(_) | Steer::Abort => {
                let rollouts = self.controller.rollouts(space, self.app).await?;
                let still = || Unrecorded::Still(name.clone(), self.app.clone());
                let (rollout, underway) = hindmost(&rollouts).ok_or_else(still)?;
                let turn = rollout.turn();
                Some(match steer {
                    Steer::Pace(Pace::Held) => Told::Hold(turn),
                    Steer::Pace(Pace::Going) => Told::Resume(turn),
                    Steer::Abort => Told::Stop(turn),
                    Steer::Next | _ => Told::Next {
                        turn,
                        nth: underway.nth(),
                    },
                })
            }
        };
        if let Some(told) = told {
            self.controller.steer(space, self.app, &told).await?;
        }
        self.tell().await
    }

    /// Has `version`, which the app keeps, set out by `plan`.
    async fn begin(&self, version: Edition, plan: Plan) -> Result<(), NodeError> {
        let (name, space) = self.space;
        let kept = self.controller.versions(space, self.app).await?;
        let digest = kept.shown(Some(version));
        let digest = digest.ok_or_else(|| Unrecorded::Unkept(name.clone()))?;
        let begun = self.controller.begin(space, self.app, (digest, plan));
        let _turn = begun.await?;
        Ok(())
    }

    /// How far the version on its way is, on the shard that is behind the
    /// others, or which one everybody gets.
    async fn tell(&self) -> Result<String, NodeError> {
        let (_, space) = self.space;
        let kept = self.controller.versions(space, self.app).await?;
        let live = Edition::of(kept.live());
        let rollouts = self.controller.rollouts(space, self.app).await?;
        Ok(match hindmost(&rollouts) {
            Some((rollout, underway)) => {
                let version = Edition::of(rollout.version());
                let versions = (version, before(&kept, version));
                on_its_way(self.app, versions, underway, now())
            }
            None => settled(self.app, live),
        })
    }
}

/// The version that those get who do not get `version` yet, as a shard that
/// keeps `kept` has it: that shard may be ahead, and give `version` to
/// everybody already.
fn before(kept: &Editions, version: Edition) -> Edition {
    let live = Edition::of(kept.live());
    let last = kept.before().first().filter(|_| live == version);
    last.map_or(live, |last| Edition::of(*last))
}

/// The last version that set out on any of the shards that have `rollouts`, as
/// the shard has it that is behind the others: `None` when it is over.
fn hindmost(rollouts: &[Option<Rollout>]) -> Option<(&Rollout, &Underway)> {
    let last = rollouts.iter().flatten().map(Rollout::turn).max()?;
    let of_last = rollouts.iter().flatten().filter(|had| had.turn() == last);
    let underway = of_last.filter_map(|had| match had.phase() {
        Phase::Underway(underway) => Some((had, underway)),
        Phase::Through | Phase::Stopped => None,
    });
    underway.min_by_key(|(_, underway)| underway.nth())
}

#[cfg(test)]
mod tests {
    use oleaph_storage::{Deadline, Debut, Digest};

    use super::*;

    const NOW: Deadline = Deadline::from_millis(5_000);

    #[test]
    fn the_others_get_the_version_of_before() {
        let [old, live, new] = [b"old", b"now", b"new"].map(|body| Digest::component(body));
        let mut kept = Editions::new(old);
        kept.take(live, Debut::Live);
        assert_eq!(before(&kept, Edition::of(new)), Edition::of(live));
        kept.take(new, Debut::Live);
        assert_eq!(before(&kept, Edition::of(new)), Edition::of(live), "ahead");
        let first = Editions::new(new);
        assert_eq!(before(&first, Edition::of(new)), Edition::of(new));
    }

    /// The one of `turn`, `steps` after its first.
    fn at(turn: u64, steps: u8) -> Rollout {
        let underway = Underway::new("5% 1m, 50% 1m".parse().unwrap(), NOW).unwrap();
        let mut rollout = Rollout::new(turn, Digest::component(b"new"), underway);
        for nth in 0..steps {
            assert!(rollout.go_on(nth, NOW).is_ok());
        }
        rollout
    }

    //= docs/apps.md#in-a-bft-space
    //# `rollout` tells how far the hindmost shard is.
    #[test]
    fn a_version_is_as_far_as_the_shard_that_is_behind() {
        let of = |rollouts: &[Option<Rollout>]| {
            hindmost(rollouts).map(|(rollout, underway)| (rollout.turn(), underway.nth()))
        };
        assert_eq!(
            of(&[Some(at(2, 1)), Some(at(2, 0)), Some(at(2, 1))]),
            Some((2, 0))
        );
        assert_eq!(
            of(&[Some(at(1, 0)), None, Some(at(2, 1))]),
            Some((2, 1)),
            "the last"
        );
        assert_eq!(
            of(&[Some(at(2, 2)), Some(at(2, 1))]),
            Some((2, 1)),
            "one is through"
        );
        assert_eq!(
            of(&[Some(at(1, 0)), Some(at(2, 2))]),
            None,
            "the last is over"
        );
        assert_eq!(of(&[None]), None);
    }
}
