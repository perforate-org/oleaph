//! Reads of the graph that see every shard as of one moment, and the
//! traversals made of them.
//!
//! A traversal picks its moment once, from the clock the coordinators
//! share, and reads each hop on every shard as of it. A transaction
//! across shards commits at one moment on all of them, so the traversal
//! sees it whole or not at all, with no lock and nothing to check at the
//! end (`specs/snapshot/snapshot.qnt`). A shard whose clock is short of
//! the moment moves it on, or is waited for.

use std::collections::{BTreeMap, BTreeSet};

use futures_util::future::join_all;
use lara_graph::{Direction, EdgeLabel};
use oleaph_graph::{GlobalVertexId, Neighboring, Neighbors, Refusal, Vgp};
use oleaph_meta::Assurance;
use oleaph_shard::{NamespaceId, ShardId};
use oleaph_storage::group::Slot as KeySlot;
use oleaph_storage::{Command, Deadline, Unsettled, WriteBatch};

use super::{Direct, misrouted, pauses};
use crate::remote::{AsOf, Call, MOST_LATEST, Reply};
use crate::shards::{Error, Shards};

/// One hop of a traversal: the edges it follows from each vertex.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    label: EdgeLabel,
    direction: Direction,
}

impl Step {
    /// A hop along the edges of `label` in `direction`.
    #[must_use]
    pub const fn new(label: EdgeLabel, direction: Direction) -> Self {
        Self { label, direction }
    }

    /// The read of this hop from `vertex`.
    const fn from(self, vertex: GlobalVertexId) -> Neighbors {
        Neighbors::new(vertex, self.label, self.direction)
    }
}

/// The graph of a namespace as of one moment, whichever shards hold it.
#[derive(Debug)]
pub struct Snapshot<'shards, S> {
    direct: Direct<'shards, S>,
    namespace: NamespaceId,
    moment: Deadline,
}

/// Reads of one call, each with its place among all.
type Part = Vec<(usize, Neighbors)>;

/// Where the keys of the slot of `vgp` begin, which tells its shard.
pub(super) fn start(vgp: Vgp) -> Result<[u8; 3], Error> {
    KeySlot::new(vgp.get())
        .map(KeySlot::start)
        .ok_or_else(|| Error::Failed("a partition beyond the slots".to_owned()))
}

impl<'shards, S: Shards> Snapshot<'shards, S> {
    /// The graph of `namespace` on `shards` as it is now, on the clock
    /// the coordinators share.
    #[must_use]
    pub fn now(shards: &'shards S, namespace: NamespaceId) -> Self {
        Self {
            direct: Direct::new(shards),
            namespace,
            moment: shards.now(),
        }
    }

    /// The moment it sees the graph as of.
    #[must_use]
    pub const fn moment(&self) -> Deadline {
        self.moment
    }

    /// The vertices that `steps` lead to from `starts`, hop by hop, each
    /// once. Or why the graph read none of a vertex on the way, as a
    /// refusal.
    ///
    /// # Errors
    ///
    /// As [`Snapshot::neighbors`].
    pub async fn follow(
        &self,
        starts: impl IntoIterator<Item = GlobalVertexId> + Send,
        steps: &[Step],
    ) -> Result<Result<BTreeSet<GlobalVertexId>, Refusal>, Error> {
        let mut reached: BTreeSet<_> = starts.into_iter().collect();
        for step in steps {
            let reads: Vec<_> = reached.iter().map(|vertex| step.from(*vertex)).collect();
            let found = self.neighbors(&reads).await?;
            reached = match found.into_iter().collect::<Result<Vec<_>, _>>() {
                Ok(found) => found.into_iter().flatten().collect(),
                Err(refusal) => return Ok(Err(refusal)),
            };
        }
        Ok(Ok(reached))
    }

    /// What each of `reads` finds, in their order. It waits for what may
    /// still commit by the snapshot's moment.
    ///
    /// # Errors
    ///
    /// [`Error::Unsettled`] when a shard forgot what it held at the
    /// moment, as one does whose leader just started again, or did not
    /// come to it in time: a new snapshot may be read. [`Error::Failed`]
    /// when a vertex's partition names no slot, and as
    /// [`Direct::range`].
    pub async fn neighbors(&self, reads: &[Neighbors]) -> Result<Vec<Neighboring>, Error> {
        let mut found: BTreeMap<usize, Neighboring> = BTreeMap::new();
        let mut pauses = pauses();
        loop {
            let unread = reads
                .iter()
                .copied()
                .enumerate()
                .filter(|(place, _)| !found.contains_key(place));
            let calls = self.by_shard(unread)?;
            let asked = calls.into_iter().map(|(shard, part)| self.ask(shard, part));
            let mut waits = None;
            for part in join_all(asked).await {
                match part? {
                    Ok(part) => found.extend(part),
                    Err(error) => waits = Some(error),
                }
            }
            let Some(error) = waits else {
                return Ok(found.into_values().collect());
            };
            let Some(pause) = pauses.next() else {
                return Err(error);
            };
            self.direct.shards.pause(pause).await;
        }
    }

    /// `reads`, each with its place, by the shard that holds its vertex,
    /// at most [`MOST_LATEST`] to a call.
    fn by_shard(
        &self,
        reads: impl Iterator<Item = (usize, Neighbors)>,
    ) -> Result<Vec<(ShardId, Part)>, Error> {
        let mut shards: BTreeMap<ShardId, Part> = BTreeMap::new();
        for (place, read) in reads {
            let shard = self.direct.locate(self.namespace, &start(read.vgp())?)?;
            shards.entry(shard).or_default().push((place, read));
        }
        let mut calls = Vec::new();
        for (shard, part) in shards {
            calls.extend(part.chunks(MOST_LATEST).map(|call| (shard, call.to_vec())));
        }
        Ok(calls)
    }

    /// What `part` finds on `shard`, by place; the inner error when
    /// asking again may do.
    async fn ask(
        &self,
        shard: ShardId,
        part: Part,
    ) -> Result<Result<Vec<(usize, Neighboring)>, Error>, Error> {
        let (places, reads): (Vec<_>, Vec<_>) = part.into_iter().unzip();
        let call = Call::NeighborsAsOf(AsOf::new(self.moment, reads));
        let reply = self.direct.call(shard, call).await?;
        if let Reply::NeighborsAsOf(found) = reply {
            return if found.len() == places.len() {
                Ok(Ok(places.into_iter().zip(found).collect()))
            } else {
                Err(Error::Failed("an answer for each read".to_owned()))
            };
        }
        let error = Error::of(reply);
        if let Error::Refused(abort) = error {
            return self.direct.refused(shard, abort).await.map(Err);
        }
        if matches!(error, Error::Unsettled(Unsettled::Open { .. })) {
            self.move_on(shard).await?;
            return Ok(Err(error));
        }
        misrouted(error).map(Err)
    }

    /// Moves the clock of `shard` on with a write of nothing, if no
    /// leader does as it reads: a Byzantine fault tolerant shard has none.
    async fn move_on(&self, shard: ShardId) -> Result<(), Error> {
        match self.direct.shards.assurance(self.namespace) {
            Some(Assurance::Cft) => Ok(()),
            Some(Assurance::Bft | _) => {
                let nothing = Command::Kv(WriteBatch::new());
                let _moved = self.direct.call(shard, Call::Propose(nothing)).await?;
                Ok(())
            }
            None => Err(Error::Unmapped(self.namespace)),
        }
    }
}
