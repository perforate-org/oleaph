//! What a controller of a Byzantine fault tolerant namespace changes of
//! the apps it installs: each shard is told by commands the controller
//! signs, since its committee trusts no meta shard's record.

use std::collections::BTreeSet;

use oleaph_meta::Assurance;
use oleaph_shard::{NamespaceId, Shard, ShardId};
use oleaph_storage::{Command, Install, Outcome};

use super::pauses;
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
    /// tells of apps. A body goes in parts ([`Install::in_parts`]).
    /// Installing it twice changes nothing, so one that failed on the way
    /// is made again.
    ///
    /// # Errors
    ///
    /// [`Error::Recorded`] when the namespace is crash fault tolerant,
    /// [`Error::Failed`] when a shard refused it, as one does that names
    /// this client no controller, or `install` is of the limits or sizes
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
        let steps = match install {
            Install::App { app, body } => Install::in_parts(app.clone(), body),
            other @ (Install::Removal(_) | _) => vec![other.clone()],
        };
        let mut pauses = pauses();
        loop {
            let error = match self.apply(shard, &steps).await {
                Err(error @ Error::Uncertain) => error,
                ended => return ended,
            };
            let Some(pause) = pauses.next() else {
                return Err(error);
            };
            self.shards.pause(pause).await;
        }
    }

    /// Has `shard` apply each of `steps`, in order.
    async fn apply(&self, shard: ShardId, steps: &[Install]) -> Result<(), Error> {
        for step in steps {
            let command = Command::Install(step.clone());
            match self.shards.call(shard, Call::Propose(command)).await {
                Some(Reply::Applied(Outcome::Committed(_))) => {}
                Some(Reply::Discarded(_)) | None => return Err(Error::Uncertain),
                Some(other) => return Err(Error::of(other)),
            }
        }
        Ok(())
    }
}
