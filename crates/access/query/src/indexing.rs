//! How an index comes to be and goes, while everyone reads and writes on
//! (`specs/indexes`).
//!
//! Each step may be taken again: who makes or drops an index that someone
//! left half made or half dropped goes on with it.

use std::sync::Arc;

use futures_util::future::try_join_all;
use oleaph_client::{Basis, Direct, Moment, Shards, Snapshot, Tries, Unmade};
use oleaph_codec::Order;
use oleaph_gql::{
    By, Carriers, Catalog, Changes, Fault, Graph as _, IndexChange, IndexId, Labeled, Name, Named,
    Numbered, Otherwise, Page, Paged, Part, Phase, Refused, Rows, Sharing, Stretch, Unfit,
    Unindexed, Unsorted, Wanted, adapt, fill, fill_edges, numbered_edges,
};
use oleaph_graph::{GlobalVertexId, Roster, Vgp};
use oleaph_shard::NamespaceId;
use oleaph_storage::WriteBatch;
use oleaph_storage::group::Slot;

use crate::catalogs::{Catalogs, Error};
use crate::numbers::{Numbering, Numbers};
use crate::unanswered::{Broken, Unanswered};

/// How many partitions or vertices one transaction marks or adds.
pub(crate) const EACH: usize = 512;

/// How many entries of a stretch are looked for at once, to be removed.
const AT_A_TIME: u32 = 1024;

/// How many transactions are under way at once.
pub(crate) const AT_ONCE: usize = 8;

/// How many vertices' entries are read and added in a go: enough to keep
/// [`AT_ONCE`] transactions of [`EACH`] under way.
const IN_A_GO: usize = 4096;

/// The indexes of a namespace, as they are made and dropped.
#[derive(Debug)]
pub(crate) struct Indexing<'shards, S> {
    shards: &'shards S,
    namespace: NamespaceId,
}

/// What an index is to be of: what carries a label, by some properties.
type Of<'n> = (&'n Labeled, &'n [Wanted]);

/// What a roster of a shard listed.
type Listed = (Roster, Vec<GlobalVertexId>);

/// What one transaction does for an index.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Work<'w> {
    /// Marks these partitions.
    Mark(&'w [Vgp]),
    /// Adds these vertices to the index, which is being built.
    Fill(IndexId, &'w [GlobalVertexId]),
    /// Adds these edges to it.
    Enter(IndexId, &'w [Numbered]),
    /// Has these keep to the table of the rows beside them.
    Adapt(Rows, Part<'w>),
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
                by,
                sharing,
                otherwise,
            } => (self.make(name, (of, by), *sharing).await, otherwise),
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

    /// Makes an index `name` of what `of` says by `wanted`. It holds all of
    /// that once this is done.
    ///
    /// # Errors
    ///
    /// [`Unanswered`]. There is no such index when something has a value that
    /// it cannot have, a [`Fault`](oleaph_gql::Fault).
    async fn make(
        &self,
        name: &Name,
        (of, wanted): Of<'_>,
        sharing: Sharing,
    ) -> Result<(), Unanswered> {
        let catalogs = Catalogs::new(self.shards);
        let properties = wanted
            .iter()
            .map(|one| Named::Property(one.property.clone()));
        let names: Vec<_> = std::iter::once(of.named()).chain(properties).collect();
        let learnt = catalogs.learn(self.namespace, &names).await?;
        let by: Option<Vec<_>> = wanted.iter().map(|one| one.sorted(&learnt)).collect();
        let (Some(carriers), Some(by)) = (of.carriers(&learnt), by) else {
            return Err(Unindexed::Unknown(name.clone()).into());
        };
        let refuse = |error: Unsorted| Unfit::Refused(Refused::Unsupported(error.to_string()));
        let by = By::new(by).map_err(refuse)?;
        self.begin(name, (carriers, &by), sharing).await
    }

    /// Has only one of what carries a label have the same under some
    /// properties, `by` both, which an index `name` sees to.
    ///
    /// # Errors
    ///
    /// As [`Self::make`].
    pub(crate) async fn keep(&self, name: &Name, by: (Carriers, &By)) -> Result<(), Unanswered> {
        let catalog = Catalogs::new(self.shards).read(self.namespace).await?;
        if catalog.is_unique(by.0, by.1) {
            return Ok(());
        }
        self.begin(name, by, Sharing::One).await
    }

    /// As [`Self::make`], of `carriers`.
    async fn begin(
        &self,
        name: &Name,
        (carriers, by): (Carriers, &By),
        sharing: Sharing,
    ) -> Result<(), Unanswered> {
        let begin = |catalog: &Catalog| Ok(catalog.index(name, (carriers, by.clone()), sharing)?.0);
        let catalogs = Catalogs::new(self.shards);
        let catalog = catalogs.index(self.namespace, begin).await?;
        let id = called(&catalog, name, Some(sharing))?;
        if catalog.building(id)?.is_none() {
            // It was there without a name.
            return Ok(());
        }
        match self.build(id, carriers, catalog).await {
            Err(Unanswered::Broken(Broken::Fault(fault))) => {
                self.end(id).await?;
                Err(Broken::Fault(fault).into())
            }
            built => built,
        }
    }

    /// Drops the index `name` and its entries, unless rows are to be found by it
    /// that name others: then it goes by no name any more.
    ///
    /// # Errors
    ///
    /// [`Unanswered`]: with [`Unindexed::Unknown`] when there is none, and
    /// with [`Undeclared::Kept`](oleaph_gql::Undeclared::Kept) when a table
    /// needs it.
    async fn drop(&self, name: &Name, sharing: Option<Sharing>) -> Result<(), Unanswered> {
        let catalog = Catalogs::new(self.shards).read(self.namespace).await?;
        let id = called(&catalog, name, sharing)?;
        catalog.is_free(id)?;
        let release = |latest: &Catalog| match latest.release(id) {
            Err(Unindexed::Missing(_)) => Ok(latest.clone()),
            released => released,
        };
        let released = Catalogs::new(self.shards)
            .index(self.namespace, release)
            .await?;
        if released.building(id).is_ok() {
            // It stays for a reference.
            return Ok(());
        }
        self.end(id).await?;
        self.serve().await
    }

    /// Has an index find the rows that name others by each reference, where none
    /// does.
    ///
    /// # Errors
    ///
    /// As [`Self::make`].
    pub(crate) async fn serve(&self) -> Result<(), Unanswered> {
        let catalogs = Catalogs::new(self.shards);
        loop {
            let latest = catalogs.read(self.namespace).await?;
            let unserved = latest.unserved().into_iter().next();
            let Some((rows, reference)) = unserved.map(|(rows, one)| (rows, one.clone())) else {
                return Ok(());
            };
            let serve = |held: &Catalog| Ok(held.serve(rows, &reference)?.0);
            let catalog = catalogs.index(self.namespace, serve).await?;
            let (_, id) = catalog.serve(rows, &reference)?;
            match self.build(id, rows.carriers(), catalog).await {
                Err(Unanswered::Broken(Broken::Fault(fault))) => {
                    self.end(id).await?;
                    return Err(Broken::Fault(fault).into());
                }
                // The reference went meanwhile, and the index with it.
                Err(Unanswered::Catalog(Error::Unindexed(
                    Unindexed::Untimely(_) | Unindexed::Missing(_),
                ))) => {}
                built => built?,
            }
        }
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
            Carriers::Edges(_) | Carriers::EdgesAt(..) => None,
        };
        let mut left = vec![Snapshot::<S>::roster(label)];
        while !left.is_empty() {
            let (pages, rest) = self.page(&left).await?;
            let vertices: Vec<_> = pages.into_iter().flat_map(|(_, page)| page).collect();
            for some in vertices.chunks(IN_A_GO) {
                let edges = self.edges(carriers, some).await?;
                let enter = |each| Work::Enter(id, each);
                let work = match carriers {
                    Carriers::Nodes(_) => Work::each(some, |each| Work::Fill(id, each)),
                    Carriers::Edges(_) | Carriers::EdgesAt(..) => Work::each(&edges, enter),
                };
                self.carry_out(&work, &catalog).await?;
            }
            left = rest;
        }
        let ready = self.advance(id, Phase::Ready).await?;
        // One that nobody asked for goes where this one does as well.
        let spared = ready.spared(carriers);
        self.mark(&Arc::new(ready)).await?;
        for one in spared {
            self.end(one).await?;
        }
        Ok(())
    }

    /// Has index `id` go, and its entries, whatever became of it so far.
    pub(crate) async fn end(&self, id: IndexId) -> Result<(), Unanswered> {
        let mut stretches = Vec::new();
        for phase in [Phase::Leaving, Phase::Gone] {
            let catalog = match self.advance(id, phase).await {
                Err(Unanswered::Catalog(Error::Unindexed(Unindexed::Missing(_)))) => {
                    // Someone else dropped it as well.
                    return Ok(());
                }
                catalog => catalog?,
            };
            stretches = catalog.stretches(id);
            self.mark(&Arc::new(catalog)).await?;
        }
        self.clear(&stretches).await?;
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
    pub(crate) async fn mark(&self, catalog: &Arc<Catalog>) -> Result<(), Unanswered> {
        let slots = Slot::FIRST.get()..=Slot::LAST.get();
        let partitions: Vec<_> = slots.map(Vgp::new).collect();
        let work = partitions.chunks(EACH).map(Work::Mark);
        self.carry_out(&work.collect::<Vec<_>>(), catalog).await
    }

    /// Removes every entry in `stretches`, which are of an index to which none
    /// is added any more.
    async fn clear(&self, stretches: &[(Vgp, Stretch)]) -> Result<(), Unanswered> {
        let pages = stretches.iter().map(|(partition, stretch)| Page {
            partition: *partition,
            stretch: stretch.clone(),
            order: Order::Ascending,
            most: AT_A_TIME,
        });
        let pages: Vec<_> = pages.collect();
        for some in pages.chunks(EACH) {
            let mut left = some.to_vec();
            while !left.is_empty() {
                left = self.clear_first(left).await?;
            }
        }
        Ok(())
    }

    /// Removes the entries of `pages`, and says where there may be others.
    async fn clear_first(&self, pages: Vec<Page>) -> Result<Vec<Page>, Unanswered> {
        let found = self.paged(&pages).await?;
        let mut rest = Vec::new();
        let mut keys = Vec::new();
        for (mut page, there) in pages.into_iter().zip(found) {
            let is_full = u32::try_from(there.entries.len()) == Ok(page.most);
            if let Some((last, _)) = there.entries.last()
                && is_full
            {
                page.stretch.start.clone_from(last);
                rest.push(page);
            }
            keys.extend(there.entries.into_iter().map(|(key, _)| key));
        }
        self.remove(&keys).await?;
        Ok(rest)
    }

    /// Removes `keys`.
    pub(crate) async fn remove(&self, keys: &[Vec<u8>]) -> Result<(), Unanswered> {
        let direct = Direct::new(self.shards);
        for some in keys.chunks(EACH) {
            let batch = some.iter().cloned();
            let batch = batch.fold(WriteBatch::new(), WriteBatch::delete);
            let gone = direct.write(self.namespace, batch).await;
            let _at = gone.map_err(Broken::Unread)?;
        }
        Ok(())
    }

    /// What there is now where each of `pages` is.
    async fn paged(&self, pages: &[Page]) -> Result<Vec<Paged>, Unanswered> {
        let mut tries = Tries::default();
        loop {
            let graph = Moment::now(self.shards, self.namespace);
            match graph.paged(pages).await {
                Ok(found) => return Ok(found),
                Err(error) => tries.again(self.shards, error.into()).await?,
            }
        }
    }

    /// The next vertices that `left` list, and what lists the others.
    pub(crate) async fn page(
        &self,
        left: &[Roster],
    ) -> Result<(Vec<Listed>, Vec<Roster>), Unanswered> {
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
    pub(crate) async fn carry_out(
        &self,
        work: &[Work<'_>],
        catalog: &Arc<Catalog>,
    ) -> Result<(), Unanswered> {
        for some in work.chunks(AT_ONCE) {
            let done = some.iter().map(|one| self.transact(*one, catalog));
            let _done: Vec<()> = try_join_all(done).await?;
        }
        Ok(())
    }

    /// Does `work` in one transaction, by `catalog` or a newer one.
    async fn transact(&self, work: Work<'_>, catalog: &Arc<Catalog>) -> Result<(), Unanswered> {
        let mut catalog = Arc::clone(catalog);
        let numbers = Numbers::default();
        let mut tries = Tries::default();
        loop {
            let basis = Basis::now(self.shards, self.namespace);
            let graph = Numbering::new(self.shards, &basis, &numbers);
            let unmade = match changes(work, &graph, &catalog).await {
                Ok(changes) => match basis.commit(&changes, &tries).await {
                    Ok(_numbers) => return Ok(()),
                    Err(unmade) => unmade,
                },
                Err(Unanswered::Broken(Broken::Unread(error))) => error.into(),
                // A table that came to hold since says what some edges have.
                Err(Unanswered::Broken(Broken::Fault(Fault::Unlaid))) => Unmade::Outdated,
                Err(other) => return Err(other),
            };
            if unmade == Unmade::Outdated {
                catalog = Arc::new(Catalogs::new(self.shards).read(self.namespace).await?);
            }
            tries.again(self.shards, unmade).await?;
        }
    }
}

/// What `work` changes in `graph`, by `catalog`.
async fn changes<S: Shards>(
    work: Work<'_>,
    graph: &Numbering<'_, '_, S>,
    catalog: &Catalog,
) -> Result<Changes, Unanswered> {
    match work {
        Work::Mark(partitions) => Ok(Changes::marking(catalog.mark(), partitions.iter().copied())),
        Work::Adapt(rows, part) => {
            let adapted = adapt(graph, (catalog, rows), part).await?;
            Ok(adapted.into_changes())
        }
        Work::Fill(id, vertices) => match catalog.building(id)? {
            Some(building) => Ok(fill(graph, building, vertices).await?),
            // Someone else built it as well.
            None => Ok(Changes::default()),
        },
        Work::Enter(id, edges) => match catalog.building(id)? {
            Some(building) => Ok(fill_edges(graph, (catalog, building), edges).await?),
            None => Ok(Changes::default()),
        },
    }
}

/// The index of `catalog` called `name`.
fn called(catalog: &Catalog, name: &Name, sharing: Option<Sharing>) -> Result<IndexId, Unindexed> {
    let id = catalog.index_called(name, sharing);
    id.ok_or_else(|| Unindexed::Unknown(name.clone()))
}
