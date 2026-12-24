//! How a client carries out a query that changes the graph.
//!
//! The query runs over the graph as of one moment and changes nothing: it
//! says in the end what it would change. All that it read is noted, each
//! vertex list and each key among it, and the change commits in two phases
//! only if every shard still finds the same: as if the query had run at the
//! moment it commits (`specs/edges/edges.qnt`). Otherwise it runs again, at
//! a new moment.

mod drawn;
mod noted;
mod places;

use std::collections::BTreeMap;

use lara_graph::NodeLabel;
use oleaph_gql::{Changes, Graph, RecordOf};
use oleaph_graph::{Ask, GlobalVertexId, GraphRead, Refusal, Roster};
use oleaph_shard::NamespaceId;
use oleaph_storage::{Abort, Settling, Unsettled};
use parking_lot::Mutex;

use self::noted::Noted;
use self::places::{Newcomers, Numbers, Rooms};
use super::placing::draw;
use super::{Pauses, Snapshot, answer_to, misrouted, outrun, pauses};
use crate::across::{Across, Coordinator, Ending, Transacted};
use crate::shards::{Error, Shards};

/// The graph of a namespace as of one moment, for a query to run over that
/// may change it.
///
/// It is good for one run: what the query comes to depends on all that was
/// read.
#[derive(Debug)]
pub struct Basis<'shards, S> {
    shards: &'shards S,
    namespace: NamespaceId,
    graph: Snapshot<'shards, S>,
    noted: Mutex<Noted>,
}

/// Why changes were not made.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[expect(clippy::exhaustive_enums, reason = "it may be made yet, or not")]
pub enum Unmade {
    /// Other work came first. The query may run again, at a new moment.
    #[error(transparent)]
    Outrun(Error),
    /// Running it again would not help, or may make the changes twice.
    #[error(transparent)]
    Failed(Error),
}

/// Another moment may do where a shard forgot what it held at one.
impl From<Error> for Unmade {
    fn from(error: Error) -> Self {
        if matches!(error, Error::Unsettled(Unsettled::Forgotten)) {
            Self::Outrun(error)
        } else {
            Self::Failed(error)
        }
    }
}

/// How often one query was tried: whether, when and how it is again.
#[derive(Debug)]
pub struct Tries {
    pauses: Pauses,
    settling: Settling,
}

impl Default for Tries {
    fn default() -> Self {
        Self {
            pauses: pauses(),
            settling: Settling::default(),
        }
    }
}

impl Tries {
    /// Waits for as long as to run the query again, which was `unmade`.
    ///
    /// # Errors
    ///
    /// Why it was, when it is not to run again.
    pub async fn again(&mut self, shards: &impl Shards, unmade: Unmade) -> Result<(), Error> {
        let error = match unmade {
            Unmade::Outrun(error) => error,
            Unmade::Failed(error) => return Err(error),
        };
        if matches!(error, Error::Misrouted(_)) {
            // The query may be the first to hear that its keys moved.
            let _shards = shards.refresh().await;
        }
        let pause = self.pauses.next().ok_or(error)?;
        // Others may add to the same partitions all the time.
        self.settling = Settling::Around;
        shards.pause(pause).await;
        Ok(())
    }
}

impl<'shards, S: Shards> Basis<'shards, S> {
    /// The graph of `namespace` on `shards` as it is now.
    #[must_use]
    pub fn now(shards: &'shards S, namespace: NamespaceId) -> Self {
        Self {
            shards,
            namespace,
            graph: Snapshot::now(shards, namespace),
            noted: Mutex::default(),
        }
    }

    /// Makes `changes`, which a query came to over this graph, in one
    /// transaction across the shards they and all that was read lie on: the
    /// number that each vertex it adds got, by what it goes by in
    /// `changes`. It is the query's next one of `tries`.
    ///
    /// Changes that are none depend on nothing: what a query without any
    /// found was so at its moment.
    ///
    /// # Errors
    ///
    /// [`Unmade`]. None of them is made then, unless it is
    /// [`Error::Uncertain`].
    pub async fn commit(
        &self,
        changes: &Changes,
        tries: &Tries,
    ) -> Result<BTreeMap<GlobalVertexId, GlobalVertexId>, Unmade> {
        if changes.is_empty() {
            return Ok(BTreeMap::new());
        }
        let numbers = self.place(changes, tries.settling).await?;
        let across = self.across(changes, &numbers).await;
        // The shards may have split since the query read them.
        let across =
            across.map_err(|error| misrouted(error).map_or_else(Unmade::from, Unmade::Outrun))?;
        settle(across).await?;
        Ok(numbers)
    }

    /// A transaction that makes `changes`, the vertices they add numbered as
    /// in `numbers`, if all that was read stands.
    async fn across(
        &self,
        changes: &Changes,
        numbers: &Numbers,
    ) -> Result<Across<'shards, S>, Error> {
        let noted = std::mem::take(&mut *self.noted.lock());
        let (keys, seen) = noted.into_parts()?;
        let links = drawn::links(changes, numbers, self.shards.next_txn());
        let drawn = drawn::intents(changes, numbers, &links)
            .ok_or_else(|| Error::Failed("a change to a vertex that goes".to_owned()))?;
        let drawn = drawn.having_seen(seen);
        let writes = drawn::records(changes, numbers, &links);
        let beside = keys.iter().chain(writes.iter().map(|(record, _)| record));
        let reached = drawn.reached().map(|vgps| *vgps.start());
        let reached = reached.chain(beside.map(RecordOf::vgp));
        let mut across = Coordinator::new(self.shards).begin(self.namespace);
        for (shard, at) in self.graph.starts(reached).await? {
            across.start(shard, at)?;
        }
        for record in keys {
            across.note_read(self.namespace, &record.key()).await?;
        }
        for (record, bytes) in writes {
            let key = record.key();
            match bytes {
                Some(bytes) => across.put_in(self.namespace, &key, bytes).await?,
                None => across.delete_in(self.namespace, &key).await?,
            }
        }
        across.draw_in(self.namespace, &drawn).await?;
        Ok(across)
    }

    /// The numbers that the vertices `changes` adds are to get.
    async fn place(&self, changes: &Changes, settling: Settling) -> Result<Numbers, Error> {
        let newcomers = Newcomers::of(changes);
        let drawn = draw(self.shards);
        let mut rooms = Rooms::default();
        loop {
            let sites = (self.shards, self.namespace);
            let unknown = match newcomers.place(sites, (drawn, settling), &rooms)? {
                Ok(numbers) => return Ok(numbers),
                Err(unknown) => unknown,
            };
            let reads = unknown.iter().copied().map(GraphRead::Room).collect();
            let found = self.graph.find(reads).await?;
            for (vgp, finding) in unknown.into_iter().zip(found) {
                rooms.note(vgp, &finding)?;
            }
        }
    }
}

/// Commits `across`, which holds what a query changes and read.
async fn settle<S: Shards>(across: Across<'_, S>) -> Result<(), Unmade> {
    match across.settle().await {
        Ending::Out(Transacted::Committed(_)) => Ok(()),
        Ending::Out(Transacted::Aborted) => Err(Unmade::Outrun(Error::Contended)),
        Ending::Out(Transacted::Rejected) => {
            let why = "the transaction is too large".to_owned();
            Err(Unmade::Failed(Error::Failed(why)))
        }
        Ending::Out(Transacted::Unknown) => Err(Unmade::Failed(Error::Uncertain)),
        Ending::Refused(abort) => Err(refused(abort)),
    }
}

/// What a query is to make of `abort`.
fn refused(abort: Abort) -> Unmade {
    if matches!(abort, Abort::Graph(refusal) if is_overtaken(refusal)) {
        Unmade::Outrun(Error::Contended)
    } else {
        outrun(abort).map_or_else(Unmade::Failed, Unmade::Outrun)
    }
}

/// Whether `refusal` says that the graph is not what a query read, which
/// changes nothing that is not there.
const fn is_overtaken(refusal: Refusal) -> bool {
    use oleaph_graph::Failure;

    matches!(
        refusal,
        Refusal::Unheld(_)
            | Refusal::Ghost(_)
            | Refusal::Absent
            | Refusal::Scattered(_)
            | Refusal::Failed {
                failure: Failure::Missing,
                ..
            }
    )
}

impl<S: Shards> Graph for Basis<'_, S> {
    type Error = Error;

    async fn read<A: Ask + Send + Sync>(
        &self,
        asks: &[A],
    ) -> Result<Vec<Result<A::Found, Refusal>>, Error> {
        let reads: Vec<_> = asks.iter().map(|ask| ask.read()).collect();
        let found = self.graph.find(reads.clone()).await?;
        self.noted.lock().reads(reads, &found)?;
        found.into_iter().map(answer_to::<A>).collect()
    }

    async fn records(&self, records: &[RecordOf]) -> Result<Vec<Option<Vec<u8>>>, Error> {
        self.noted.lock().records(records)?;
        let keys: Vec<_> = records.iter().map(RecordOf::key).collect();
        self.graph.values(keys).await
    }

    async fn vertices(&self, label: Option<NodeLabel>) -> Result<Vec<GlobalVertexId>, Error> {
        let pages: Vec<(Roster, Vec<GlobalVertexId>)> = self.graph.pages(label).await?;
        self.noted.lock().lists(&pages)?;
        let mut listed: Vec<_> = pages.into_iter().flat_map(|(_, page)| page).collect();
        listed.sort_unstable();
        Ok(listed)
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::NodeId;
    use oleaph_graph::{Failure, GlobalVertexId, Refusal, Vgp};
    use oleaph_storage::Abort;

    use super::{Unmade, refused};
    use crate::shards::Error;

    #[test]
    fn a_query_runs_again_when_the_graph_is_no_longer_what_it_read() {
        let vgp = Vgp::new(3);
        let vertex = GlobalVertexId::new(vgp, NodeId::new(4));
        let failed = |failure| Refusal::Failed { vgp, failure };
        for gone in [
            Refusal::Unheld(vgp),
            Refusal::Ghost(vertex),
            Refusal::Absent,
            failed(Failure::Missing),
        ] {
            let again = Unmade::Outrun(Error::Contended);
            assert_eq!(refused(Abort::Graph(gone)), again, "{gone:?}");
        }
        assert_eq!(refused(Abort::Redrawn), Unmade::Outrun(Error::Contended));
        // No moment has room for more in a partition that is full.
        let full = Abort::Graph(failed(Failure::Full));
        assert_eq!(refused(full.clone()), Unmade::Failed(Error::Refused(full)));
    }
}
