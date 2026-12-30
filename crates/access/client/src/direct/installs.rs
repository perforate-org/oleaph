//! What a controller of a Byzantine fault tolerant space changes of
//! the apps it installs: each shard is told by commands the controller
//! signs, since its committee trusts no meta shard's record.

use std::collections::BTreeSet;
use std::iter::repeat_n;
use std::ops::ControlFlow;
use std::time::Duration;

use oleaph_meta::{Assurance, Left};
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_storage::{
    Abort, AppName, Barred, Command, Debut, Digest, Editions, Install, Lacked, Outcome,
};

use super::{Direct, misrouted, pauses};
use crate::remote::{Call, Reply};
use crate::shards::pauses::Pauses;
use crate::shards::{Error, Shards};

mod readying;
mod shipment;
mod steering;

use self::shipment::Shipment;
#[cfg(feature = "bft")]
pub(crate) use self::shipment::part_held;

/// How long a controller waits when a space used its share of its shard, which
/// it has anew each second.
const SHARE_AGAIN: Duration = Duration::from_millis(500);

/// How many times it waits so for one step: for a minute.
pub(super) const SHARES: usize = 120;

/// How long a controller waits before it asks again how far the shards are.
const LOOKED_EVERY: Duration = Duration::from_millis(500);

/// Changes what Byzantine fault tolerant spaces install, through the
/// shards `S` reaches, as the controller that signs its writes.
#[derive(Debug)]
pub struct Controller<'shards, S> {
    shards: &'shards S,
}

impl<'shards, S: Shards> Controller<'shards, S> {
    /// One that reaches the shards through `shards`.
    #[must_use]
    pub const fn new(shards: &'shards S) -> Self {
        Self { shards }
    }

    /// Has every shard of the Byzantine fault tolerant `space` install
    /// `install`, an app's version, its removal, or what else a controller
    /// tells of apps. A body goes in parts ([`oleaph_storage::Manifest`]), of
    /// which a shard is sent those it lacks, and it runs the version before
    /// until its members are ready to run this one. Once all run it, they go on
    /// to the newest format that it knows of the app's data, which they then
    /// rewrite; where a version to go back to does not read that, they write the
    /// data back first, and this takes as long.
    /// Installing it twice changes nothing, so one that failed on the way
    /// is made again.
    ///
    /// # Errors
    ///
    /// [`Error::Recorded`] when the space is crash fault tolerant,
    /// [`Error::Failed`] when a shard refused it, as one does that names
    /// this client no controller, its members could not run the app or were
    /// not ready to in time, or `install` is of the limits or sizes
    /// only a meta shard judges by, and as [`Direct::write`](crate::Direct::write). The shards
    /// told before the one that failed have installed it: none has where an
    /// app's setup failed, which is [`Error::Refused`] with
    /// [`Abort::Unstarted`](oleaph_storage::Abort::Unstarted).
    pub async fn install(&self, space: SpaceId, install: &Install) -> Result<(), Error> {
        match self.shards.assurance(space) {
            Some(Assurance::Bft) => {}
            Some(Assurance::Cft | _) => return Err(Error::Recorded(space)),
            None => return Err(Error::Unmapped(space)),
        }
        // A meta shard judges by these, and a shard drops them: nothing
        // would hold an app to them here.
        if matches!(install, Install::Limits { .. } | Install::Sizes(_)) {
            return Err(Error::Failed(
                "a byzantine fault tolerant space takes no limits or sizes".to_owned(),
            ));
        }
        match install {
            Install::App { app, body } | Install::Leaving { app, body, .. } => {
                let kept = self.kept(space, app).await?;
                if kept.iter().any(|(_, _, left)| *left != Left::Nothing) {
                    // One shard may have done with a format of before that
                    // another has yet to: none runs it unless all would.
                    let (app, body) = (app.clone(), body.clone());
                    self.on_each(space, &Install::Trial { app, body }).await?;
                }
                self.on_each(space, install).await?;
                self.go_on(space, (app, Digest::component(body))).await
            }
            Install::Switch { app, digest } => {
                let ended = self.on_each(space, install).await;
                if matches!(ended, Err(Error::Refused(Abort::Outdated(_)))) {
                    self.go_on(space, (app, *digest)).await?;
                    self.rewritten(space, app).await?;
                    self.on_each(space, install).await?;
                } else {
                    ended?;
                }
                self.go_on(space, (app, *digest)).await
            }
            Install::Removal(_) | _ => self.on_each(space, install).await,
        }
    }

    /// Has `app` write its data on every shard of `space`, which all run a
    /// version of it, in the newest format that this and the one of `digest`
    /// know.
    async fn go_on(&self, space: SpaceId, (app, digest): (&AppName, Digest)) -> Result<(), Error> {
        let (app, with) = (app.clone(), digest);
        self.on_each(space, &Install::Format { app, with }).await
    }

    /// Waits until no shard of `space` has any of the data of `app` left in a
    /// format of before.
    async fn rewritten(&self, space: SpaceId, app: &AppName) -> Result<(), Error> {
        loop {
            let kept = self.kept(space, app).await?;
            let mut left = kept.iter().map(|(shard, _, left)| (shard, left));
            let stopped = left.clone().find_map(|(shard, left)| match left {
                Left::Stopped(reason) => Some(format!("{shard} cannot rewrite {app}: {reason}")),
                Left::Nothing | Left::Some => None,
            });
            if let Some(stopped) = stopped {
                return Err(Error::Failed(stopped));
            }
            if left.all(|(_, left)| *left == Left::Nothing) {
                return Ok(());
            }
            self.shards.pause(LOOKED_EVERY).await;
        }
    }

    /// Has every shard of `space` install `install`.
    async fn on_each(&self, space: SpaceId, install: &Install) -> Result<(), Error> {
        let version = install.version();
        let mut shipment = version.map(|(app, body, debut)| ((app, debut), Shipment::of(body)));
        // An app is set up as it is installed on the shard of its first key.
        let begun = version.filter(|(_, _, debut)| debut.is_live());
        let area = begun.map(|(app, _, _)| app.area());
        let mut told = BTreeSet::new();
        let mut set_up = None;
        // A shard that split meanwhile may have done so before it was told:
        // the shards are learned until none is new.
        loop {
            let shards = self.shards_of(space).await?;
            let holder = area
                .as_deref()
                .and_then(|area| self.shards.locate(space, area));
            // The others let the app take calls at once, so that shard goes
            // first; and last, where the key went to another meanwhile.
            let first = holder.filter(|_| holder != set_up);
            let Some(shard) = first.or_else(|| untold(&shards, &told)) else {
                break;
            };
            match &mut shipment {
                Some((named, shipment)) => self.ship(shard, *named, shipment).await?,
                None => self.tell(shard, install).await?,
            }
            let _first = told.insert(shard);
            if first.is_some() {
                set_up = first;
            }
        }
        Ok(())
    }

    /// The versions of `app` that the shards of `space` keep, as they
    /// tell.
    ///
    /// # Errors
    ///
    /// [`Error::Refused`] with
    /// [`Abort::Uninstalled`](oleaph_storage::Abort::Uninstalled) when they
    /// have not installed it, and as [`Direct::get`].
    pub async fn versions(&self, space: SpaceId, app: &AppName) -> Result<Editions, Error> {
        let direct = Direct::new(self.shards);
        let call = Call::Editions(app.clone());
        let reply = direct.call_holder(space, &[], &call).await?;
        if let Reply::Editions(editions, _) = reply {
            Ok(*editions)
        } else {
            Err(Error::of(reply))
        }
    }

    /// Every shard of `space`, as learned afresh.
    async fn shards_of(&self, space: SpaceId) -> Result<Vec<Shard>, Error> {
        let shards = self.shards.refresh_of(space).await;
        shards.ok_or(Error::Unmapped(space))
    }

    /// The versions of `app` that each shard of `space` keeps which has it, and
    /// what that has left of the app's data in a format of before, as they tell.
    ///
    /// # Errors
    ///
    /// As [`Direct::get`].
    pub async fn kept(
        &self,
        space: SpaceId,
        app: &AppName,
    ) -> Result<Vec<(ShardId, Editions, Left)>, Error> {
        let mut pauses = pauses();
        loop {
            let error = match self.kept_now(space, app).await {
                Ok(kept) => return Ok(kept),
                Err(error) => misrouted(error)?,
            };
            let Some(pause) = pauses.next() else {
                return Err(error);
            };
            self.shards.pause(pause).await;
        }
    }

    /// What [`Controller::kept`] says, unless a shard gave the space away
    /// meanwhile.
    async fn kept_now(
        &self,
        space: SpaceId,
        app: &AppName,
    ) -> Result<Vec<(ShardId, Editions, Left)>, Error> {
        let direct = Direct::new(self.shards);
        let mut kept = Vec::new();
        for shard in self.shards_of(space).await? {
            let call = Call::Editions(app.clone());
            let reply = direct.call(shard.id(), call).await?;
            if let Reply::Editions(editions, left) = reply {
                kept.push((self.shards.known_as(shard.id()), *editions, left));
            } else if !matches!(reply, Reply::Refused(Abort::Uninstalled)) {
                return Err(Error::of(reply));
            }
        }
        Ok(kept)
    }

    /// Has `shard` apply `install`, again when the client did not learn
    /// what became of it.
    async fn tell(&self, shard: ShardId, install: &Install) -> Result<(), Error> {
        let mut pauses = pauses();
        loop {
            let ended = self.propose(shard, install.clone()).await;
            if let ControlFlow::Break(ended) = self.learnt(ended, &mut pauses).await {
                return ended;
            }
        }
    }

    /// Has `shard` install the body of `shipment` as a version of the app
    /// that `debut` says. When the client did not learn what became of a
    /// command, it starts over with the first part: a list that applied took
    /// the parts off.
    async fn ship(
        &self,
        shard: ShardId,
        (app, debut): (&AppName, Debut),
        shipment: &mut Shipment<'_>,
    ) -> Result<(), Error> {
        let mut pauses = pauses();
        loop {
            let ended = self.apply(shard, (app, debut), shipment).await;
            if let ControlFlow::Break(ended) = self.learnt(ended, &mut pauses).await {
                return ended;
            }
        }
    }

    /// What became of an attempt that `ended`, unless the client did not learn
    /// it, or what kept the shard from it passes, and there is a pause left,
    /// after which it is made again.
    async fn learnt(
        &self,
        ended: Result<(), Error>,
        pauses: &mut Pauses,
    ) -> ControlFlow<Result<(), Error>> {
        if !matches!(
            ended,
            Err(Error::Uncertain
                | Error::Refused(Abort::Crowded | Abort::Locked { .. } | Abort::Held { .. }))
        ) {
            return ControlFlow::Break(ended);
        }
        let Some(pause) = pauses.next() else {
            return ControlFlow::Break(ended);
        };
        self.shards.pause(pause).await;
        ControlFlow::Continue(())
    }

    /// Has `shard` install the body of `shipment`, as [`Controller::ship`]
    /// says, in its steps, the last of them once its members are ready for it.
    async fn apply(
        &self,
        shard: ShardId,
        (app, debut): (&AppName, Debut),
        shipment: &mut Shipment<'_>,
    ) -> Result<(), Error> {
        let manifest = shipment.manifest().clone();
        let lacked = shipment.lacked(self.shards, shard, app).await;
        shipment.learn(self.shards, shard, &lacked).await;
        let mut prepared = self.prepare(shard, shipment, &lacked).await;
        // The member asked may have been behind or lied, or the app that had
        // the part is gone since.
        let doubted = shipment.doubted(&lacked);
        if matches!(prepared, Err(Error::Failed(_))) && !doubted.is_empty() {
            prepared = self.prepare(shard, shipment, &doubted).await;
        }
        prepared?;
        readying::readied(self.shards, shard, manifest.body()).await?;
        let app = app.clone();
        self.propose(
            shard,
            Install::Assembly {
                app,
                debut,
                manifest,
            },
        )
        .await
    }

    /// Sends `shard` the parts of `shipment` that `wanted` names, and has its
    /// members make the body ready.
    async fn prepare(
        &self,
        shard: ShardId,
        shipment: &mut Shipment<'_>,
        wanted: &[Lacked],
    ) -> Result<(), Error> {
        for batch in shipment.batches(wanted) {
            for part in shipment.pack(&batch) {
                self.propose(shard, Install::Part(part)).await?;
            }
        }
        let preparation = Install::Preparation(shipment.manifest().clone());
        self.propose(shard, preparation).await
    }

    /// Has `shard` apply `step`, once the space has some of its share of the
    /// shard left for it: a body may take more than it has for a second.
    async fn propose(&self, shard: ShardId, step: Install) -> Result<(), Error> {
        let mut shares = repeat_n(SHARE_AGAIN, SHARES);
        loop {
            let command = Command::Install(step.clone());
            let ended = match self.shards.call(shard, Call::Propose(command)).await {
                Some(Reply::Applied(Outcome::Committed(_))) => Ok(()),
                Some(Reply::Discarded(_)) | None => Err(Error::Uncertain),
                Some(other) => Err(Error::of(other)),
            };
            if ended != Err(Error::Refused(Abort::Barred(Barred::Spent))) {
                return ended;
            }
            let Some(pause) = shares.next() else {
                return ended;
            };
            self.shards.pause(pause).await;
        }
    }
}

/// The first of `shards` that is not among those `told`.
fn untold(shards: &[Shard], told: &BTreeSet<ShardId>) -> Option<ShardId> {
    let mut shards = shards.iter().map(Shard::id);
    shards.find(|shard| !told.contains(shard))
}
