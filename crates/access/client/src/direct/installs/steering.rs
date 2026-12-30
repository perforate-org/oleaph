//! New versions of the apps of a Byzantine fault tolerant space on their way
//! to everybody, some people first: a controller tells each shard once, and
//! the shards go on by themselves.

use std::collections::BTreeSet;
use std::ops::ControlFlow;

use futures_util::future::join_all;
use oleaph_rollout::{Phase, Plan, Rollout};
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_storage::{Abort, AppName, Digest, Install, Steer};

use super::super::{Direct, pauses};
use super::{Controller, untold};
use crate::remote::{Call, Reply};
use crate::shards::{Error, Shards};

impl<S: Shards> Controller<'_, S> {
    /// How far the last version of `app` is that some people got first, on
    /// each shard of `space`, those learned afresh: `None` on one that had
    /// none.
    ///
    /// # Errors
    ///
    /// [`Error::Unmapped`] when no shard of the space is known, and as
    /// [`Direct::get`].
    pub async fn rollouts(
        &self,
        space: SpaceId,
        app: &AppName,
    ) -> Result<Vec<Option<Rollout>>, Error> {
        let mut rollouts = Vec::new();
        for shard in self.shards_of(space).await? {
            rollouts.push(self.rollout(shard.id(), app).await?);
        }
        Ok(rollouts)
    }

    /// The same on each shard of its space but `shard`, as a member of that
    /// one's committee sees them: `None` too on one that did not tell.
    ///
    /// # Errors
    ///
    /// [`Error::Unmapped`] when `shard` as it is now is none of those known: a
    /// shard that split off it may not be known then.
    pub async fn elsewhere(
        &self,
        shard: &Shard,
        app: &AppName,
    ) -> Result<Vec<Option<Rollout>>, Error> {
        let shards = self.shards_of(shard.space()).await?;
        let is_it = |known: &Shard| known.id() == shard.id() && known.keys() == shard.keys();
        if !shards.iter().any(is_it) {
            return Err(Error::Unmapped(shard.space()));
        }
        let others = shards.iter().filter(|other| other.id() != shard.id());
        let told = join_all(others.map(|other| self.rollout(other.id(), app))).await;
        Ok(told.into_iter().map(|told| told.ok().flatten()).collect())
    }

    /// Has the version `digest` of `app`, which every shard of `space` keeps,
    /// set out by `plan`, instead of another that was on its way: its number,
    /// by which it is steered. It sets out from the version that everybody has,
    /// or from the one that the other set out from, where some shards gave that
    /// other to everybody already.
    ///
    /// # Errors
    ///
    /// [`Error::Failed`] when the shards give everybody different versions, for
    /// another reason than that, and as [`Controller::rollouts`],
    /// [`Controller::kept`] and [`Controller::steer`].
    pub async fn begin(
        &self,
        space: SpaceId,
        app: &AppName,
        (digest, plan): (Digest, Plan),
    ) -> Result<u64, Error> {
        let had = self.rollouts(space, app).await?;
        let last = had.iter().flatten().map(Rollout::turn).max();
        let turn = last.unwrap_or_default().saturating_add(1);
        let kept = self.kept(space, app).await?;
        let lives: Vec<Digest> = kept
            .iter()
            .map(|(_, editions, _)| editions.live())
            .collect();
        let base = base(&lives, &had)?;
        let begin = Steer::Begin {
            turn,
            digest,
            base,
            plan,
        };
        self.steer(space, app, &begin).await?;
        Ok(turn)
    }

    /// Tells each shard of `space` what becomes of the version of `app` that is
    /// on its way there, unless the shard did so already.
    ///
    /// # Errors
    ///
    /// [`Error::Failed`] when a shard refused it, as one does whose version on
    /// its way is another, and as [`Controller::rollouts`]. The shards told
    /// before the one that failed did it.
    pub async fn steer(&self, space: SpaceId, app: &AppName, steer: &Steer) -> Result<(), Error> {
        let mut told = BTreeSet::new();
        while let Some(shard) = untold(&self.shards_of(space).await?, &told) {
            self.steer_one(shard, app, steer).await?;
            let _first = told.insert(shard);
        }
        Ok(())
    }

    /// Has `shard` do it. One refuses what it did by itself meanwhile, as its
    /// members see how far the others are: that is done.
    async fn steer_one(&self, shard: ShardId, app: &AppName, steer: &Steer) -> Result<(), Error> {
        let ended = self.try_steer(shard, app, steer).await;
        let is_refused = matches!(ended, Err(Error::Refused(_)));
        if is_refused && self.did(shard, app, steer).await == Ok(true) {
            return Ok(());
        }
        ended
    }

    /// Tells `shard`, again when the client did not learn what became of it.
    async fn try_steer(&self, shard: ShardId, app: &AppName, steer: &Steer) -> Result<(), Error> {
        let mut pauses = pauses();
        loop {
            if self.did(shard, app, steer).await? {
                return Ok(());
            }
            let install = Install::Steer {
                app: app.clone(),
                steer: steer.clone(),
            };
            let ended = self.propose(shard, install).await;
            if let ControlFlow::Break(ended) = self.learnt(ended, &mut pauses).await {
                return ended;
            }
        }
    }

    /// Whether `shard` did what `steer` says already.
    async fn did(&self, shard: ShardId, app: &AppName, steer: &Steer) -> Result<bool, Error> {
        let had = self.rollout(shard, app).await?;
        Ok(had.is_some_and(|had| had.did(steer)))
    }

    /// How far the last such version of `app` is on `shard`, if it had one.
    async fn rollout(&self, shard: ShardId, app: &AppName) -> Result<Option<Rollout>, Error> {
        let direct = Direct::new(self.shards);
        let reply = direct.call(shard, Call::Rollout(app.clone())).await?;
        let Reply::Rollout(rollout) = reply else {
            return Err(Error::of(reply));
        };
        Ok(rollout.map(|rollout| *rollout))
    }
}

/// The version that the next one of an app sets out from, where everybody gets
/// `lives`, one on each shard that has the app, and the last one that set out is
/// as far as `rollouts` say.
fn base(lives: &[Digest], rollouts: &[Option<Rollout>]) -> Result<Digest, Error> {
    let first = *lives.first().ok_or(Error::Refused(Abort::Uninstalled))?;
    if lives.iter().all(|live| *live == first) {
        return Ok(first);
    }
    // Some gave the last one to everybody already, while others have yet to, or
    // stopped it.
    let last = rollouts.iter().flatten().max_by_key(|had| had.turn());
    let is_of = |rollout: &Rollout| {
        let versions = [rollout.base(), rollout.version()];
        lives.iter().all(|live| versions.contains(live))
    };
    let gave = |had: &Option<Rollout>| {
        let phase = had.as_ref().map(Rollout::phase);
        phase == Some(&Phase::Through)
    };
    let is_over = rollouts.iter().all(gave);
    last.filter(|last| is_of(last) && !is_over)
        .map(Rollout::base)
        .ok_or_else(|| {
            Error::Failed(
                "the shards of the space give everybody different versions of the app: \
                 choose one for everybody first"
                    .to_owned(),
            )
        })
}

#[cfg(test)]
mod tests {
    use oleaph_rollout::Underway;
    use oleaph_storage::Deadline;

    use super::*;

    fn digest() -> Digest {
        Digest::component(b"new")
    }

    fn old() -> Digest {
        Digest::component(b"old")
    }

    /// The version of the number `turn`, at the step `nth`.
    fn at(turn: u64, nth: u8) -> Rollout {
        let plan = "5% 1m, 50% 1m".parse().unwrap();
        let underway = Underway::new(plan, Deadline::ZERO).unwrap();
        let mut rollout = Rollout::new(turn, (digest(), old()), underway);
        for before in 0..nth {
            assert!(rollout.go_on(before, Deadline::ZERO).is_ok());
        }
        rollout
    }

    #[test]
    fn a_version_sets_out_from_the_one_that_all_shards_come_to() {
        let other = Digest::component(b"other");
        let mut stopped = at(3, 1);
        let _was = stopped.stop();
        let differ = Err(Error::Failed(
            "the shards of the space give everybody different versions of the app: \
             choose one for everybody first"
                .to_owned(),
        ));
        let through = || Some(at(3, 2));
        for (lives, rollouts, from) in [
            (vec![other, other], vec![None, None], Ok(other)),
            (
                vec![digest(), digest()],
                vec![through(), through()],
                Ok(digest()),
            ),
            (
                vec![digest(), old()],
                vec![through(), Some(at(3, 1))],
                Ok(old()),
            ),
            (
                vec![old(), digest()],
                vec![Some(stopped), through()],
                Ok(old()),
            ),
            (vec![digest(), old()], vec![through(), None], Ok(old())),
            // A controller chose one for some shards alone.
            (
                vec![digest(), old()],
                vec![through(), through()],
                differ.clone(),
            ),
            (
                vec![digest(), other],
                vec![through(), Some(at(3, 1))],
                differ.clone(),
            ),
            (vec![digest(), old()], vec![None, None], differ),
            (
                Vec::new(),
                vec![None],
                Err(Error::Refused(Abort::Uninstalled)),
            ),
        ] {
            assert_eq!(base(&lives, &rollouts), from, "{lives:?}");
        }
    }
}
