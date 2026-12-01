//! Recording each shard's committee changes in the registry.
//!
//! Each member of the registry's committee asks, now and then, how every
//! shard the registry records went on past the epoch it records, and
//! records each change it learns, in order, as the shard's committee
//! made it.
//!
//! A change proves itself: its endorsements are a quorum of the committee
//! it follows, which the registry checks as it records it. So it takes
//! the word of any member of the shard, and of none it does not check.

use oleaph_bft::{Settled, Succession};
use oleaph_consensus::Replicated as _;
use oleaph_meta::global::{Mutation, Refusal, Registry};
use oleaph_net::{Quic, Store};
use oleaph_shard::{Applied, ShardId};
use oleaph_storage::Outcome;

use crate::charter::Committees;
use crate::client;

/// Why a member of the registry's committee did not record a shard's
/// changes.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unrecorded {
    /// The node keeps no replica of the registry.
    #[error("no replica of {0} here")]
    NoReplica(ShardId),
    /// The node is no member of the registry's committee.
    #[error("this node is no member of {0}'s committee")]
    Stranger(ShardId),
    /// What the registry holds does not read.
    #[error(transparent)]
    Refused(#[from] Refusal),
    /// The registry did not take a change, as it settled.
    #[error("the registry did not record {shard}'s change: {settled}")]
    Unsettled {
        /// The shard.
        shard: ShardId,
        /// How the change settled.
        settled: String,
    },
    /// The registry could not be asked.
    #[error(transparent)]
    Failed(#[from] oleaph_consensus::Error),
}

/// Has this node's replica of `registry` record the committee changes of
/// every shard the registry records past the epoch it records them in,
/// and returns each shard and the change's epoch it recorded.
///
/// It learns them from this node's own replica of a shard, if it keeps
/// one whose changes chain from what the registry records, as far as
/// that replica went, or else from the shard's members, which it reaches through
/// `quic` at the addresses the registry records, as `store` knows them.
///
/// # Errors
///
/// [`Unrecorded`]; what it recorded before stays recorded.
pub async fn record(
    store: &Store,
    committees: &Committees,
    quic: &Quic,
    registry: ShardId,
) -> Result<Vec<(ShardId, u64)>, Unrecorded> {
    let replica = committees
        .get(&registry)
        .ok_or(Unrecorded::NoReplica(registry))?;
    if replica.vouchers().committee().key(replica.node()).is_none() {
        return Err(Unrecorded::Stranger(registry));
    }
    let shards = replica.read(Registry::recorded_shards).await??;
    let client = client(store, quic);
    let mut recorded = Vec::new();
    for (shard, standing) in shards {
        let own = committees
            .get(&shard)
            .map(|kept| kept.successions(standing.epoch()))
            .filter(|own| Succession::chain(standing.vouchers(), standing.epoch(), own).is_ok());
        let successions = match own {
            Some(own) => own,
            None => client.successions(shard, &standing).await,
        };
        for succession in successions {
            let certificate = succession.change().clone();
            let command = Mutation::Change { shard, certificate }
                .encode()
                .map_err(|error| oleaph_consensus::Error::Failed(error.to_string().into()))?;
            let settled = replica.issue(command).await?;
            let Settled::Applied(Applied::Data(Outcome::Committed(_))) = &settled else {
                return Err(Unrecorded::Unsettled {
                    shard,
                    settled: format!("{settled:?}"),
                });
            };
            recorded.push((shard, succession.epoch().get()));
        }
    }
    Ok(recorded)
}
