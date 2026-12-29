//! What a controller of a Byzantine fault tolerant space changes of
//! the apps it installs: each shard is told by commands the controller
//! signs, since its committee trusts no meta shard's record.

use std::collections::BTreeSet;
use std::iter::repeat_n;
use std::ops::ControlFlow;
use std::time::Duration;

use oleaph_meta::Assurance;
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_storage::{Abort, AppName, Barred, Command, Debut, Editions, Install, Lacked, Outcome};

use super::{Direct, pauses};
use crate::remote::{Call, Reply};
use crate::shards::pauses::Pauses;
use crate::shards::{Error, Shards};

mod readying;
mod shipment;

use self::shipment::Shipment;
#[cfg(feature = "bft")]
pub(crate) use self::shipment::part_held;

/// How long a controller waits when a space used its share of its shard, which
/// it has anew each second.
const SHARE_AGAIN: Duration = Duration::from_millis(500);

/// How many times it waits so for one step: for a minute.
pub(super) const SHARES: usize = 120;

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
    /// until its members are ready to run this one.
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
        let mut shipment = match install {
            Install::App { app, body } => Some(((app, Debut::Live), Shipment::of(body))),
            Install::Trial { app, body } => Some(((app, Debut::Trial), Shipment::of(body))),
            Install::Removal(_) | _ => None,
        };
        // An app is set up as it is installed on the shard of its first key.
        let area = match install {
            Install::App { app, .. } => Some(app.area()),
            Install::Removal(_) | _ => None,
        };
        let mut told = BTreeSet::new();
        let mut set_up = None;
        // A shard that split meanwhile may have done so before it was told:
        // the shards are learned until none is new.
        loop {
            let shards = self.listed(space).await;
            let holder = area
                .as_deref()
                .and_then(|area| self.shards.locate(space, area));
            // The others let the app take calls at once, so that shard goes
            // first; and last, where the key went to another meanwhile.
            let first = holder.filter(|_| holder != set_up);
            let mut untold = shards.into_iter().filter(|shard| !told.contains(shard));
            let Some(shard) = first.or_else(|| untold.next()) else {
                break;
            };
            match &mut shipment {
                Some((version, shipment)) => self.ship(shard, *version, shipment).await?,
                None => self.tell(shard, install).await?,
            }
            let _first = told.insert(shard);
            if first.is_some() {
                set_up = first;
            }
        }
        if told.is_empty() {
            return Err(Error::Unmapped(space));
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
        let shard = direct.locate(space, &[])?;
        let reply = direct.call(shard, Call::Editions(app.clone())).await?;
        if let Reply::Editions(editions) = reply {
            Ok(editions)
        } else {
            Err(Error::of(reply))
        }
    }

    /// The shards of `space`, as learned afresh.
    async fn listed(&self, space: SpaceId) -> Vec<ShardId> {
        let shards = self.shards.refresh_of(space).await;
        shards.iter().map(Shard::id).collect()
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
