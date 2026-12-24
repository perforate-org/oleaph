//! How an index comes to be and goes, while everyone reads and writes on
//! (`specs/indexes`).
//!
//! Each step may be taken again: who makes or drops an index that someone
//! left half made or half dropped goes on with it.

use std::sync::Arc;

use futures_util::future::try_join_all;
use oleaph_client::{Basis, Direct, Moment, Shards, Snapshot, Tries, Unmade};
use oleaph_gql::{
    Carriers, Catalog, Changes, IndexChange, IndexId, Labeled, Name, Named, Numbered, Otherwise,
    Phase, Sharing, Unindexed, entries, fill, fill_edges, numbered_edges,
};
use oleaph_graph::{GlobalVertexId, Roster, Vgp};
use oleaph_shard::NamespaceId;
use oleaph_storage::group::Slot;
use oleaph_storage::{End, Limit, Order, Span, Window, WriteBatch};

use crate::catalogs::{Catalogs, Error};
use crate::unanswered::{Broken, Unanswered};

/// How many partitions or vertices one transaction marks or adds.
const EACH: usize = 512;

/// About how many bytes of entries one transaction removes.
const PAGE: u64 = 1 << 20;

/// How many transactions are under way at once.
const AT_ONCE: usize = 8;

/// How many vertices' entries are read and added in a go: enough to keep
/// [`AT_ONCE`] transactions of [`EACH`] under way.
const IN_A_GO: usize = 4096;

/// The indexes of a namespace, as they are made and dropped.
#[derive(Debug)]
pub(crate) struct Indexing<'shards, S> {
    shards: &'shards S,
    namespace: NamespaceId,
}

/// What an index is to be of: what carries a label, by a property.
type Of<'n> = (&'n Labeled, &'n Name);

/// What a roster of a shard listed.
type Listed = (Roster, Vec<GlobalVertexId>);

/// What one transaction does for an index.
#[derive(Debug, Clone, Copy)]
enum Work<'w> {
    /// Marks these partitions.
    Mark(&'w [Vgp]),
    /// Adds these vertices to the index, which is being built.
    Fill(IndexId, &'w [GlobalVertexId]),
    /// Adds these edges to it.
    Enter(IndexId, &'w [Numbered]),
}

impl<'w> Work<'w> {
    /// What `work` makes of each part of `all` that one transaction takes.
    fn each<T>(all: &'w [T], work: impl Fn(&'w [T]) -> Self) -> Vec<Self> {
        all.chunks(EACH).map(work).collect()
    }
}

impl<'shards, S: Shards> Indexing<'shards, S> {
    /// Those of `namespace` on `shards`.
    pub(crate) const fn new(shards: &'shards S, namespace: NamespaceId) -> Self {
        Self { shards, namespace }
    }

    /// Makes `change`.
    ///
    /// # Errors
    ///
    /// As [`Self::make`] and [`Self::drop`], unless it is to hold already.
    pub(crate) async fn change(&self, change: &IndexChange) -> Result<(), Unanswered> {
        let (done, otherwise) = match change {
            IndexChange::Make {
                name,
                of,
                property,
                sharing,
                otherwise,
            } => (self.make(name, (of, property), *sharing).await, otherwise),
            IndexChange::Drop {
                name,
                sharing,
                otherwise,
            } => (self.drop(name, *sharing).await, otherwise),
        };
        match (done, otherwise) {
            (
                Err(Unanswered::Catalog(Error::Unindexed(
                    Unindexed::Named(_) | Unindexed::Alike(_) | Unindexed::Unknown(_),
                ))),
                Otherwise::Holds,
            ) => Ok(()),
            (done, _) => done,
        }
    }

    /// Makes an index `name` of what `of` says by `property`. It holds all of
    /// that once this is done.
    ///
    /// # Errors
    ///
    /// [`Unanswered`]. There is no such index when something has a value that
    /// it cannot have, a [`Fault`](oleaph_gql::Fault).
    async fn make(
        &self,
        name: &Name,
        (of, property): Of<'_>,
        sharing: Sharing,
    ) -> Result<(), Unanswered> {
        let catalogs = Catalogs::new(self.shards);
        let names = [of.named(), Named::Property(property.clone())];
        let learnt = catalogs.learn(self.namespace, &names).await?;
        let (Some(carriers), Some(property)) = (of.carriers(&learnt), learnt.property(property))
        else {
            return Err(Unindexed::Unknown(name.clone()).into());
        };
        let by = (carriers, property);
        let begin = |catalog: &Catalog| Ok(catalog.index(name, by, sharing)?.0);
        let catalog = catalogs.index(self.namespace, begin).await?;
        let id = called(&catalog, name, sharing)?;
        match self.build(id, carriers, catalog).await {
            Err(Unanswered::Broken(Broken::Fault(fault))) => {
                self.end(id).await?;
                Err(Broken::Fault(fault).into())
            }
            built => built,
        }
    }

    /// Drops the index `name` and its entries.
    ///
    /// # Errors
    ///
    /// [`Unanswered`]: with [`Unindexed::Unknown`] when there is none.
    async fn drop(&self, name: &Name, sharing: Sharing) -> Result<(), Unanswered> {
        let catalog = Catalogs::new(self.shards).read(self.namespace).await?;
        self.end(called(&catalog, name, sharing)?).await
    }

    /// Adds each of `carriers` to index `id`, which `catalog` is the first to
    /// know, and has queries read it.
    async fn build(
        &self,
        id: IndexId,
        carriers: Carriers,
        catalog: Catalog,
    ) -> Result<(), Unanswered> {
        let catalog = Arc::new(catalog);
        self.mark(&catalog).await?;
        // Whoever changes something from here on keeps its entry.
        let label = match carriers {
            Carriers::Nodes(label) => Some(label),
            Carriers::Edges(_) => None,
        };
        let mut left = vec![Snapshot::<S>::roster(label)];
        while !left.is_empty() {
            let (pages, rest) = self.page(&left).await?;
            let vertices: Vec<_> = pages.into_iter().flat_map(|(_, page)| page).collect();
            for some in vertices.chunks(IN_A_GO) {
                let edges = self.edges(carriers, some).await?;
                let work = match carriers {
                    Carriers::Nodes(_) => Work::each(some, |each| Work::Fill(id, each)),
                    Carriers::Edges(_) => Work::each(&edges, |each| Work::Enter(id, each)),
                };
                self.carry_out(&work, &catalog).await?;
            }
            left = rest;
        }
        let ready = self.advance(id, Phase::Ready).await?;
        self.mark(&Arc::new(ready)).await
    }

    /// Has index `id` go, and its entries, whatever became of it so far.
    async fn end(&self, id: IndexId) -> Result<(), Unanswered> {
        for phase in [Phase::Leaving, Phase::Gone] {
            let catalog = match self.advance(id, phase).await {
                Err(Unanswered::Catalog(Error::Unindexed(Unindexed::Missing(_)))) => {
                    // Someone else dropped it as well.
                    return Ok(());
                }
                catalog => catalog?,
            };
            self.mark(&Arc::new(catalog)).await?;
        }
        self.clear(id).await?;
        let forget = |catalog: &Catalog| match catalog.forget(id) {
            Err(Unindexed::Missing(_)) => Ok(catalog.clone()),
            forgotten => forgotten,
        };
        let catalogs = Catalogs::new(self.shards);
        let _left = catalogs.index(self.namespace, forget).await?;
        Ok(())
    }

    /// The catalog in which index `id` has come to `phase`, by this or
    /// before.
    async fn advance(&self, id: IndexId, phase: Phase) -> Result<Catalog, Unanswered> {
        let advance = |catalog: &Catalog| catalog.advance(id, phase);
        let catalogs = Catalogs::new(self.shards);
        Ok(catalogs.index(self.namespace, advance).await?)
    }

    /// Marks every partition, so that nobody changes a vertex any more who
    /// does not know of `catalog`.
    async fn mark(&self, catalog: &Arc<Catalog>) -> Result<(), Unanswered> {
        let slots = Slot::FIRST.get()..=Slot::LAST.get();
        let partitions: Vec<_> = slots.map(Vgp::new).collect();
        let work = partitions.chunks(EACH).map(Work::Mark);
        self.carry_out(&work.collect::<Vec<_>>(), catalog).await
    }

    /// Removes every entry of index `id`, to which none is added any more.
    async fn clear(&self, id: IndexId) -> Result<(), Unanswered> {
        let direct = Direct::new(self.shards);
        let Some(stretch) = entries(id) else {
            return Ok(());
        };
        let mut left = Span::new(stretch.start, End::Before(stretch.end));
        while let Some(span) = left {
            let page = Window::new(span, Order::Ascending, Limit::bytes(PAGE));
            let held = direct.window(self.namespace, &page).await;
            let held = held.map_err(Broken::Unread)?;
            left = held.last().and_then(|(last, _)| page.past(last));
            let batch = held.into_iter().map(|(key, _)| key);
            let batch = batch.fold(WriteBatch::new(), WriteBatch::delete);
            if !batch.ops().is_empty() {
                let gone = direct.write(self.namespace, batch).await;
                let _at = gone.map_err(Broken::Unread)?;
            }
        }
        Ok(())
    }

    /// The next vertices that `left` list, and what lists the others.
    async fn page(&self, left: &[Roster]) -> Result<(Vec<Listed>, Vec<Roster>), Unanswered> {
        let mut tries = Tries::default();
        loop {
            let graph = Snapshot::now(self.shards, self.namespace);
            match graph.page(left).await {
                Ok(page) => return Ok(page),
                Err(error) => tries.again(self.shards, error.into()).await?,
            }
        }
    }

    /// The edges that are of `carriers` and leave `vertices`, as far as an
    /// index may tell of them.
    async fn edges(
        &self,
        carriers: Carriers,
        vertices: &[GlobalVertexId],
    ) -> Result<Vec<Numbered>, Unanswered> {
        let mut tries = Tries::default();
        loop {
            let graph = Moment::now(self.shards, self.namespace);
            match numbered_edges(&graph, carriers, vertices).await {
                Ok(edges) => return Ok(edges),
                Err(Broken::Unread(error)) => tries.again(self.shards, error.into()).await?,
                Err(other) => return Err(other.into()),
            }
        }
    }

    /// Does each of `work`, by `catalog` or a newer one.
    async fn carry_out(&self, work: &[Work<'_>], catalog: &Arc<Catalog>) -> Result<(), Unanswered> {
        for some in work.chunks(AT_ONCE) {
            let done = some.iter().map(|one| self.transact(*one, catalog));
            let _done: Vec<()> = try_join_all(done).await?;
        }
        Ok(())
    }

    /// Does `work` in one transaction, by `catalog` or a newer one.
    async fn transact(&self, work: Work<'_>, catalog: &Arc<Catalog>) -> Result<(), Unanswered> {
        let mut catalog = Arc::clone(catalog);
        let mut tries = Tries::default();
        loop {
            let basis = Basis::now(self.shards, self.namespace);
            let unmade = match changes(work, &basis, &catalog).await {
                Ok(changes) => match basis.commit(&changes, &tries).await {
                    Ok(_numbers) => return Ok(()),
                    Err(unmade) => unmade,
                },
                Err(Unanswered::Broken(Broken::Unread(error))) => error.into(),
                Err(other) => return Err(other),
            };
            if unmade == Unmade::Outdated {
                catalog = Arc::new(Catalogs::new(self.shards).read(self.namespace).await?);
            }
            tries.again(self.shards, unmade).await?;
        }
    }
}

/// What `work` changes in the graph of `basis`, by `catalog`.
async fn changes<S: Shards>(
    work: Work<'_>,
    basis: &Basis<'_, S>,
    catalog: &Catalog,
) -> Result<Changes, Unanswered> {
    match work {
        Work::Mark(partitions) => Ok(Changes::marking(catalog.mark(), partitions.iter().copied())),
        Work::Fill(id, vertices) => match catalog.building(id)? {
            Some(building) => Ok(fill(basis, building, vertices).await?),
            // Someone else built it as well.
            None => Ok(Changes::default()),
        },
        Work::Enter(id, edges) => match catalog.building(id)? {
            Some(building) => Ok(fill_edges(basis, building, edges).await?),
            None => Ok(Changes::default()),
        },
    }
}

/// The index of `catalog` called `name`.
fn called(catalog: &Catalog, name: &Name, sharing: Sharing) -> Result<IndexId, Unindexed> {
    let id = catalog.index_called(name, sharing);
    id.ok_or_else(|| Unindexed::Unknown(name.clone()))
}
