//! What a controller of a Byzantine fault tolerant space changes of
//! the apps it installs: each shard is told by commands the controller
//! signs, since its committee trusts no meta shard's record.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::iter::repeat_n;
use std::ops::ControlFlow;
use std::time::Duration;

use futures_util::future::join_all;
use oleaph_changes::History;
use oleaph_consensus::Tolerance;
use oleaph_jobs::PublisherId;
use oleaph_meta::{Assurance, Left, Standing};
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_storage::{
    Abort, AppName, Barred, Command, Debut, Digest, Editions, Install, Lacked, Outcome,
};

use super::{Direct, misrouted, pauses};
use crate::remote::{Call, Noted, Publishing, Reply, Request};
use crate::shards::pauses::Pauses;
use crate::shards::{Error, Shards};

#[cfg(feature = "bft")]
pub(crate) mod bearer;
mod readying;
mod round;
mod shipment;
mod steering;

use self::round::Round;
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
                    self.written_for(space, (app, *digest)).await?;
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

    /// Has every shard of `space` write the data of `app` back, until the
    /// version `digest`, which it keeps, reads all of it.
    async fn written_for(
        &self,
        space: SpaceId,
        (app, digest): (&AppName, Digest),
    ) -> Result<(), Error> {
        self.go_on(space, (app, digest)).await?;
        self.rewritten(space, app).await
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
        let begun = version.filter(|(_, _, debut)| debut.is_live());
        let mut round = Round::of(begun.map(|(app, _, _)| app));
        let holder = |area: &[u8]| self.shards.locate(space, area);
        while let Some(shard) = round.next(&self.shards_of(space).await?, holder) {
            match &mut shipment {
                Some((named, shipment)) => self.ship(shard, *named, shipment).await?,
                None => self.tell(shard, install).await?,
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

    /// The shard of `space`, if it shares it with others.
    ///
    /// # Errors
    ///
    /// [`Error::Unmapped`] when no shard of the space is known.
    pub async fn shared(&self, space: SpaceId) -> Result<Option<ShardId>, Error> {
        let shards = self.shards_of(space).await?;
        let mut ids = shards.iter().map(Shard::id);
        Ok(ids.find(|shard| self.shards.known_as(*shard) != *shard))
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

    /// Makes the version `digest` of `app`, which `space` keeps, the live one, as
    /// its controller approves it: unless the live version changes meanwhile.
    ///
    /// Shards that count its changes apart, as when an install reached some of
    /// them only, count alike again after this.
    ///
    /// # Errors
    ///
    /// Those of [`Controller::install`].
    pub async fn approve(&self, space: SpaceId, app: AppName, digest: Digest) -> Result<(), Error> {
        // Nobody but a controller changes the live version where a space
        // shares a shard, which counts no changes for an approval to go by.
        let shards = self.shards_of(space).await?;
        let mut shards = shards.iter().map(Shard::id);
        if shards.any(|shard| self.shards.known_as(shard) != shard) {
            return self.install(space, &Install::Switch { app, digest }).await;
        }
        let ended = self.approved(space, &app, digest).await;
        if matches!(ended, Err(Error::Refused(Abort::Outdated(_)))) {
            self.written_for(space, (&app, digest)).await?;
            self.approved(space, &app, digest).await?;
        } else {
            ended?;
        }
        self.go_on(space, (&app, digest)).await
    }

    /// Has every shard of `space` take the approval of the version `digest` of
    /// `app`, after as many changes of the live one as there were now.
    async fn approved(&self, space: SpaceId, app: &AppName, digest: Digest) -> Result<(), Error> {
        let (app, turn) = (app.clone(), self.turn(space, app).await?);
        self.install(space, &Install::Approval { app, digest, turn })
            .await
    }

    /// Who puts versions of the apps of `space` without a controller's key, each
    /// by its number with how it stands, or the one called `which` alone.
    ///
    /// # Errors
    ///
    /// As [`Direct::get`], and [`Error::Unmapped`] when no shard of the space is
    /// known.
    pub async fn publishers(
        &self,
        space: SpaceId,
        which: Option<PublisherId>,
    ) -> Result<BTreeMap<PublisherId, Standing>, Error> {
        let mut publishers = BTreeMap::new();
        for reply in self.noted(space, &Publishing::Publishers(which)).await? {
            let Reply::Noted(Noted::Publishers(told)) = reply else {
                return Err(Error::of(reply));
            };
            for (id, standing) in told {
                let known = publishers.remove(&id).into_iter();
                let latest = known.chain([standing]).max_by_key(Standing::turn);
                publishers.extend(latest.map(|latest| (id, latest)));
            }
        }
        Ok(publishers)
    }

    /// The newest changes of the versions of `app` in `space`, as the shard
    /// tells that knows of the most: one that came to be since may know of
    /// fewer.
    ///
    /// # Errors
    ///
    /// As [`Controller::publishers`].
    pub async fn history(&self, space: SpaceId, app: &AppName) -> Result<History, Error> {
        let mut most = History::default();
        for reply in self.noted(space, &Publishing::History(app.clone())).await? {
            let Reply::Noted(Noted::History(told)) = reply else {
                return Err(Error::of(reply));
            };
            most = std::cmp::max_by_key(most, told, |told| told.iter().len());
        }
        Ok(most)
    }

    /// How often the live version of `app` has changed in `space`: as the shard
    /// counts that knows of the most changes.
    ///
    /// An approval has every shard go on from here, so no member is believed
    /// that says more than any honest one does.
    ///
    /// # Errors
    ///
    /// [`Error::Uncertain`] when too few members of a shard answer to know, and
    /// [`Error::Unmapped`] when no shard of the space is known.
    pub async fn turn(&self, space: SpaceId, app: &AppName) -> Result<u64, Error> {
        let mut most = None;
        let mut told = BTreeSet::new();
        while let Some(shard) = untold(&self.shards_of(space).await?, &told) {
            most = most.max(Some(self.counted(shard, app).await?));
            let _first = told.insert(shard);
        }
        most.ok_or(Error::Unmapped(space))
    }

    /// How often the live version of `app` has changed on `shard`: the most that
    /// so many of its members say, or more, that one of them is honest.
    async fn counted(&self, shard: ShardId, app: &AppName) -> Result<u64, Error> {
        let members = self.shards.holders(shard).unwrap_or_default();
        let asked = members.iter().map(|&member| {
            let asked = Call::Publish(Publishing::Turn(app.clone()));
            self.shards.ask_one(member, Request::Shard(shard, asked))
        });
        let replies = join_all(asked).await.into_iter();
        let mut turns: Vec<u64> = replies
            .filter_map(|reply| match reply {
                Some(Reply::Noted(Noted::Turn(turn))) => Some(turn),
                Some(_) | None => None,
            })
            .collect();
        turns.sort_unstable_by_key(|turn| Reverse(*turn));
        let may_lie = Tolerance::of(members.len()).map_or(0, Tolerance::faults);
        turns.get(may_lie).copied().ok_or(Error::Uncertain)
    }

    /// What each shard of `space` answers `asked`.
    async fn noted(&self, space: SpaceId, asked: &Publishing) -> Result<Vec<Reply>, Error> {
        let direct = Direct::new(self.shards);
        let mut replies = Vec::new();
        let mut told = BTreeSet::new();
        while let Some(shard) = untold(&self.shards_of(space).await?, &told) {
            let asked = Call::Publish(asked.clone());
            replies.push(direct.call(shard, asked).await?);
            let _first = told.insert(shard);
        }
        Ok(replies)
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
