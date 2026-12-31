//! Changing tables and indexes while everyone reads and writes on
//! (`specs/tables`, `specs/indexes`).
//!
//! Each step may be taken again: who makes or drops something that someone
//! left half made or half dropped goes on with it.

use std::borrow::Cow;
use std::sync::Arc;

use futures_util::future::try_join_all;
use oleaph_client::{Basis, Direct, Moment, Shards, Snapshot, Tries, Unmade};
use oleaph_codec::Order;
use oleaph_gql::{
    Carriers, Catalog, Changes, Dependents, Fault, Graph as _, IndexId, Mark, Numbered, Page,
    Paged, Part, Phase, Refused, Rows, Sequence, Stretch, Undeclared, Unfit, Unindexed, adapt,
    ends_from, fill, fill_edges, numbered_edges,
};
use oleaph_graph::{Ends, GlobalVertexId, Roster, Vgp};
use oleaph_shard::SpaceId;
use oleaph_storage::WriteBatch;

use super::{Greatest, Pass, Site, Whole};
use crate::catalogs::{Catalogs, Error};
use crate::numbers::{self, Numbering, Numbers, Onward};
use crate::unanswered::{Broken, Unanswered};

/// How many partitions or vertices one transaction marks or adds.
const EACH: usize = 512;

/// How many entries of a stretch are looked for at once, to be removed.
const AT_A_TIME: u32 = 1024;

/// How many transactions are under way at once.
const AT_ONCE: usize = 8;

/// How many vertices' entries are read and added in a go: enough to keep
/// [`AT_ONCE`] transactions of [`EACH`] under way.
const IN_A_GO: usize = 4096;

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

/// A space whose tables and indexes are changed as it goes on.
#[derive(Debug)]
pub(crate) struct Live<'shards, S> {
    shards: &'shards S,
    space: SpaceId,
}

impl<S: Shards> Site for Live<'_, S> {
    async fn read(&mut self) -> Result<Arc<Catalog>, Unanswered> {
        let catalog = Catalogs::new(self.shards).read(self.space).await?;
        Ok(Arc::new(catalog))
    }

    async fn change<E: Send>(
        &mut self,
        change: impl Fn(&Catalog) -> Result<Catalog, E> + Send + Sync,
    ) -> Result<Arc<Catalog>, Unanswered>
    where
        Error: From<E>,
    {
        let catalogs = Catalogs::new(self.shards);
        Ok(Arc::new(catalogs.change(self.space, change).await?))
    }

    async fn mark(&mut self, catalog: &Arc<Catalog>) -> Result<(), Unanswered> {
        let _marked = self.mark_all(catalog).await?;
        Ok(())
    }

    async fn tell(&mut self, catalog: &Arc<Catalog>) -> Result<(), Unanswered> {
        self.carry_out(&[Work::Mark(&[Mark::READ])], catalog).await
    }

    async fn vacate(&mut self, rows: Rows, _beside: Dependents) -> Result<(), Unanswered> {
        let mut left = vec![roster::<S>(rows)];
        while !left.is_empty() {
            let (pages, rest) = self.page(&left).await?;
            let vertices: Vec<_> = pages.into_iter().flat_map(|(_, page)| page).collect();
            let is_some = match rows {
                Rows::Nodes(_) => !vertices.is_empty(),
                Rows::Edges(_) => !self.ends(rows, &vertices).await?.is_empty(),
            };
            if is_some {
                let name = self.read().await?.called(rows);
                return Err(Undeclared::Occupied(name).into());
            }
            left = rest;
        }
        Ok(())
    }

    /// It is never asked to: whoever wants that has a transaction for it.
    async fn whole(&mut self, _work: Whole) -> Result<(), Unanswered> {
        let alone = "this outside of a transaction".to_owned();
        Err(Unfit::from(Refused::Unsupported(alone)).into())
    }

    async fn each(
        &mut self,
        rows: Rows,
        catalog: &Arc<Catalog>,
        pass: Pass,
    ) -> Result<Greatest, Unanswered> {
        let mut greatest = Greatest::new();
        let mut left = vec![roster::<S>(rows)];
        while !left.is_empty() {
            let (pages, rest) = self.page(&left).await?;
            let vertices: Vec<_> = pages.into_iter().flat_map(|(_, page)| page).collect();
            let ends = match rows {
                Rows::Nodes(_) => Vec::new(),
                Rows::Edges(_) => self.ends(rows, &vertices).await?,
            };
            let parts: Vec<_> = match rows {
                Rows::Nodes(_) => vertices.chunks(EACH).map(Part::Nodes).collect(),
                Rows::Edges(_) => ends.chunks(EACH).map(Part::Edges).collect(),
            };
            let done = match pass {
                Pass::Look => self.look(rows, catalog, &parts).await,
                Pass::Adapt => {
                    let work = parts.into_iter().map(|part| Work::Adapt(rows, part));
                    self.carry_out(&work.collect::<Vec<_>>(), catalog)
                        .await
                        .map(|()| Vec::new())
                }
            };
            for (sequence, number) in done.map_err(|error| error.told(catalog))? {
                let most = greatest.entry(sequence).or_insert(number);
                *most = sequence
                    .last_of([number, *most].into_iter())
                    .unwrap_or(number);
            }
            left = rest;
        }
        Ok(greatest)
    }

    async fn fill(
        &mut self,
        (id, carriers): (IndexId, Carriers),
        catalog: &Arc<Catalog>,
    ) -> Result<(), Unanswered> {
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
                self.carry_out(&work, catalog).await?;
            }
            left = rest;
        }
        Ok(())
    }

    async fn end(&mut self, id: IndexId) -> Result<(), Unanswered> {
        let mut stretches = Vec::new();
        for phase in [Phase::Leaving, Phase::Gone] {
            let catalog = match self.change(|held: &Catalog| held.advance(id, phase)).await {
                Err(Unanswered::Catalog(Error::Unindexed(Unindexed::Missing(_)))) => {
                    // Someone else dropped it as well.
                    return Ok(());
                }
                catalog => catalog?,
            };
            let marked = self.mark_all(&catalog).await?;
            stretches = catalog.stretches(id, &marked);
        }
        self.clear(&stretches).await?;
        let forget = |catalog: &Catalog| match catalog.forget(id) {
            Err(Unindexed::Missing(_)) => Ok(catalog.clone()),
            forgotten => forgotten,
        };
        let _left = self.change(forget).await?;
        Ok(())
    }

    async fn go_on(&mut self, sequence: Sequence, onward: Onward) -> Result<(), Unanswered> {
        numbers::go_on((self.shards, self.space), sequence, onward).await
    }

    async fn forget(&mut self, sequences: Vec<Sequence>) -> Result<(), Unanswered> {
        let keys: Vec<_> = sequences.into_iter().map(numbers::key).collect();
        self.remove(&keys).await
    }
}

impl<'shards, S: Shards> Live<'shards, S> {
    /// `space` on `shards`.
    pub(crate) const fn new(shards: &'shards S, space: SpaceId) -> Self {
        Self { shards, space }
    }

    /// Marks every partition that has something, so that nobody changes a
    /// vertex any more who does not know of `catalog`: which they are. The
    /// first change to another is made only by the newest catalog.
    async fn mark_all(&self, catalog: &Arc<Catalog>) -> Result<Vec<Vgp>, Unanswered> {
        let mut partitions = self.partitions().await?;
        partitions.push(Mark::READ);
        self.carry_out(&Work::each(&partitions, Work::Mark), catalog)
            .await?;
        Ok(partitions)
    }

    /// The partitions of the graph that have something.
    async fn partitions(&self) -> Result<Vec<Vgp>, Unanswered> {
        let mut tries = Tries::default();
        loop {
            let graph = Snapshot::now(self.shards, self.space);
            match graph.partitions().await {
                Ok(partitions) => return Ok(partitions),
                Err(error) => tries.again(self.shards, error.into()).await?,
            }
        }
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
    async fn remove(&self, keys: &[Vec<u8>]) -> Result<(), Unanswered> {
        let direct = Direct::new(self.shards);
        for some in keys.chunks(EACH) {
            let batch = some.iter().cloned();
            let batch = batch.fold(WriteBatch::new(), WriteBatch::delete);
            let gone = direct.write(self.space, batch).await;
            let _at = gone.map_err(Broken::Unread)?;
        }
        Ok(())
    }

    /// What there is now where each of `pages` is.
    async fn paged(&self, pages: &[Page]) -> Result<Vec<Paged>, Unanswered> {
        let mut tries = Tries::default();
        loop {
            let graph = Moment::now(self.shards, self.space);
            match graph.paged(pages).await {
                Ok(found) => return Ok(found),
                Err(error) => tries.again(self.shards, error.into()).await?,
            }
        }
    }

    /// The next vertices that `left` list, and what lists the others.
    async fn page(&self, left: &[Roster]) -> Result<(Vec<Listed>, Vec<Roster>), Unanswered> {
        let mut tries = Tries::default();
        loop {
            let graph = Snapshot::now(self.shards, self.space);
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
            let graph = Moment::now(self.shards, self.space);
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
        let mut trial = Trial::by(catalog);
        let numbers = Numbers::none();
        loop {
            let basis = Basis::now(self.shards, self.space);
            let graph = Numbering::new(self.shards, &basis, &numbers);
            let unmade = match changes(work, &graph, &trial.catalog).await {
                Ok(changes) => match basis.commit(&changes, &trial.tries).await {
                    Ok(_numbers) => return Ok(()),
                    Err(unmade) => unmade,
                },
                Err(Unanswered::Broken(broken)) => unmade(broken)?,
                Err(other) => return Err(other),
            };
            trial = trial.again(self, unmade).await?;
        }
    }

    /// The greatest numbers in each of `parts`, all of which can keep to the
    /// table of `rows`.
    async fn look(
        &self,
        rows: Rows,
        catalog: &Catalog,
        parts: &[Part<'_>],
    ) -> Result<Vec<(Sequence, i64)>, Unanswered> {
        let mut greatest = Vec::new();
        for some in parts.chunks(AT_ONCE) {
            let looked = some.iter().map(|part| self.look_at(rows, catalog, *part));
            greatest.extend(try_join_all(looked).await?.into_iter().flatten());
        }
        Ok(greatest)
    }

    /// As [`Self::look`], of one part.
    async fn look_at(
        &self,
        rows: Rows,
        catalog: &Catalog,
        part: Part<'_>,
    ) -> Result<Greatest, Unanswered> {
        // Other indexes may have come since, or tables that have columns with
        // the vertices themselves.
        let mut trial = Trial::by(catalog);
        loop {
            let graph = Moment::now(self.shards, self.space);
            let unmade = match adapt(&graph, (&trial.catalog, rows), part).await {
                Ok(adapted) => return Ok(adapted.greatest().clone()),
                Err(broken) => unmade(broken)?,
            };
            trial = trial.again(self, unmade).await?;
        }
    }

    /// The ends of the edges of the table of `rows` that leave `vertices`.
    async fn ends(&self, rows: Rows, vertices: &[GlobalVertexId]) -> Result<Vec<Ends>, Unanswered> {
        let Rows::Edges(label) = rows else {
            return Ok(Vec::new());
        };
        let mut tries = Tries::default();
        loop {
            let graph = Moment::now(self.shards, self.space);
            match ends_from(&graph, label, vertices).await {
                Ok(ends) => return Ok(ends.into_iter().collect()),
                Err(Broken::Unread(error)) => tries.again(self.shards, error.into()).await?,
                Err(other) => return Err(other.into()),
            }
        }
    }
}

/// How something is tried until it is done.
struct Trial<'c> {
    /// The catalog it goes by.
    catalog: Cow<'c, Catalog>,
    tries: Tries,
}

impl<'c> Trial<'c> {
    /// The first, by `catalog`.
    fn by(catalog: &'c Catalog) -> Self {
        Self {
            catalog: Cow::Borrowed(catalog),
            tries: Tries::default(),
        }
    }

    /// The next, since this came to be `unmade` on `live`: by the newest
    /// catalog if this one is outdated.
    async fn again<S: Shards>(
        mut self,
        live: &Live<'_, S>,
        unmade: Unmade,
    ) -> Result<Self, Unanswered> {
        if unmade == Unmade::Outdated {
            let newest = Catalogs::new(live.shards).read(live.space).await?;
            self.catalog = Cow::Owned(newest);
        }
        let again = self.tries.again(live.shards, unmade).await;
        again.map_err(|why| Unanswered::from(why).told(&self.catalog))?;
        Ok(self)
    }
}

/// Why something that `broken` stopped may be done again, if it may.
fn unmade(broken: Broken) -> Result<Unmade, Unanswered> {
    if let Broken::Unread(error) = broken {
        Ok(error.into())
    } else if matches!(broken, Broken::Fault(Fault::Unlaid)) {
        // What came since says what some vertices and edges have.
        Ok(Unmade::Outdated)
    } else {
        Err(broken.into())
    }
}

/// What lists the vertices that `rows` are, or may leave.
const fn roster<S: Shards>(rows: Rows) -> Roster {
    Snapshot::<S>::roster(match rows {
        Rows::Nodes(label) => Some(label),
        Rows::Edges(_) => None,
    })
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
            Some(building) => Ok(fill(graph, (catalog, building), vertices).await?),
            // Someone else built it as well.
            None => Ok(Changes::default()),
        },
        Work::Enter(id, edges) => match catalog.building(id)? {
            Some(building) => Ok(fill_edges(graph, (catalog, building), edges).await?),
            None => Ok(Changes::default()),
        },
    }
}
