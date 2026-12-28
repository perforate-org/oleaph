//! The other spaces that a daemon has to do with.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use oleaph_client::{Client, Direct, Error, Shards as _, Signer};
use oleaph_crypto::SigningKey;
use oleaph_join::resolve;
use oleaph_lenticel::{Abroad, DaemonName, Senders};
use oleaph_meta::{Assurance, SpaceName};
use oleaph_net::{Endpoint, Quic, Wall};
use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::{Deadline, Dispatch, Mailed, OutcallId};
use tokio::io::AsyncWriteExt as _;
use tokio::runtime::Handle;

use crate::NodeError;
use crate::args::platform::Askers;
use crate::args::{Callee, Resident};
use crate::client::look;

/// How a runner reaches the cluster.
pub(super) type Joined = Client<Quic, Wall>;

/// The other spaces whose apps a daemon's program calls, or that ask
/// something of it, as a client reaches them that signs as the daemon.
pub(super) struct Elsewhere {
    client: Arc<Joined>,
    key: SigningKey,
    spaces: BTreeMap<SpaceName, SpaceId>,
}

impl Elsewhere {
    /// The spaces besides its own that `resident` has to do with.
    pub(super) fn of(resident: &Resident) -> BTreeSet<&SpaceName> {
        let called = resident.apps().filter_map(Callee::space);
        let askers = resident.work().askers().into_iter();
        called.chain(askers.flat_map(Askers::others)).collect()
    }

    /// Reaches the spaces called `names`, at `endpoint`, as the daemon of
    /// `resident`, whose key is `key`.
    ///
    /// # Errors
    ///
    /// When there is no such space, or it is no BFT one, whose members check
    /// who signed a call.
    pub(super) async fn reach(
        resident: &Resident,
        names: BTreeSet<&SpaceName>,
        (endpoint, key): (&Endpoint, SigningKey),
    ) -> Result<Self, NodeError> {
        let signer = Signer::key(key.clone());
        // Whoever controls those spaces lets it in by that.
        let said = format!("{} signs as {}\n", resident.daemon(), signer.sender());
        tokio::io::stderr().write_all(said.as_bytes()).await?;
        let entry = resident.joining().entry();
        let client = Arc::new(entry.speaking_as(endpoint, signer).await?);
        let mut spaces = BTreeMap::new();
        for name in names {
            let space = resolve(&client, name).await?;
            if client.assurance(space) != Some(Assurance::Bft) {
                return Err(NodeError::Unguarded(name.clone()));
            }
            let _new = spaces.insert(name.clone(), space);
        }
        Ok(Self {
            client,
            key,
            spaces,
        })
    }

    /// The space `name`, whose apps the daemon calls.
    pub(super) fn called(&self, name: &SpaceName) -> Option<Abroad<Joined>> {
        let space = (*self.spaces.get(name)?, name.as_str());
        let (client, key) = (Arc::clone(&self.client), self.key.clone());
        Some(Abroad::new(client, space, key, Handle::current()))
    }

    /// The space `name`, whose apps ask something of `daemon`.
    pub(super) fn asking(&self, name: &SpaceName, daemon: &DaemonName) -> Option<Asking> {
        Some(Asking {
            client: Arc::clone(&self.client),
            space: *self.spaces.get(name)?,
            daemon: daemon.clone(),
        })
    }

    /// Follows where the spaces' shards are, for good.
    pub(super) async fn follow(&self) {
        look(&self.client, |_| {}).await;
    }
}

/// A space whose apps ask something of a daemon.
pub(super) struct Asking {
    client: Arc<Joined>,
    space: SpaceId,
    daemon: DaemonName,
}

impl Senders for Asking {
    fn shards(&self) -> Vec<ShardId> {
        let shards = self.client.shards().into_iter();
        let its = shards.filter(|shard| shard.space() == self.space);
        its.map(|shard| shard.id()).collect()
    }

    async fn mails(&self, shard: ShardId, after: Option<OutcallId>) -> Vec<(OutcallId, Dispatch)> {
        self.client.mails(shard, &self.daemon, after).await
    }

    async fn tell(&self, mailed: Mailed) -> Result<(), Error> {
        let direct = Direct::new(&*self.client);
        direct.hand_back(self.space, &mailed).await
    }

    fn now(&self) -> Deadline {
        self.client.now()
    }
}
