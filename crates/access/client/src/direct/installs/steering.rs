//! New versions of the apps of a Byzantine fault tolerant space on their way
//! to everybody, some people first: a controller tells each shard once, and
//! the shards go on by themselves.

use std::collections::BTreeSet;
use std::ops::ControlFlow;

use futures_util::future::join_all;
use oleaph_rollout::{Plan, Rollout};
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_storage::{AppName, Digest, Install, Steer};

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
    /// by which it is steered.
    ///
    /// # Errors
    ///
    /// As [`Controller::rollouts`] and [`Controller::steer`].
    pub async fn begin(
        &self,
        space: SpaceId,
        app: &AppName,
        (digest, plan): (Digest, Plan),
    ) -> Result<u64, Error> {
        let had = self.rollouts(space, app).await?;
        let last = had.iter().flatten().map(Rollout::turn).max();
        let turn = last.unwrap_or_default().saturating_add(1);
        let begin = Steer::Begin { turn, digest, plan };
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
