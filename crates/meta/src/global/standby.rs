//! Whom to seat in a member's place, for a node that keeps no replica of
//! the registry: it reads the registry's keys that say so from proofs
//! that the registry's committee certified, and judges as the registry
//! would.
//!
//! Every member of a shard that read the same version of the registry
//! seats the same node, by the same change, so that their endorsements of
//! it gather into one.

use std::collections::BTreeMap;

use oleaph_bft::{Change, Entries, Epoch, Track};
use oleaph_consensus::NodeId;
use oleaph_shard::ShardId;
use oleaph_storage::{Command, KvState, Span, Version, WriteBatch};

use super::registry::{Refusal, Registry, standby_spans};

/// The registry's keys that say whom to seat in a member's place: every
/// shard's standing, every node, where each listens, and the
/// requirements.
#[derive(Debug, Clone)]
pub struct Standby {
    kv: KvState,
}

impl Standby {
    /// The spans of the registry's keys it reads, each to prove apart.
    #[must_use]
    pub fn spans() -> Vec<Span> {
        standby_spans()
    }

    /// The registry's keys `entries`, read in [`Standby::spans`].
    #[must_use]
    pub fn new(entries: Entries) -> Self {
        let batch = entries
            .into_iter()
            .fold(WriteBatch::new(), |batch, (key, value)| {
                batch.put(key, value)
            });
        let mut kv = KvState::default();
        let _outcome = kv.apply(Version::new(1), Command::Kv(batch));
        Self { kv }
    }

    /// The change that hands `shard`, which decides in `epoch` and whose
    /// committee `tracks` show clearly stopped a member, on to the
    /// committee with a standby node in that member's place, in the epoch
    /// after: of the member of the least id, if a node fits.
    ///
    /// # Errors
    ///
    /// When the registry's keys do not read, or do not record the shard
    /// in `epoch`.
    pub fn change(
        &self,
        shard: ShardId,
        epoch: Epoch,
        tracks: &BTreeMap<NodeId, Track>,
    ) -> Result<Option<Change>, Refusal> {
        let standing = Registry::recorded_shards(&self.kv)?
            .remove(&shard)
            .ok_or(Refusal::Unknown(shard))?;
        if standing.epoch() != epoch {
            return Err(Refusal::Behind(shard, standing.epoch()));
        }
        let assessment = Registry::requirements(&self.kv)?.lapses().assess(tracks);
        let committee = standing.vouchers().committee();
        for stopped in assessment.stopped() {
            let Some(successor) = Registry::replacement(&self.kv, committee, *stopped)? else {
                continue;
            };
            let listening = successor.listening();
            let peers = standing
                .peers()
                .iter()
                .filter(|(member, _)| *member != stopped)
                .map(|(member, peer)| (*member, peer.clone()))
                .chain(std::iter::once((
                    listening.node(),
                    listening.peer().clone(),
                )))
                .collect();
            let next = epoch.next();
            return Ok(
                next.and_then(|after| Change::new(after, successor.committee().clone(), peers))
            );
        }
        Ok(None)
    }
}
