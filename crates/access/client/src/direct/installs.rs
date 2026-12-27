//! What a controller of a Byzantine fault tolerant namespace changes of
//! the apps it installs: each shard is told by commands the controller
//! signs, since its committee trusts no meta shard's record.

use std::collections::BTreeSet;
use std::ops::ControlFlow;

use oleaph_meta::Assurance;
use oleaph_shard::{NamespaceId, Shard, ShardId};
use oleaph_storage::{AppName, Command, Debut, Digest, Editions, Install, Outcome};

use super::{Direct, pauses};
use crate::remote::{Call, Reply};
use crate::shards::pauses::Pauses;
use crate::shards::{Error, Shards};

mod readying;
mod shipment;

use self::shipment::Shipment;

/// Changes what Byzantine fault tolerant namespaces install, through the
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

    /// Has every shard of the Byzantine fault tolerant `namespace` install
    /// `install`, an app's version, its removal, or what else a controller
    /// tells of apps. A body goes in parts ([`oleaph_storage::Manifest`]), of
    /// which a shard is sent those it lacks, and it runs the version before
    /// until its members are ready to run this one.
    /// Installing it twice changes nothing, so one that failed on the way
    /// is made again.
    ///
    /// # Errors
    ///
    /// [`Error::Recorded`] when the namespace is crash fault tolerant,
    /// [`Error::Failed`] when a shard refused it, as one does that names
    /// this client no controller, its members could not run the app or were
    /// not ready to in time, or `install` is of the limits or sizes
    /// only a meta shard judges by, and as [`Direct::write`](crate::Direct::write). The shards
    /// told before the one that failed have installed it.
    pub async fn install(&self, namespace: NamespaceId, install: &Install) -> Result<(), Error> {
        match self.shards.assurance(namespace) {
            Some(Assurance::Bft) => {}
            Some(Assurance::Cft | _) => return Err(Error::Recorded(namespace)),
            None => return Err(Error::Unmapped(namespace)),
        }
        // A meta shard judges by these, and a shard drops them: nothing
        // would hold an app to them here.
        if matches!(install, Install::Limits { .. } | Install::Sizes(_)) {
            return Err(Error::Failed(
                "a byzantine fault tolerant namespace takes no limits or sizes".to_owned(),
            ));
        }
        let mut shipment = match install {
            Install::App { app, body } => Some(((app, Debut::Live), Shipment::of(body))),
            Install::Trial { app, body } => Some(((app, Debut::Trial), Shipment::of(body))),
            Install::Removal(_) | _ => None,
        };
        let mut told = BTreeSet::new();
        // A shard that split meanwhile may have done so before it was told:
        // the shards are learned until none is new.
        while let Some(shard) = self.untold(namespace, &told).await {
            match &mut shipment {
                Some((version, shipment)) => self.ship(shard, *version, shipment).await?,
                None => self.tell(shard, install).await?,
            }
            let _first = told.insert(shard);
        }
        if told.is_empty() {
            return Err(Error::Unmapped(namespace));
        }
        Ok(())
    }

    /// The versions of `app` that the shards of `namespace` keep, as they
    /// tell.
    ///
    /// # Errors
    ///
    /// [`Error::Refused`] with
    /// [`Abort::Uninstalled`](oleaph_storage::Abort::Uninstalled) when they
    /// have not installed it, and as [`Direct::get`].
    pub async fn versions(&self, namespace: NamespaceId, app: &AppName) -> Result<Editions, Error> {
        let direct = Direct::new(self.shards);
        let shard = direct.locate(namespace, &[])?;
        let reply = direct.call(shard, Call::Editions(app.clone())).await?;
        if let Reply::Editions(editions) = reply {
            Ok(editions)
        } else {
            Err(Error::of(reply))
        }
    }

    /// A shard of `namespace` that is not among `told`, as learned afresh.
    async fn untold(&self, namespace: NamespaceId, told: &BTreeSet<ShardId>) -> Option<ShardId> {
        self.shards
            .refresh()
            .await
            .iter()
            .filter(|shard| shard.namespace() == namespace)
            .map(Shard::id)
            .find(|shard| !told.contains(shard))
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
    /// it and there is a pause left, after which it is made again.
    async fn learnt(
        &self,
        ended: Result<(), Error>,
        pauses: &mut Pauses,
    ) -> ControlFlow<Result<(), Error>> {
        if !matches!(ended, Err(Error::Uncertain)) {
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
        let every: BTreeSet<_> = manifest.parts().iter().copied().collect();
        let lacked = shipment.lacked(self.shards, shard).await;
        self.send(shard, shipment, &lacked).await?;
        let preparation = Install::Preparation(manifest.clone());
        let mut prepared = self.propose(shard, preparation.clone()).await;
        let spared: BTreeSet<_> = every.difference(&lacked).copied().collect();
        // The member asked may have been behind or lied, or the app that had
        // the part is gone since.
        if matches!(prepared, Err(Error::Failed(_))) && !spared.is_empty() {
            self.send(shard, shipment, &spared).await?;
            prepared = self.propose(shard, preparation).await;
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

    /// Sends `shard` the parts of `shipment` that `wanted` names.
    async fn send(
        &self,
        shard: ShardId,
        shipment: &mut Shipment<'_>,
        wanted: &BTreeSet<Digest>,
    ) -> Result<(), Error> {
        for batch in shipment.batches(wanted) {
            for part in shipment.pack(&batch) {
                self.propose(shard, Install::Part(part)).await?;
            }
        }
        Ok(())
    }

    /// Has `shard` apply `step`.
    async fn propose(&self, shard: ShardId, step: Install) -> Result<(), Error> {
        let command = Command::Install(step);
        match self.shards.call(shard, Call::Propose(command)).await {
            Some(Reply::Applied(Outcome::Committed(_))) => Ok(()),
            Some(Reply::Discarded(_)) | None => Err(Error::Uncertain),
            Some(other) => Err(Error::of(other)),
        }
    }
}
