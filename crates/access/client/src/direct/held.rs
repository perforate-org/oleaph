//! Chunks held beside a shard: handed to its replicas, and fetched back
//! from any that holds them. A chunk lives outside the shard's history,
//! so it costs no round of replication; what the history writes names it.

use std::collections::BTreeSet;

use futures_util::StreamExt as _;
use futures_util::stream::FuturesUnordered;
use oleaph_consensus::{NodeId, Tolerance};
use oleaph_meta::Assurance;
use oleaph_shard::{NamespaceId, ShardId};

use super::Direct;
use crate::Shards;
use crate::remote::{Call, Chunk, ChunkName, Reply};
use crate::shards::Error;
use crate::shards::pauses::pauses;

impl<S: Shards> Direct<'_, S> {
    /// Has the replicas of the shard that holds `key` of `namespace` keep
    /// `chunk`: its name, once enough of them hold it durably for it to
    /// outlast the faults the shard tolerates. A majority of a crash
    /// fault tolerant shard's replicas, a quorum of a Byzantine fault
    /// tolerant shard's committee. It does not wait for the rest.
    ///
    /// # Errors
    ///
    /// [`Error::Unmapped`] when the client knows no shard of `namespace`,
    /// or no replicas of it even once it learned afresh, and
    /// [`Error::Unheld`] when too few hold the
    /// chunk.
    pub async fn hold(
        self,
        namespace: NamespaceId,
        key: &[u8],
        chunk: &Chunk,
    ) -> Result<ChunkName, Error> {
        let shard = self.locate(namespace, key)?;
        let assurance = self
            .shards
            .assurance(namespace)
            .ok_or(Error::Unmapped(namespace))?;
        let holders = self.holders(namespace, shard).await?;
        let needed = enough(assurance, holders.len());
        let name = chunk.name();
        let mut asked: FuturesUnordered<_> = holders
            .iter()
            .map(|node| self.shards.call_on(shard, *node, Call::Hold(chunk.clone())))
            .collect();
        let mut held = 0_usize;
        while held < needed {
            let Some(reply) = asked.next().await else {
                return Err(Error::Unheld { held, needed });
            };
            if matches!(reply, Some(Reply::Held(holds)) if holds == name) {
                held = held.saturating_add(1);
            }
        }
        Ok(name)
    }

    /// The chunk named `name` that the replicas of the shard that holds
    /// `key` of `namespace` keep, from the first that holds it, or `None`
    /// when every one that answered holds none. A replica that answers
    /// with other bytes than the name's is passed over. The replicas
    /// asked before it that lacked it are handed it again, so a replica
    /// that missed it, or lost it, holds it once more.
    ///
    /// # Errors
    ///
    /// [`Error::Unmapped`] when the client knows no shard of `namespace`,
    /// or no replicas of it, and [`Error::Unanswered`] when none answered.
    pub async fn chunk(
        self,
        namespace: NamespaceId,
        key: &[u8],
        name: ChunkName,
    ) -> Result<Option<Chunk>, Error> {
        let shard = self.locate(namespace, key)?;
        let holders = self.holders(namespace, shard).await?;
        let mut lacking = Vec::new();
        for node in holders {
            match self.shards.call_on(shard, node, Call::Chunk(name)).await {
                Some(Reply::Chunk(Some(chunk))) if chunk.name() == name => {
                    self.repair(shard, &lacking, &chunk).await;
                    return Ok(Some(chunk));
                }
                Some(Reply::Chunk(_)) => lacking.push(node),
                Some(_) | None => {}
            }
        }
        if lacking.is_empty() {
            Err(Error::Unanswered)
        } else {
            Ok(None)
        }
    }

    /// Hands `chunk` to the replicas of `shard` on `lacking`, which
    /// answered they hold none; a replica that does not take it is left
    /// as it is, for the next read to find.
    async fn repair(self, shard: ShardId, lacking: &[NodeId], chunk: &Chunk) {
        let handed: FuturesUnordered<_> = lacking
            .iter()
            .map(|node| self.shards.call_on(shard, *node, Call::Hold(chunk.clone())))
            .collect();
        let _replies: Vec<Option<Reply>> = handed.collect().await;
    }

    /// The nodes that hold a replica of `shard`, of `namespace`: as the
    /// client knows them, or, when it knows none, as it learns afresh. A
    /// young cluster, such as one that is brought back what another lost,
    /// tells of a shard some seconds before it tells of who holds it.
    async fn holders(
        self,
        namespace: NamespaceId,
        shard: ShardId,
    ) -> Result<BTreeSet<NodeId>, Error> {
        let mut pauses = pauses();
        loop {
            let known = self.shards.holders(shard);
            if let Some(holders) = known.filter(|holders| !holders.is_empty()) {
                return Ok(holders);
            }
            let Some(pause) = pauses.next() else {
                return Err(Error::Unmapped(namespace));
            };
            self.shards.pause(pause).await;
            let _shards = self.shards.refresh().await;
        }
    }
}

/// How many of `replicas` replicas must hold a chunk for it to outlast
/// the faults a shard kept as `assurance` says tolerates.
fn enough(assurance: Assurance, replicas: usize) -> usize {
    match assurance {
        Assurance::Cft => replicas.div_euclid(2).saturating_add(1),
        Assurance::Bft | _ => Tolerance::of(replicas).map_or(replicas, Tolerance::quorum),
    }
}

#[cfg(test)]
mod tests {
    use oleaph_meta::Assurance;

    use super::enough;

    #[test]
    fn a_majority_holds_a_crash_fault_tolerant_chunk() {
        assert_eq!(enough(Assurance::Cft, 1), 1, "one of one");
        assert_eq!(enough(Assurance::Cft, 3), 2, "two of three");
        assert_eq!(enough(Assurance::Cft, 4), 3, "three of four");
        assert_eq!(enough(Assurance::Cft, 5), 3, "three of five");
    }

    #[test]
    fn a_quorum_holds_a_byzantine_fault_tolerant_chunk() {
        assert_eq!(enough(Assurance::Bft, 1), 1, "one of one");
        assert_eq!(enough(Assurance::Bft, 4), 3, "three of four");
        assert_eq!(enough(Assurance::Bft, 7), 5, "five of seven");
        assert_eq!(enough(Assurance::Bft, 6), 5, "five of six");
    }
}
