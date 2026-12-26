//! Chunks held beside the shards: handed to the nodes that are to keep them,
//! and fetched back from any that do. A chunk lives outside the shards'
//! history, so it costs no round of replication; what the history writes
//! names it.
//!
//! Which nodes these are, and which part of the chunk each keeps, is what
//! [`Seats`] says: the keepers a layout seats, a piece each, for a crash
//! fault tolerant namespace of a cluster that has enough of them; otherwise
//! the replicas of the shard that holds the object's key, the whole chunk
//! each, or, for a Byzantine fault tolerant one, the members of that shard's
//! committee, a piece each. `specs/pieces/pieces.qnt` checks that a chunk named
//! outlasts what this does while the layouts change.

use std::collections::BTreeMap;
use std::pin::pin;
use std::time::Duration;

use futures_util::future::{Either, select};
use futures_util::{StreamExt as _, stream};
use oleaph_consensus::NodeId;
use oleaph_meta::Assurance;
use oleaph_meta::keepers::Layouts;
use oleaph_meta::keepers::layout::Layout;
use oleaph_shard::{NamespaceId, Shard, ShardId};

use self::seats::Lacking;
pub use self::seats::{Audited, Seats};
pub use self::stake::Stake;
use super::Direct;
use crate::Shards;
use crate::remote::{Chunk, ChunkName, Gathered, Part, Reply, Request, Share, Sharing};
use crate::shards::Error;
use crate::shards::pauses::pauses;

mod seats;
mod stake;

/// How long a node may take over a chunk before another way is tried beside
/// it: long for one that answers, and short for who waits.
const PATIENCE: Duration = Duration::from_millis(500);

/// How many nodes are asked at once for a chunk that those that are to keep
/// it do not have.
const SOUGHT_AT_ONCE: usize = 8;

/// What asking every node for a chunk came to.
enum Sought {
    Found(Chunk),
    /// None has enough of it.
    Nowhere,
    /// The nodes that answered do not have enough of it, but one did not
    /// answer.
    Unanswered,
}

impl<S: Shards> Direct<'_, S> {
    /// Has `chunk` of `namespace`, of an object at `key`, kept by the nodes
    /// that are to: its name, once enough of them hold their parts durably
    /// for it to outlast the faults the shard of `key` tolerates. It does
    /// not wait for the rest.
    ///
    /// Of the replicas of a shard, enough are a majority, or a quorum of a
    /// Byzantine fault tolerant shard's committee; of keepers of pieces, as
    /// many as make the chunk, and as many more as a minority of the shard's
    /// replicas. When too few keepers answer, or not soon, the replicas of
    /// the shard are to keep the chunk whole, until its pieces are made.
    ///
    /// # Errors
    ///
    /// [`Error::Unmapped`] when the client knows no shard of `namespace`,
    /// or no replicas of it even once it learned afresh, and
    /// [`Error::Unheld`] when too few hold the chunk.
    pub async fn hold(
        self,
        namespace: NamespaceId,
        key: &[u8],
        chunk: &Chunk,
    ) -> Result<ChunkName, Error> {
        let name = chunk.name();
        let replicas = self.replicas(namespace, key).await?;
        let faults = replicas.faults();
        let whole = || replicas.hold(self.shards, chunk, faults);
        let Some(keepers) = self.keepers(namespace, name, Layouts::now) else {
            return whole().await.map(|()| name);
        };
        let pieces = pin!(keepers.hold(self.shards, chunk, faults));
        let instead = pin!(async {
            self.shards.pause(PATIENCE).await;
            whole().await
        });
        match select(pieces, instead).await {
            Either::Left((Ok(()), _)) | Either::Right((Ok(()), _)) => Ok(()),
            Either::Left((Err(_), _)) => whole().await,
            Either::Right((Err(_), pieces)) => pieces.await,
        }
        .map(|()| name)
    }

    /// The chunk named `name` of `namespace`, of an object at `key`, if the
    /// caller knows one, from the nodes that are to keep it, or, when they do not have enough of
    /// it, from any others that do: those that kept it before, and one whose
    /// replica left. `None` when every node answered, and they do not make
    /// it. What a node answers that is not of the chunk is passed over.
    ///
    /// Those that are to keep it and answered that they lack their part are
    /// handed it again.
    ///
    /// # Errors
    ///
    /// [`Error::Unmapped`] when the client knows no shard of `namespace`,
    /// or no replicas of it, and [`Error::Unanswered`] when those that
    /// answered do not have enough of it, and one did not answer.
    pub async fn chunk(
        self,
        namespace: NamespaceId,
        key: Option<&[u8]>,
        name: ChunkName,
    ) -> Result<Option<Chunk>, Error> {
        let (found, lacking) = self.find(namespace, key, Gathered::new(name)).await?;
        if let (Some(chunk), Some(lacking)) = (&found, lacking) {
            // One that does not take it is left for the next read.
            let _held = lacking.hand(self.shards, chunk).await;
        }
        Ok(found)
    }

    /// The part `part` of the chunk named `name` of `namespace`, of an
    /// object at `key`, for a node that is to keep it and has `own` of the
    /// chunk, which it trusts: cut from the whole if it has that, or else
    /// from the one that kept it before, or one that has the chunk whole, or
    /// else made out of other parts. `None` when every node answered, and what they have does
    /// not make it.
    ///
    /// # Errors
    ///
    /// Those of [`Direct::chunk`].
    pub async fn share(
        self,
        namespace: NamespaceId,
        (key, name): (&[u8], ChunkName),
        part: Part,
        own: Vec<Share>,
    ) -> Result<Option<Share>, Error> {
        let mut gathered = Gathered::new(name);
        let cut = |chunk: Chunk| Share::of(&chunk, [part]).pop();
        if let Some(chunk) = own.into_iter().find_map(|share| gathered.add(share)) {
            return Ok(cut(chunk));
        }
        // A copy of the whole is as near anywhere.
        if part != Part::Whole
            && let Some(before) = self.keepers(namespace, name, Layouts::before)
            && let Some(share) = before.share(self.shards, &gathered, part).await
        {
            return Ok(Some(share));
        }
        // One that has it whole cuts it.
        let replicas = self.replicas(namespace, key).await?;
        if let Some(share) = replicas.share(self.shards, &gathered, part).await {
            return Ok(Some(share));
        }
        let (found, _lacking) = self.find(namespace, Some(key), gathered).await?;
        Ok(found.and_then(cut))
    }

    /// The nodes that are to keep the chunk named `name` of `namespace`, of
    /// an object at `key`, as far as the client knows: `None` when it does
    /// not know. Without a key, only the keepers a layout seats, as they are
    /// the same for every object.
    #[must_use]
    pub fn seats(
        self,
        namespace: NamespaceId,
        key: Option<&[u8]>,
        name: ChunkName,
    ) -> Option<Seats> {
        self.keepers(namespace, name, Layouts::now).or_else(|| {
            let shard = self.shards.locate(namespace, key?)?;
            self.of_shard(namespace, shard)
        })
    }

    /// Has every node that is to keep the chunk named `name` of `namespace`,
    /// of an object at `key`, say that it read its part whole and keeps it
    /// as one held now. Those that lack theirs are handed it out of the
    /// chunk that `whole` gives, which is waited for only then. A member of
    /// a committee that is to keep a piece is not, as it would be handed the
    /// whole, maybe once it has its piece by itself.
    ///
    /// # Errors
    ///
    /// [`Error::Unmapped`] when the client does not know who is to keep it,
    /// [`Error::Unanswered`] when one of them did not say, and
    /// [`Error::Unheld`] when one lacks its part and is not handed it, or
    /// did not take it.
    pub async fn affirm(
        self,
        namespace: NamespaceId,
        (key, name): (&[u8], ChunkName),
        whole: impl Future<Output = Option<Chunk>>,
    ) -> Result<(), Error> {
        let seats = match self.keepers(namespace, name, Layouts::now) {
            Some(keepers) => keepers,
            None => self.replicas(namespace, key).await?,
        };
        let lacking = seats.lacking(self.shards, name).await?;
        if lacking.is_empty() {
            return Ok(());
        }
        let given = if seats.cut_their_own() {
            None
        } else {
            whole.await
        };
        let Some(chunk) = given else {
            return Err(lacking.unheld(&seats));
        };
        lacking.hand(self.shards, &chunk).await
    }

    /// Has `node`, one of `seats`, show that it has its part of the chunk that
    /// `own` is of, by a leaf of it that `draw` picks, which the node must not
    /// know before: `None` when it is to keep none, or `own`, which the asker
    /// trusts, does not tell what its part hashes to, as a piece of another
    /// code does not.
    ///
    /// A node that has the part answers with next to nothing sent, but reads
    /// it whole. One that lies can make the leaf out of those that others
    /// show it, so of such this finds only what does not care to.
    pub async fn audit(
        self,
        seats: &Seats,
        own: &[Share],
        (node, draw): (NodeId, u64),
    ) -> Option<Audited> {
        seats.audit(self.shards, own, (node, draw)).await
    }

    /// The chunk of `namespace` that `gathered` is of, of an object at `key`,
    /// if the caller knows one, made with what that has already, as
    /// [`Direct::chunk`] gives it, and those that are to keep it and said that
    /// they lack their part, if the client knows who is to.
    async fn find(
        self,
        namespace: NamespaceId,
        key: Option<&[u8]>,
        mut gathered: Gathered,
    ) -> Result<(Option<Chunk>, Option<Lacking>), Error> {
        let name = gathered.name();
        let mut seats = Vec::new();
        seats.extend(self.keepers(namespace, name, Layouts::now));
        seats.extend(self.keepers(namespace, name, Layouts::before));
        let mut lacking = None;
        for keepers in seats {
            let (found, lack) = keepers.gather(self.shards, &mut gathered).await;
            let _lacking = lacking.get_or_insert(lack);
            if found.is_some() {
                return Ok((found, lacking));
            }
        }
        if let Some(key) = key {
            let replicas = self.replicas(namespace, key).await?;
            let (found, lack) = replicas.gather(self.shards, &mut gathered).await;
            let _lacking = lacking.get_or_insert(lack);
            if found.is_some() {
                return Ok((found, lacking));
            }
        }
        match self.everywhere(namespace, &mut gathered).await {
            Sought::Found(chunk) => Ok((Some(chunk), lacking)),
            // If none of those that are to keep it said that it lacks it,
            // one that was not asked, as it is not known, may have it.
            Sought::Nowhere if !lacking.as_ref().is_some_and(Lacking::is_empty) => {
                Ok((None, lacking))
            }
            Sought::Nowhere | Sought::Unanswered => Err(Error::Unanswered),
        }
    }

    /// Asks every node this client knows for whatever it has of the chunk
    /// that `gathered` is of: one that is not to keep it any more may be the
    /// only one that has it still.
    async fn everywhere(self, namespace: NamespaceId, gathered: &mut Gathered) -> Sought {
        let any = Sharing::Any(gathered.name());
        let nodes = self.shards.nodes();
        // One that knows no node yet cannot tell.
        let mut sought = if nodes.is_empty() {
            Sought::Unanswered
        } else {
            Sought::Nowhere
        };
        let mut answers = stream::iter(nodes)
            .map(|node| {
                self.shards
                    .ask_one(node, Request::Share(namespace, any.clone()))
            })
            .buffer_unordered(SOUGHT_AT_ONCE);
        while let Some(answer) = answers.next().await {
            let given = match answer {
                Some(Reply::Shares(given)) => given,
                // One that keeps no chunks says so.
                Some(Reply::NoReplica) => Vec::new(),
                Some(_) | None => {
                    sought = Sought::Unanswered;
                    Vec::new()
                }
            };
            if let Some(chunk) = given.into_iter().find_map(|share| gathered.add(share)) {
                return Sought::Found(chunk);
            }
        }
        sought
    }

    /// What has the node `me` keep chunks of each namespace with one of
    /// `shards`, as far as the client knows, and of each of `kept`, which it
    /// keeps chunks of already.
    #[must_use]
    pub fn stakes(
        self,
        me: NodeId,
        shards: Vec<Shard>,
        kept: Vec<NamespaceId>,
    ) -> BTreeMap<NamespaceId, Stake> {
        let layouts = self.shards.layouts();
        let is_seated = layouts
            .now()
            .is_some_and(|now| now.shares().contains_key(&me));
        let layout = |namespace| {
            let version = self.may_seat_keepers(namespace).then(|| layouts.version());
            version.unwrap_or_default()
        };
        let new = |namespace| Stake::new(BTreeMap::new(), layout(namespace));
        let mut stakes: BTreeMap<_, _> = kept.into_iter().map(|id| (id, new(id))).collect();
        for shard in shards {
            let namespace = shard.namespace();
            let holders = self.shards.holders(shard.id());
            if let Some(holders) = holders.filter(|holders| holders.contains(&me)) {
                let stake = stakes.entry(namespace).or_insert_with(|| new(namespace));
                stake.hold(shard.id(), holders);
            } else if is_seated && layout(namespace) > 0 {
                let _stake = stakes.entry(namespace).or_insert_with(|| new(namespace));
            }
        }
        stakes
    }

    /// Whether nodes that hold no shard of `namespace` may keep its chunks:
    /// where it is crash fault tolerant, as a keeper is trusted not to lie.
    fn may_seat_keepers(self, namespace: NamespaceId) -> bool {
        self.shards.assurance(namespace) == Some(Assurance::Cft)
    }

    /// The keepers that `layout` of the cluster's layouts seats for the
    /// chunk named `name` of `namespace`: `None` when there is none, or the
    /// namespace may have none.
    fn keepers(
        self,
        namespace: NamespaceId,
        name: ChunkName,
        layout: fn(&Layouts) -> Option<&Layout>,
    ) -> Option<Seats> {
        if !self.may_seat_keepers(namespace) {
            return None;
        }
        let layouts = self.shards.layouts();
        Some(Seats::of_keepers(namespace, layout(&layouts)?, name))
    }

    /// Those of `namespace` that hold `shard`, as far as the client knows.
    fn of_shard(self, namespace: NamespaceId, shard: ShardId) -> Option<Seats> {
        let nodes = self.shards.holders(shard)?;
        Seats::of_shard(shard, self.shards.assurance(namespace)?, nodes)
    }

    /// The replicas of the shard that holds `key` of `namespace`: as the
    /// client knows them, or, when it knows none, as it learns afresh. A
    /// young cluster, such as one that is brought back what another lost,
    /// tells of a shard some seconds before it tells of who holds it.
    async fn replicas(self, namespace: NamespaceId, key: &[u8]) -> Result<Seats, Error> {
        let shard = self.locate(namespace, key)?;
        let mut pauses = pauses();
        loop {
            if let Some(replicas) = self.of_shard(namespace, shard) {
                return Ok(replicas);
            }
            let Some(pause) = pauses.next() else {
                return Err(Error::Unmapped(namespace));
            };
            self.shards.pause(pause).await;
            let _shards = self.shards.refresh().await;
        }
    }
}

#[cfg(test)]
mod tests;
