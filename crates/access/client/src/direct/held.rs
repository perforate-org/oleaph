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
use crate::shards::pauses::pauses;
use crate::shards::{Error, Sought};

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
    /// `key` of `namespace` keep, from the first that holds it, or, when
    /// none does, from any other node that has it still, as one whose
    /// replica left: `None` when every node answered that it has none. A
    /// node that answers with other bytes than the name's is passed over.
    /// The replicas that answered that they lack it are handed it again,
    /// so a replica that missed it, or lost it, holds it once more.
    ///
    /// # Errors
    ///
    /// [`Error::Unmapped`] when the client knows no shard of `namespace`,
    /// or no replicas of it, and [`Error::Unanswered`] when none that
    /// answered has it, and one did not answer.
    pub async fn chunk(
        self,
        namespace: NamespaceId,
        key: &[u8],
        name: ChunkName,
    ) -> Result<Option<Chunk>, Error> {
        let shard = self.locate(namespace, key)?;
        let holders = self.holders(namespace, shard).await?;
        let mut lacking = BTreeSet::new();
        let mut found = None;
        for node in turned(&holders, name) {
            match self.shards.call_on(shard, node, Call::Chunk(name)).await {
                Some(Reply::Chunk(Some(chunk))) if chunk.name() == name => {
                    found = Some(chunk);
                    break;
                }
                Some(Reply::Chunk(_)) => {
                    let _new = lacking.insert(node);
                }
                Some(_) | None => {}
            }
        }
        let lacking = Lacking {
            shard,
            nodes: lacking,
        };
        let sought = match found {
            Some(chunk) => Sought::Found(chunk),
            // A holder that gave no answer for the shard is asked again, as
            // one that may have it still.
            None => self.shards.elsewhere(namespace, name, &lacking.nodes).await,
        };
        match sought {
            Sought::Found(chunk) => {
                // One that does not take it is left for the next read.
                let _held = self.hand(&lacking, &chunk).await;
                Ok(Some(chunk))
            }
            Sought::Nowhere if !lacking.nodes.is_empty() => Ok(None),
            Sought::Nowhere | Sought::Unanswered => Err(Error::Unanswered),
        }
    }

    /// The replicas of the shard that holds `key` of `namespace` that lack
    /// the chunk named `name`, once every other one said that it read it
    /// whole and keeps it as one held now.
    ///
    /// # Errors
    ///
    /// [`Error::Unmapped`] when the client knows no shard of `namespace`,
    /// or no replicas of it, and [`Error::Unanswered`] when a replica did
    /// not say.
    pub async fn lacking(
        self,
        namespace: NamespaceId,
        key: &[u8],
        name: ChunkName,
    ) -> Result<Lacking, Error> {
        let shard = self.locate(namespace, key)?;
        let holders = self.holders(namespace, shard).await?;
        let mut asked: FuturesUnordered<_> = holders
            .iter()
            .map(|node| async move {
                let said = self.shards.call_on(shard, *node, Call::Affirm(name)).await;
                (*node, said)
            })
            .collect();
        let mut nodes = BTreeSet::new();
        while let Some((node, said)) = asked.next().await {
            match said {
                Some(Reply::Held(held)) if held == name => {}
                Some(Reply::Chunk(None)) => {
                    let _new = nodes.insert(node);
                }
                Some(_) | None => return Err(Error::Unanswered),
            }
        }
        Ok(Lacking { shard, nodes })
    }

    /// Hands `chunk` to every replica that is `lacking` it.
    ///
    /// # Errors
    ///
    /// [`Error::Unheld`] when one did not take it.
    pub async fn hand(self, lacking: &Lacking, chunk: &Chunk) -> Result<(), Error> {
        let handed: FuturesUnordered<_> = lacking
            .nodes
            .iter()
            .map(|node| {
                let hold = Call::Hold(chunk.clone());
                self.shards.call_on(lacking.shard, *node, hold)
            })
            .collect();
        let name = chunk.name();
        let replies: Vec<Option<Reply>> = handed.collect().await;
        let holds =
            |reply: &&Option<Reply>| matches!(reply, Some(Reply::Held(held)) if *held == name);
        let held = replies.iter().filter(holds).count();
        if held == replies.len() {
            Ok(())
        } else {
            Err(Error::Unheld {
                held,
                needed: replies.len(),
            })
        }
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

/// The replicas of a shard that said that they lack a chunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lacking {
    shard: ShardId,
    nodes: BTreeSet<NodeId>,
}

impl Lacking {
    /// Whether every replica has the chunk.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }
}

/// `holders` in the order the chunk named `name` is asked of them: each
/// is the first for some chunks, so that they share the reads out.
fn turned(holders: &BTreeSet<NodeId>, name: ChunkName) -> Vec<NodeId> {
    let mut turned: Vec<NodeId> = holders.iter().copied().collect();
    let [first, ..] = name.as_bytes();
    if let Some(start) = usize::from(*first).checked_rem(turned.len()) {
        turned.rotate_left(start);
    }
    turned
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
    use std::collections::{BTreeMap, BTreeSet};

    use futures_util::FutureExt as _;
    use oleaph_consensus::NodeId;
    use oleaph_meta::Assurance;
    use oleaph_shard::{NamespaceId, Shard, ShardId};
    use oleaph_storage::{Deadline, TxnId};
    use parking_lot::Mutex;

    use super::{enough, turned};
    use crate::Direct;
    use crate::remote::{Call, Chunk, ChunkName, Reply};
    use crate::shards::{Error, Shards, Sought};

    const HERE: NamespaceId = NamespaceId::DEFAULT;

    /// What a replica makes of the chunks it is asked for.
    #[derive(Debug, Clone)]
    enum Keeper {
        Has(Chunk),
        Lacks,
        /// It lacks them, and takes none.
        Full,
        /// It is not known to hold the shard any more, or not yet.
        Left,
        Down,
    }

    /// Replicas of one shard, and what the other nodes have.
    #[derive(Debug)]
    struct Keepers {
        replicas: Mutex<BTreeMap<NodeId, Keeper>>,
        others: Sought,
        /// Which nodes were left out when the others were asked.
        spared: Mutex<Option<BTreeSet<NodeId>>>,
    }

    impl Keepers {
        fn new(keepers: impl IntoIterator<Item = Keeper>, others: Sought) -> Self {
            let ids = (1..).map(NodeId::new);
            Self {
                replicas: Mutex::new(ids.zip(keepers).collect()),
                others,
                spared: Mutex::default(),
            }
        }

        /// The replicas that have the chunk named `name`.
        fn having(&self, name: ChunkName) -> Vec<u64> {
            let has =
                |keeper: &Keeper| matches!(keeper, Keeper::Has(chunk) if chunk.name() == name);
            let replicas = self.replicas.lock().clone();
            let having = replicas.into_iter().filter(|(_, keeper)| has(keeper));
            having.map(|(id, _)| id.get()).collect()
        }

        fn chunk(&self, name: ChunkName) -> Result<Option<Chunk>, Error> {
            let asked = Direct::new(self).chunk(HERE, b"k", name);
            asked.now_or_never().unwrap()
        }

        fn lacking(&self, name: ChunkName) -> Result<super::Lacking, Error> {
            let asked = Direct::new(self).lacking(HERE, b"k", name);
            asked.now_or_never().unwrap()
        }
    }

    impl Shards for Keepers {
        fn locate(&self, _namespace: NamespaceId, _key: &[u8]) -> Option<ShardId> {
            Some(ShardId::FIRST)
        }

        fn assurance(&self, _namespace: NamespaceId) -> Option<Assurance> {
            Some(Assurance::Cft)
        }

        async fn refresh(&self) -> Vec<Shard> {
            Vec::new()
        }

        async fn call(&self, _shard: ShardId, _call: Call) -> Option<Reply> {
            None
        }

        fn now(&self) -> Deadline {
            Deadline::from_millis(1)
        }

        fn next_txn(&self) -> TxnId {
            TxnId::new(1)
        }

        fn holders(&self, _shard: ShardId) -> Option<BTreeSet<NodeId>> {
            Some(self.replicas.lock().keys().copied().collect())
        }

        async fn call_on(&self, _shard: ShardId, node: NodeId, call: Call) -> Option<Reply> {
            let keeper = self.replicas.lock().get(&node).cloned()?;
            Some(match (keeper, call) {
                (Keeper::Down, _) => return None,
                (Keeper::Left | Keeper::Full, Call::Hold(_)) | (Keeper::Left, _) => {
                    Reply::NoReplica
                }
                (_, Call::Hold(chunk)) => {
                    let name = chunk.name();
                    let _before = self.replicas.lock().insert(node, Keeper::Has(chunk));
                    Reply::Held(name)
                }
                (Keeper::Has(chunk), Call::Affirm(_)) => Reply::Held(chunk.name()),
                (Keeper::Has(chunk), _) => Reply::Chunk(Some(chunk)),
                (Keeper::Lacks | Keeper::Full, _) => Reply::Chunk(None),
            })
        }

        async fn elsewhere(
            &self,
            _namespace: NamespaceId,
            _name: ChunkName,
            asked: &BTreeSet<NodeId>,
        ) -> Sought {
            *self.spared.lock() = Some(asked.clone());
            self.others.clone()
        }
    }

    fn chunk(byte: u8) -> Chunk {
        Chunk::new(vec![byte; 10]).unwrap()
    }

    #[test]
    fn a_read_hands_the_chunk_to_the_replicas_that_lack_it() {
        let wanted = chunk(1);
        let name = wanted.name();
        let lacking = [Keeper::Lacks, Keeper::Has(chunk(2)), Keeper::Down];
        let all = lacking.into_iter().chain([Keeper::Has(wanted.clone())]);
        // The one that has it is asked last, or the others are not told of.
        for turn in 0..4 {
            let mut keepers: Vec<Keeper> = all.clone().collect();
            keepers.rotate_left(turn);
            let world = Keepers::new(keepers, Sought::Nowhere);
            assert_eq!(world.chunk(name), Ok(Some(wanted.clone())));
            assert_eq!(*world.spared.lock(), None, "a replica had it");
        }
        let order = turned(&(1..=2).map(NodeId::new).collect(), name);
        let last = order.last().copied();
        let world = Keepers::new([Keeper::Lacks, Keeper::Lacks], Sought::Nowhere);
        let _lacked = world
            .replicas
            .lock()
            .insert(last.unwrap(), Keeper::Has(wanted));
        let _got = world.chunk(name).unwrap();
        assert_eq!(world.having(name), [1, 2], "handed on");
    }

    #[test]
    fn a_chunk_no_replica_has_is_asked_of_the_other_nodes() {
        let wanted = chunk(1);
        let name = wanted.name();
        let keepers = || [Keeper::Lacks, Keeper::Left, Keeper::Down];
        let world = Keepers::new(keepers(), Sought::Found(wanted.clone()));
        assert_eq!(world.chunk(name), Ok(Some(wanted)));
        let spared = world.spared.lock().take();
        let first = BTreeSet::from([NodeId::new(1)]);
        assert_eq!(spared, Some(first), "all but the one that lacks it");
        assert_eq!(world.having(name), [1], "handed to the one that lacked it");
        let nowhere = Keepers::new(keepers(), Sought::Nowhere);
        assert_eq!(nowhere.chunk(name), Ok(None), "nowhere");
        let perhaps = Keepers::new(keepers(), Sought::Unanswered);
        assert_eq!(perhaps.chunk(name), Err(Error::Unanswered), "perhaps");
        let silent = Keepers::new([Keeper::Left, Keeper::Down], Sought::Nowhere);
        assert_eq!(
            silent.chunk(name),
            Err(Error::Unanswered),
            "no replica said"
        );
    }

    #[test]
    fn the_replicas_that_lack_a_chunk_are_told_once_all_said() {
        let wanted = chunk(1);
        let name = wanted.name();
        let has = || Keeper::Has(wanted.clone());
        let world = Keepers::new([has(), Keeper::Lacks, has()], Sought::Nowhere);
        let lacking = world.lacking(name).unwrap();
        assert!(!lacking.is_empty());
        let handed = Direct::new(&world).hand(&lacking, &wanted);
        assert_eq!(handed.now_or_never(), Some(Ok(())));
        assert_eq!(world.having(name), [1, 2, 3]);
        assert!(world.lacking(name).unwrap().is_empty(), "none any more");
        for unsaid in [Keeper::Down, Keeper::Left, Keeper::Has(chunk(2))] {
            let silent = Keepers::new([has(), unsaid], Sought::Nowhere);
            assert_eq!(silent.lacking(name), Err(Error::Unanswered));
        }
    }

    #[test]
    fn a_chunk_is_handed_only_once_every_replica_that_lacks_it_took_it() {
        let wanted = chunk(1);
        let world = Keepers::new([Keeper::Lacks, Keeper::Full], Sought::Nowhere);
        let lacking = world.lacking(wanted.name()).unwrap();
        let handed = Direct::new(&world).hand(&lacking, &wanted);
        let unheld = Error::Unheld { held: 1, needed: 2 };
        assert_eq!(handed.now_or_never(), Some(Err(unheld)));
    }

    #[test]
    fn the_holders_take_turns_to_be_asked_first() {
        let holders: BTreeSet<_> = [1, 2, 3].map(NodeId::new).into();
        let order = |first: u8| {
            let mut hash = [0; 32];
            hash[0] = first;
            turned(&holders, ChunkName::from_bytes(hash))
        };
        assert_eq!(order(0), [1, 2, 3].map(NodeId::new));
        assert_eq!(order(4), [2, 3, 1].map(NodeId::new));
        assert_eq!(turned(&BTreeSet::new(), ChunkName::of(b"c")), []);
    }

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
