//! Changing tables and indexes while everyone reads and writes on
//! (`specs/tables`, `specs/indexes`).
//!
//! Each step may be taken again: who makes or drops something that someone
//! left half made or half dropped goes on with it.

mod halves;

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::{BoxFuture, try_join_all};
use oleaph_client::{Basis, Direct, Moment, Shards, Snapshot, Tries, Unmade};
use oleaph_codec::Order;
use oleaph_gql::{
    Carriers, Catalog, Changes, Dependents, Draft, Fault, Graph as _, IndexId, Lease, Mark,
    Numbered, Page, Paged, Part, Phase, Refused, Room, Rows, Sequence, Staying, Stretch,
    Undeclared, Unfit, Unindexed, Written, adapt, apart, clear, ends_at, ends_from, fill,
    fill_edges, numbered_edges,
};
use oleaph_graph::{Ends, GlobalVertexId, Roster, Vgp};
use oleaph_shard::SpaceId;
use oleaph_storage::WriteBatch;

use self::halves::done;
use super::{Greatest, Left, Pass, Site, Whole};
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

/// How long nothing more is cleared away of a shard for each row that went: a shard
/// keeps what was removed for those who read on at a moment before, up to so many
/// bytes, and at this pace that lasts them for some ten seconds.
const ROW: Duration = Duration::from_micros(100);

/// As [`ROW`], for each entry of an index.
const ENTRY: Duration = Duration::from_micros(40);

/// What a roster of a shard listed.
type Listed = (Roster, Vec<GlobalVertexId>);

/// Which vertices to look at.
#[derive(Debug, Clone, Copy)]
enum Whom {
    /// Each.
    All,
    /// Those that have an edge.
    Tied,
}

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
    /// Clears these away, as far as they are there for a discarded label.
    Clear(Part<'w>),
}

impl<'w> Work<'w> {
    /// What `work` makes of each part of `all` that one transaction takes.
    fn each<T>(all: &'w [T], work: impl Fn(&'w [T]) -> Self) -> Vec<Self> {
        all.chunks(EACH).map(work).collect()
    }
}

/// Which edges of some vertices are cleared away.
#[derive(Debug, Clone, Copy)]
enum Lost {
    /// Those that go with vertices that do.
    WithVertices,
    /// Those of a table that leave them.
    Of(Rows),
}

/// How much of what is left of tables and indexes is cleared away in one call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Clearing {
    /// That of a small one: whoever dropped it waits for no more.
    Some,
    /// All of it.
    All,
}

impl Clearing {
    /// How many vertices, or entries of an index, it looks at.
    const fn most(self) -> usize {
        match self {
            Self::Some => IN_A_GO,
            Self::All => usize::MAX,
        }
    }

    /// How long to rest after `gone` rows or entries went, `each` of which asks for
    /// so much: whoever waits for a few does not rest.
    fn rest(self, gone: usize, each: Duration) -> Option<Duration> {
        match self {
            Self::Some => None,
            Self::All => Some(each.saturating_mul(u32::try_from(gone).unwrap_or(u32::MAX))),
        }
    }
}

/// The first `most` vertices of `pages`, each with those of its own page.
fn first_of(pages: Vec<Listed>, most: usize) -> Vec<Vec<GlobalVertexId>> {
    let mut room = most;
    let mut first = Vec::new();
    for (_, mut page) in pages {
        page.truncate(room);
        room = room.saturating_sub(page.len());
        first.push(page);
    }
    first
}

/// What is gone of the entries of an index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cleared {
    /// There may be more.
    Some,
    /// All of them.
    All,
}

/// A space whose tables and indexes are changed as it goes on.
#[derive(Debug)]
pub(crate) struct Live<'shards, S> {
    shards: &'shards S,
    space: SpaceId,
    /// What all that is under way at once takes its memory of.
    room: Room,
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

    async fn vacate(&mut self, rows: Rows, beside: Dependents) -> Result<Left, Unanswered> {
        if beside == Dependents::Hold {
            let catalog = self.read().await?;
            self.part_with((&catalog, &BTreeSet::from([rows])), None)
                .await?;
        }
        Ok(Left::Rows)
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
            let (pages, rest) = self.page(&left, Whom::All).await?;
            let vertices: Vec<_> = pages.into_iter().flat_map(|(_, page)| page).collect();
            let found = match rows {
                Rows::Nodes(_) => {
                    let parts: Vec<_> = vertices.chunks(EACH).map(Part::Nodes).collect();
                    self.pass(rows, catalog, (pass, &parts)).await
                }
                Rows::Edges(_) => self.pass_edges(rows, catalog, (pass, &vertices)).await,
            };
            for (sequence, number) in found.map_err(|error| error.told(catalog))? {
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
            let (pages, rest) = self.page(&left, Whom::All).await?;
            let vertices: Vec<_> = pages.into_iter().flat_map(|(_, page)| page).collect();
            match carriers {
                Carriers::Nodes(_) => {
                    let work = Work::each(&vertices, |each| Work::Fill(id, each));
                    self.carry_out(&work, catalog).await?;
                }
                Carriers::Edges(_) | Carriers::EdgesAt(..) => {
                    self.enter((id, carriers), &vertices, catalog).await?;
                }
            }
            left = rest;
        }
        Ok(())
    }

    async fn end(&mut self, id: IndexId) -> Result<(), Unanswered> {
        self.end_index(id, Clearing::Some).await
    }

    async fn go_on(&mut self, sequence: Sequence, onward: Onward) -> Result<(), Unanswered> {
        numbers::go_on((self.shards, self.space), sequence, onward).await
    }

    async fn forget(&mut self, sequences: Vec<Sequence>) -> Result<(), Unanswered> {
        let keys: Vec<_> = sequences.into_iter().map(numbers::key).collect();
        self.remove(&keys, Clearing::Some).await
    }
}

impl<'shards, S: Shards> Live<'shards, S> {
    /// `space` on `shards`, where a change takes its memory of `room`.
    pub(crate) const fn new(shards: &'shards S, space: SpaceId, room: Room) -> Self {
        Self {
            shards,
            space,
            room,
        }
    }

    /// Has index `id` go: another may be called as it was at once, and it is gone for
    /// good once its entries are, as many of which are removed as `pace` says.
    async fn end_index(&mut self, id: IndexId, pace: Clearing) -> Result<(), Unanswered> {
        let mut stretches = Vec::new();
        for phase in [Phase::Leaving, Phase::Gone] {
            let onward = |held: &Catalog| held.unname(id)?.advance(id, phase);
            let catalog = match self.change(onward).await {
                Err(Unanswered::Catalog(Error::Unindexed(Unindexed::Missing(_)))) => {
                    // Someone else dropped it as well.
                    return Ok(());
                }
                catalog => catalog?,
            };
            let marked = self.mark_all(&catalog).await?;
            stretches = catalog.stretches(id, &marked);
        }
        if self.clear(&stretches, pace).await? == Cleared::Some {
            return Ok(());
        }
        let forget = |catalog: &Catalog| match catalog.forget(id) {
            Err(Unindexed::Missing(_)) => Ok(catalog.clone()),
            forgotten => forgotten,
        };
        let _left = self.change(forget).await?;
        Ok(())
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

    /// Removes the entries in `stretches`, which are of an index to which none is
    /// added any more, as far as `pace` says.
    async fn clear(
        &self,
        stretches: &[(Vgp, Stretch)],
        pace: Clearing,
    ) -> Result<Cleared, Unanswered> {
        let pages = stretches.iter().map(|(partition, stretch)| Page {
            partition: *partition,
            stretch: stretch.clone(),
            order: Order::Ascending,
            most: AT_A_TIME,
        });
        let pages: Vec<_> = pages.collect();
        let mut most = Some(pace.most());
        for some in pages.chunks(EACH) {
            let mut left = some.to_vec();
            while let (false, Some(_)) = (left.is_empty(), most) {
                let removed;
                (removed, left) = self.clear_first(left, pace).await?;
                most = most.and_then(|most| most.checked_sub(removed));
            }
        }
        Ok(most.map_or(Cleared::Some, |_| Cleared::All))
    }

    /// Removes the entries of `pages`, and says how many there were and where there
    /// may be others.
    async fn clear_first(
        &self,
        pages: Vec<Page>,
        pace: Clearing,
    ) -> Result<(usize, Vec<Page>), Unanswered> {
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
        self.remove(&keys, pace).await?;
        Ok((keys.len(), rest))
    }

    /// Removes `keys` at `pace`.
    async fn remove(&self, keys: &[Vec<u8>], pace: Clearing) -> Result<(), Unanswered> {
        let direct = Direct::new(self.shards);
        for some in keys.chunks(EACH) {
            let batch = some.iter().cloned();
            let batch = batch.fold(WriteBatch::new(), WriteBatch::delete);
            let gone = direct.write(self.space, batch).await;
            let _at = gone.map_err(Broken::Unread)?;
            self.rest(pace.rest(some.len(), ENTRY)).await;
        }
        Ok(())
    }

    /// Waits so long, if at all.
    async fn rest(&self, length: Option<Duration>) {
        if let Some(length) = length {
            self.shards.pause(length).await;
        }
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

    /// Nothing, unless some of the rows that go, as the catalog beside them says,
    /// have an edge that is in the way, also after what was `written`.
    pub(crate) async fn part_with(
        &self,
        of: (&Catalog, &BTreeSet<Rows>),
        written: Option<&Written>,
    ) -> Result<(), Unanswered> {
        let nodes = of.1.iter().filter(|rows| matches!(rows, Rows::Nodes(_)));
        let mut left: Vec<_> = nodes.map(|rows| roster::<S>(*rows)).collect();
        while let [_, ..] = left.as_slice() {
            let (pages, rest) = self.page(&left, Whom::Tied).await?;
            let vertices: Vec<_> = pages.into_iter().flat_map(|(_, page)| page).collect();
            let mut tries = Tries::default();
            loop {
                let graph = Moment::now(self.shards, self.space);
                let mut draft = written.map_or_else(
                    || Draft::of(&graph, of.0).in_room(&self.room),
                    |written| Draft::resumed(&graph, written.clone()).by(of.0),
                );
                match apart(|| draft.part_with(of, &vertices)).await {
                    Ok(()) => break,
                    Err(Broken::Unread(error)) => tries.again(self.shards, error.into()).await?,
                    Err(other) => return Err(other.into()),
                }
            }
            left = rest;
        }
        Ok(())
    }

    /// Clears away what is left of indexes that go, and what has a label that is
    /// [discarded](Catalog::discarded), as far as `pace` says. Others may be at it
    /// too.
    pub(crate) async fn clear_away(&mut self, pace: Clearing) -> Result<(), Unanswered> {
        if pace == Clearing::All {
            for id in self.read().await?.ending() {
                self.end_index(id, pace).await?;
            }
        }
        let catalog = self.read().await?;
        let gone: Vec<_> = catalog.discarded().collect();
        if gone.is_empty() {
            return Ok(());
        }
        let all = gone.iter().map(|gone| gone.rows());
        let (nodes, edges): (Vec<_>, Vec<_>) = all.partition(|rows| matches!(rows, Rows::Nodes(_)));
        let nodes: Vec<_> = nodes.into_iter().map(roster::<S>).collect();
        // Edges go with the vertices that they are at, of which there are fewer then.
        let everywhere = edges.first().map(|rows| roster::<S>(*rows));
        let everywhere = everywhere.into_iter().collect();
        let mut most = Some(pace.most());
        for (mut left, of) in [(nodes, None), (everywhere, Some(&*edges))] {
            while let (false, Some(some)) = (left.is_empty(), most) {
                let (pages, rest) = self.page(&left, Whom::All).await?;
                most = some.checked_sub(pages.iter().map(|(_, page)| page.len()).sum());
                self.clear_pages(&first_of(pages, some), of, &catalog, pace)
                    .await?;
                left = rest;
            }
        }
        if most.is_some() {
            let cleared = |held: &Catalog| Ok::<_, Undeclared>(held.cleared(&gone));
            let _latest = self.change(cleared).await?;
        }
        Ok(())
    }

    /// As [`Self::clear_each`], of several `pages` at once. Each is of another shard,
    /// and it is a shard that is to rest.
    async fn clear_pages(
        &self,
        pages: &[Vec<GlobalVertexId>],
        edges: Option<&[Rows]>,
        catalog: &Arc<Catalog>,
        pace: Clearing,
    ) -> Result<(), Unanswered> {
        for some in pages.chunks(AT_ONCE) {
            let done = some.iter().map(|page| -> BoxFuture<'_, _> {
                apart(|| self.clear_each(page, edges, catalog, pace))
            });
            let _done: Vec<()> = try_join_all(done).await?;
        }
        Ok(())
    }

    /// As [`Self::clear_at`], a part of `vertices` after another at `pace`.
    async fn clear_each(
        &self,
        vertices: &[GlobalVertexId],
        edges: Option<&[Rows]>,
        catalog: &Arc<Catalog>,
        pace: Clearing,
    ) -> Result<(), Unanswered> {
        for some in vertices.chunks(IN_A_GO) {
            let gone = self.clear_at(some, edges, catalog).await?;
            self.rest(pace.rest(gone, ROW)).await;
        }
        Ok(())
    }

    /// Clears away the edges of `edges` that leave `vertices`, or without those the
    /// vertices themselves as far as they are there for a label that is discarded in
    /// `catalog`, and what edges they have: how many of both.
    async fn clear_at(
        &self,
        vertices: &[GlobalVertexId],
        edges: Option<&[Rows]>,
        catalog: &Arc<Catalog>,
    ) -> Result<usize, Unanswered> {
        let all = [vertices];
        let clear_edges = |from: Lost| {
            done(&all, move |some| {
                apart(|| self.clear_edges(some, from, catalog))
            })
        };
        let mut gone = Vec::new();
        let Some(edges) = edges else {
            gone.extend(clear_edges(Lost::WithVertices).await?);
            let work = Work::each(vertices, |each| Work::Clear(Part::Nodes(each)));
            self.carry_out(&work, catalog).await?;
            gone.push(vertices.len());
            return Ok(gone.iter().sum());
        };
        for rows in edges {
            gone.extend(clear_edges(Lost::Of(*rows)).await?);
        }
        Ok(gone.iter().sum())
    }

    /// Clears away the edges of `vertices` that are `lost`: how many.
    async fn clear_edges(
        &self,
        vertices: &[GlobalVertexId],
        lost: Lost,
        catalog: &Arc<Catalog>,
    ) -> Result<usize, Unanswered> {
        let ends = match lost {
            Lost::WithVertices => self.ends_at(vertices, catalog).await?,
            Lost::Of(rows) => self.ends(rows, vertices).await?,
        };
        let _lease = self.taken(&ends)?;
        let work = Work::each(&ends, |each| Work::Clear(Part::Edges(each)));
        self.carry_out(&work, catalog).await?;
        Ok(ends.len())
    }

    /// Adds the edges that leave `vertices` and are of `carriers` to index `id`, which is
    /// being built in `catalog`.
    async fn enter(
        &self,
        (id, carriers): (IndexId, Carriers),
        vertices: &[GlobalVertexId],
        catalog: &Arc<Catalog>,
    ) -> Result<(), Unanswered> {
        for go in vertices.chunks(IN_A_GO) {
            let all = [go];
            let entered = done(&all, |some| {
                apart(|| self.enter_at_once((id, carriers), some, catalog))
            });
            let _entered: Vec<()> = entered.await?;
        }
        Ok(())
    }

    /// As [`Self::enter`], of as many vertices as there is memory for.
    async fn enter_at_once(
        &self,
        (id, carriers): (IndexId, Carriers),
        vertices: &[GlobalVertexId],
        catalog: &Arc<Catalog>,
    ) -> Result<(), Unanswered> {
        let edges = self.edges(carriers, vertices).await?;
        let _lease = self.taken(&edges)?;
        let work = Work::each(&edges, |each| Work::Enter(id, each));
        self.carry_out(&work, catalog).await
    }

    /// Goes through each of `parts`, of the table of `rows` in `catalog`, as `pass`
    /// says: the greatest numbers in each, where it looks at those.
    async fn pass(
        &self,
        rows: Rows,
        catalog: &Arc<Catalog>,
        (pass, parts): (Pass, &[Part<'_>]),
    ) -> Result<Vec<(Sequence, i64)>, Unanswered> {
        match pass {
            Pass::Look => self.look(rows, catalog, parts).await,
            Pass::Adapt => {
                let work = parts.iter().map(|part| Work::Adapt(rows, *part));
                self.carry_out(&work.collect::<Vec<_>>(), catalog).await?;
                Ok(Vec::new())
            }
        }
    }

    /// As [`Self::pass`], of the edges of the table that leave `vertices`.
    async fn pass_edges(
        &self,
        rows: Rows,
        catalog: &Arc<Catalog>,
        (pass, vertices): (Pass, &[GlobalVertexId]),
    ) -> Result<Vec<(Sequence, i64)>, Unanswered> {
        let mut found = Vec::new();
        for go in vertices.chunks(IN_A_GO) {
            let all = [go];
            let passed = done(&all, |some| {
                apart(|| self.pass_edges_at_once(rows, catalog, (pass, some)))
            });
            found.extend(passed.await?.into_iter().flatten());
        }
        Ok(found)
    }

    /// As [`Self::pass_edges`], of as many vertices as there is memory for.
    async fn pass_edges_at_once(
        &self,
        rows: Rows,
        catalog: &Arc<Catalog>,
        (pass, vertices): (Pass, &[GlobalVertexId]),
    ) -> Result<Vec<(Sequence, i64)>, Unanswered> {
        let ends = self.ends(rows, vertices).await?;
        let _lease = self.taken(&ends)?;
        let parts: Vec<_> = ends.chunks(EACH).map(Part::Edges).collect();
        self.pass(rows, catalog, (pass, &parts)).await
    }

    /// The memory that `all` takes, until this is dropped.
    fn taken<T>(&self, all: &[T]) -> Result<Lease, Unanswered> {
        let lease = self.room.take(size_of_val(all));
        Ok(lease.map_err(|full| Broken::Fault(full.into()))?)
    }

    /// The ends of all edges that go with those of `vertices` which are to be
    /// cleared away by `catalog`.
    async fn ends_at(
        &self,
        vertices: &[GlobalVertexId],
        catalog: &Catalog,
    ) -> Result<Vec<Ends>, Unanswered> {
        let mut tries = Tries::default();
        loop {
            let graph = Moment::now(self.shards, self.space);
            match ends_at((&graph, &self.room), catalog, vertices).await {
                Ok(ends) => return Ok(ends.into_iter().collect()),
                Err(Broken::Unread(error)) => tries.again(self.shards, error.into()).await?,
                Err(other) => return Err(other.into()),
            }
        }
    }

    /// The next vertices of `whom` that `left` list, and what lists the others.
    async fn page(
        &self,
        left: &[Roster],
        whom: Whom,
    ) -> Result<(Vec<Listed>, Vec<Roster>), Unanswered> {
        let mut tries = Tries::default();
        loop {
            let graph = Snapshot::now(self.shards, self.space);
            let page = match whom {
                Whom::All => graph.page(left).await,
                Whom::Tied => graph.tied(left).await,
            };
            match page {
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
            match numbered_edges((&graph, &self.room), carriers, vertices).await {
                Ok(edges) => return Ok(edges),
                Err(Broken::Unread(error)) => tries.again(self.shards, error.into()).await?,
                Err(other) => return Err(other.into()),
            }
        }
    }

    /// Does each of `work`, by `catalog` or a newer one.
    async fn carry_out(&self, work: &[Work<'_>], catalog: &Arc<Catalog>) -> Result<(), Unanswered> {
        for some in work.chunks(AT_ONCE) {
            // Of a type that does not say what is within: to look through all of it
            // for whether it may be sent goes deeper than the compiler does.
            let all = done(some, |one| -> BoxFuture<'_, _> {
                apart(|| self.transact(one, catalog))
            });
            let _done: Vec<()> = all.await?;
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
            let unmade = match changes(work, (&graph, &self.room), &trial.catalog).await {
                Ok((changes, _staying)) => {
                    match apart(|| basis.commit(&changes, &trial.tries)).await {
                        Ok(_numbers) => return Ok(()),
                        Err(unmade) => unmade,
                    }
                }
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
            let looked = done(some, |part| -> BoxFuture<'_, _> {
                apart(|| self.look_at(rows, catalog, part))
            });
            greatest.extend(looked.await?.into_iter().flatten());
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
            let unmade = match adapt((&graph, &self.room), (&trial.catalog, rows), part).await {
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
            match ends_from((&graph, &self.room), label, vertices).await {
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

/// What `work` changes in `graph`, by `catalog`, and the memory that this takes of
/// `room` until it is changed.
async fn changes<S: Shards>(
    work: Work<'_>,
    (graph, room): (&Numbering<'_, '_, S>, &Room),
    catalog: &Catalog,
) -> Result<(Changes, Option<Staying>), Unanswered> {
    let changes = match work {
        Work::Mark(partitions) => Changes::marking(catalog.mark(), partitions.iter().copied()),
        Work::Adapt(rows, part) => {
            let adapted = adapt((graph, room), (catalog, rows), part).await?;
            let (changes, staying) = adapted.into_changes();
            return Ok((changes, Some(staying)));
        }
        Work::Clear(part) => clear((graph, room), catalog, part).await?,
        Work::Fill(id, vertices) => match catalog.building(id)? {
            Some(building) => fill((graph, room), (catalog, building), vertices).await?,
            // Someone else built it as well.
            None => Changes::default(),
        },
        Work::Enter(id, edges) => match catalog.building(id)? {
            Some(building) => fill_edges((graph, room), (catalog, building), edges).await?,
            None => Changes::default(),
        },
    };
    Ok((changes, None))
}
