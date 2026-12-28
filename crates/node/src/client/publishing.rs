//! Putting versions of apps for the CI jobs that ask the node to, over HTTP.

use std::sync::Arc;

use oleaph_jobs::PublisherId;
use oleaph_meta::{Meta, MetaError, Publication, Published, SpaceName, Standing};
use oleaph_net::{Inbox, Quic, Replica};
use oleaph_publish::Ledger;
use oleaph_shard::ShardId;

/// The meta shard's records, as the node reaches its leader.
#[derive(Debug)]
pub struct Records {
    inbox: Inbox,
    quic: Quic,
}

impl Records {
    /// Those that the replica of the meta shard in `inbox` knows the leader
    /// of, which is asked over `quic`.
    #[must_use]
    pub const fn new(inbox: Inbox, quic: Quic) -> Self {
        Self { inbox, quic }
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
}
