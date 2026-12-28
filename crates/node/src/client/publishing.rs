//! Putting versions of apps for the CI jobs that ask the node to, over HTTP.

use std::sync::Arc;

use oleaph_client::{Client, Shards as _};
use oleaph_jobs::PublisherId;
use oleaph_meta::{Meta, MetaError, Publication, Published, SpaceName, Standing};
use oleaph_net::{Inbox, Near, Quic, Replica, Wall};
use oleaph_objects::{Catalog, Keys, Store};
use oleaph_publish::Ledger;
use oleaph_shard::ShardId;
use oleaph_storage::{AppName, Editions};

/// The meta shard's records, as the node reaches its leader.
#[derive(Debug)]
pub struct Records {
    inbox: Inbox,
    quic: Quic,
    client: Arc<Client<Near, Wall>>,
}

impl Records {
    /// Those that the replica of the meta shard in `inbox` knows the leader
    /// of, which is asked over `quic`, and the spaces that `client` reaches.
    #[must_use]
    pub const fn new(inbox: Inbox, quic: Quic, client: Arc<Client<Near, Wall>>) -> Self {
        Self {
            inbox,
            quic,
            client,
        }
    }

    /// The node's replica of the meta shard.
    fn meta(&self) -> Result<Arc<Replica>, MetaError> {
        self.inbox.replica(ShardId::META).ok_or(MetaError::NoLeader)
    }
}

impl Ledger for Records {
    async fn standing(
        &self,
        space: SpaceName,
        id: PublisherId,
    ) -> Result<Option<Standing>, MetaError> {
        let meta = self.meta()?;
        Meta::new(&meta, &self.quic).standing(space, id).await
    }

    async fn publish(
        &self,
        space: SpaceName,
        publication: Publication,
    ) -> Result<Published, MetaError> {
        let meta = self.meta()?;
        Meta::new(&meta, &self.quic)
            .publish(space, publication)
            .await
    }

    fn catalog(&self, space: &SpaceName) -> Option<Catalog<impl Store>> {
        let space = self.client.space(space)?;
        // What a bucket lacks is sent: it has to tell of all it has now.
        Some(Catalog::new(Keys::current(&self.client, space)))
    }

    fn editions(&self, space: &SpaceName, app: &AppName) -> Option<Editions> {
        let (kept, _) = self.client.installed(self.client.space(space)?, app)?;
        Some(kept)
    }
}
