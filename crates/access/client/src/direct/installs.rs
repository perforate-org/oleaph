//! What a controller of a Byzantine fault tolerant namespace changes of
//! the apps it installs: each shard is told by commands the controller
//! signs, since its committee trusts no meta shard's record.

use std::collections::BTreeSet;

use oleaph_meta::Assurance;
use oleaph_shard::{NamespaceId, Shard, ShardId};
use oleaph_storage::{AppName, Command, Debut, Digest, Editions, Install, Outcome};

use super::{Direct, pauses, readying};
use crate::remote::{Call, Reply};
use crate::shards::{Error, Shards};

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
    /// tells of apps. A body goes in parts ([`Install::in_parts`]), and
    /// each shard runs the version before until its members are ready to
    /// run this one.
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
        let mut told = BTreeSet::new();
        // A shard that split meanwhile may have done so before it was told:
        // the shards are learned until none is new.
        while let Some(shard) = self.untold(namespace, &told).await {
            self.tell(shard, install).await?;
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

    /// Has `shard` install `install`. When the client did not learn what
    /// became of a command, it starts over with the first part: a list
    /// that applied took the parts off.
    async fn tell(&self, shard: ShardId, install: &Install) -> Result<(), Error> {
        let mut pauses = pauses();
        loop {
            let error = match self.apply(shard, install).await {
                Err(error @ Error::Uncertain) => error,
                ended => return ended,
            };
            let Some(pause) = pauses.next() else {
                return Err(error);
            };
            self.shards.pause(pause).await;
        }
    }

    /// Has `shard` apply `install`: an app's in its steps, the last of
    /// them once its members are ready for it.
    async fn apply(&self, shard: ShardId, install: &Install) -> Result<(), Error> {
        let (Install::App { app, body } | Install::Trial { app, body }) = install else {
            return self.propose(shard, install.clone()).await;
        };
        let debut = if matches!(install, Install::Trial { .. }) {
            Debut::Trial
        } else {
            Debut::Live
        };
        for step in Install::in_parts((app.clone(), debut), body) {
            let prepares = matches!(step, Install::Preparation(_));
            self.propose(shard, step).await?;
            if prepares {
                readying::readied(self.shards, shard, Digest::component(body)).await?;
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
