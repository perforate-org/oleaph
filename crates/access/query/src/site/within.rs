//! Changing tables and indexes in a transaction with other queries, which
//! nobody sees before the end.
//!
//! The transaction goes by a catalog of its own from the first such change on.
//! What is there keeps to that one before the next query runs, as if somebody
//! had changed it by hand, and the catalog changes with the rows in the end.
//! Whoever changes something by an older one has to hear of the new one then,
//! unless nothing that they know of is concerned: so every partition that has
//! something is marked, or none (`specs/tables`, `specs/indexes`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use oleaph_client::{Basis, Shards, Tries, Unmade};
use oleaph_gql::{
    Carriers, Catalog, Changes, Dependents, Draft, Fault, Graph, IndexId, Mark, Phase, Recounting,
    Renaming, Room, Rows, Sequence, Sharing, Undeclared, Unindexed, Whereabouts, Written, apart,
    recalls, remade,
};
use oleaph_storage::group;

use super::live::{Clearing, Live};
use super::{Greatest, Left, Pass, Site, Whole};
use crate::catalogs::{Error, kept};
use crate::grants::Regranted;
use crate::numbers::{Counts, Looked, Numbering, Onward, key};
use crate::unanswered::{Broken, Unanswered};

/// The catalog of a transaction that changes it.
#[derive(Debug, Clone)]
pub(crate) struct Own {
    /// As it was when the transaction began.
    base: Arc<Catalog>,
    latest: Arc<Catalog>,
    /// The indexes that go once the transaction came to pass.
    ending: BTreeSet<IndexId>,
    /// The sequences that may be gone then.
    dropped: Vec<Sequence>,
    /// Who may do what from then on.
    grants: Regranted,
}

impl Own {
    /// That of a transaction over `basis`, which changed nothing of it yet.
    pub(crate) async fn of<S: Shards>(basis: &Basis<'_, S>) -> Result<Self, Unanswered> {
        let held = basis.value(&group::catalog()).await;
        let held = held.map_err(Broken::Unread)?;
        let base = Arc::new(kept(held.as_deref()).map_err(Error::from)?);
        Ok(Self {
            latest: Arc::clone(&base),
            base,
            ending: BTreeSet::new(),
            dropped: Vec::new(),
            grants: Regranted::default(),
        })
    }

    /// Who may do what once it comes to pass.
    pub(crate) const fn grants(&self) -> &Regranted {
        &self.grants
    }

    /// The same, to be changed.
    pub(crate) const fn grants_mut(&mut self) -> &mut Regranted {
        &mut self.grants
    }

    /// It as it is now.
    pub(crate) const fn latest(&self) -> &Arc<Catalog> {
        &self.latest
    }

    /// Why a query by it has no answer that `broken` stopped, in its names. If
    /// it met what a newer one says than there was when the transaction began,
    /// that is to be begun anew.
    pub(crate) fn told(&self, broken: Broken) -> Unanswered {
        if matches!(broken, Broken::Fault(Fault::Unlaid)) {
            Unmade::Outdated.into()
        } else {
            Unanswered::from(broken).told(&self.latest)
        }
    }

    /// `graph`, which goes on from `counts` to number the rows of the tables
    /// that the transaction made.
    pub(crate) fn counting<'a, 'shards, S: Shards>(
        &self,
        graph: Numbering<'a, 'shards, S>,
        counts: Counts,
    ) -> Numbering<'a, 'shards, S> {
        graph.counting(Arc::clone(&self.base), counts)
    }

    /// Makes `change` to it.
    pub(crate) fn change<E>(
        &mut self,
        change: impl FnOnce(&Catalog) -> Result<Catalog, E>,
    ) -> Result<Arc<Catalog>, Unanswered>
    where
        Error: From<E>,
    {
        let next = change(&self.latest).map_err(Error::from)?;
        if next != *self.latest {
            self.grants.recall(recalls(&self.latest, &next));
            self.latest = Arc::new(next);
        }
        Ok(Arc::clone(&self.latest))
    }

    /// Has `changes`, those of the transaction over `basis`, change it as well,
    /// with the `counts` of its new tables, and be made only if nobody else
    /// changed it.
    async fn beside<S: Shards>(
        &self,
        basis: &Basis<'_, S>,
        counts: &Counts,
        changes: &mut Changes,
    ) -> Result<(), Unanswered> {
        basis.rely(&group::catalog()).map_err(Broken::Unread)?;
        // A sequence may begin anew, and nothing else change.
        let kept = counts.kept(&self.latest);
        let kept = kept.map(|(key, count)| (key, Some(count)));
        changes.beside.extend(kept);
        if self.latest == self.base {
            return Ok(());
        }
        let bytes = self.latest.encode().map_err(Error::from)?;
        changes.beside.push((group::catalog(), Some(bytes)));
        let mark = self.latest.marked_after(&self.base);
        let mark = mark.map(|mark| (group::newest_mark(), Some(mark.encode())));
        changes.beside.extend(mark);
        // One that is there by itself is where it is kept.
        let new = self.latest.sequences_without(&self.base);
        let new = new.filter(|sequence| sequence.is_kept() && !counts.has(*sequence));
        let begun = |sequence| (key(sequence), Some(b"0".to_vec()));
        changes.beside.extend(new.map(begun));
        let gone = self.base.sequences_without(&self.latest);
        let gone = gone.filter(Sequence::is_kept);
        let gone = gone.map(|sequence| (key(sequence), None));
        changes.beside.extend(gone);
        changes.mark = self.latest.mark();
        if self.latest.concerns(&self.base) {
            let partitions = basis.partitions().await.map_err(Broken::Unread)?;
            changes.marked.extend(partitions);
        }
        // Queries find by the new indexes once this one is marked.
        changes.marked.push(Mark::READ);
        Ok(())
    }

    /// Does what could not be done before the transaction came to pass, in
    /// `live`, its space.
    async fn finish<S: Shards>(self, mut live: Live<'_, S>) -> Result<(), Unanswered> {
        for id in self.ending {
            live.end(id).await?;
        }
        // Whoever goes on clears away what this leaves.
        let _cleared = live.clear_away(Clearing::Some).await;
        let latest = self.latest;
        let mut dropped = self.dropped;
        dropped.retain(|sequence| latest.sequence_told(&sequence.name()).is_none());
        live.forget(dropped).await
    }

    /// Where what has the label of `rows` may be.
    fn extent(&self, rows: Rows) -> Whereabouts {
        if self.base.has(rows) {
            Whereabouts::Graph
        } else {
            Whereabouts::Written
        }
    }
}

/// A space as a transaction changes it.
#[derive(Debug)]
pub(crate) struct Within<'a, 'shards, S> {
    graph: Numbering<'a, 'shards, S>,
    written: Written,
    own: Own,
}

impl<'a, 'shards, S: Shards> Within<'a, 'shards, S> {
    /// That of `graph`, of which `written` is changed so far, whose catalog is
    /// `own`, and whose new tables have rows by `counts`.
    pub(crate) fn new(
        graph: Numbering<'a, 'shards, S>,
        (written, own, counts): (Written, Own, Counts),
    ) -> Self {
        Self {
            graph: own.counting(graph, counts),
            written,
            own,
        }
    }

    /// That of `graph`, of which nothing is changed, whose catalog is `own`, and
    /// which takes its memory of `room`.
    pub(crate) fn begun(graph: Numbering<'a, 'shards, S>, own: Own, room: &Room) -> Self {
        let draft = Draft::of(&graph, own.latest()).in_room(room);
        let written = draft.into_written();
        Self::new(graph, (written, own, Counts::default()))
    }

    /// What is changed of it now, its catalog, and how far it counted.
    pub(crate) fn into_parts(self) -> (Written, Own, Counts) {
        (self.written, self.own, self.graph.into_counts())
    }

    /// Makes all that is changed of it, over `basis`, unless something else is
    /// there by now after `tries`; and in `live`, the same space, what
    /// could not be done before.
    pub(crate) async fn commit(
        self,
        (basis, tries): (&Basis<'_, S>, Tries),
        live: Live<'_, S>,
    ) -> Result<(), Unanswered> {
        let Self {
            graph,
            written,
            own,
        } = self;
        let mut draft = Draft::resumed(&graph, written).by(own.latest());
        let _staying = draft.staying();
        let concluded = apart(|| draft.conclude()).await;
        let mut changes = concluded.map_err(|broken| own.told(broken))?;
        let counts = graph.counts();
        own.beside(basis, &counts, &mut changes).await?;
        own.grants.beside(basis, &mut changes).await?;
        // Whoever changes tables seldom asks again, and others may write to the
        // same partitions all the time.
        let made = apart(|| basis.insist(&changes, tries)).await;
        made.map_err(|unmade| Unanswered::from(unmade).told(&own.latest))?;
        graph.leave(&counts);
        // All of it came to pass. Indexes that are left half dropped are as
        // those of whoever stopped while dropping them.
        let _finished = apart(|| own.finish(live)).await;
        Ok(())
    }

    /// Has something be called as `renaming` says, and what rows have and what
    /// numbers them go with it. What had the name before without being declared
    /// goes without one, which nothing may be of then.
    async fn rename(&mut self, renaming: &Renaming) -> Result<(), Unanswered> {
        let held = Arc::clone(&self.own.latest);
        for (rows, name) in renaming.displaced(&held)? {
            if self.is_occupied(rows).await? {
                return Err(Undeclared::Occupied(name).into());
            }
        }
        let moving = renaming.moving(&held)?;
        let next = renaming.done(&held)?;
        let extent = moving.map(|moving| (moving, self.own.extent(moving.rows())));
        let mut draft = self.draft(&self.graph);
        let recalled = apart(|| draft.recall(&next, extent)).await;
        recalled.map_err(|broken| self.own.told(broken))?;
        self.written = draft.into_written();
        let now = self.own.change(|_| Ok::<_, Undeclared>(next))?;
        let sequences = moving.and_then(|moving| moving.sequences([&held, &now]));
        if let Some(numbered) = sequences {
            self.graph.hand_on(numbered, Ok).await?;
            let [before, _] = numbered;
            self.own.dropped.push(before);
        }
        Ok(())
    }

    /// Has none of `tables` have a row. The rows of those that others know are
    /// not looked at but for what is in the way of them, as `beside` says.
    async fn empty(
        &mut self,
        tables: BTreeSet<Rows>,
        beside: Dependents,
    ) -> Result<(), Unanswered> {
        let extents = tables.into_iter().map(|rows| (rows, self.own.extent(rows)));
        let (known, own): (BTreeMap<_, _>, BTreeMap<_, _>) =
            extents.partition(|(_, extent)| *extent == Whereabouts::Graph);
        if !own.is_empty() {
            let mut draft = self.draft(&self.graph);
            let emptied = apart(|| draft.empty(&own, beside)).await;
            emptied.map_err(|broken| self.own.told(broken))?;
            self.written = draft.into_written();
        }
        let known: BTreeSet<_> = known.into_keys().collect();
        self.part_with(&known, beside).await?;
        let (next, numbered) = remade::<Error>(&self.own.latest, &known)?;
        let latest = self.own.change(|_| Ok::<_, Undeclared>(next))?;
        let gone = known.iter().flat_map(|rows| latest.leaving(*rows));
        self.own.ending.extend(gone);
        for [before, after] in numbered {
            self.graph.hand_on([before, after], Ok).await?;
            self.own.dropped.push(before);
        }
        Ok(())
    }

    /// Nothing, unless an edge is in the way of the rows of `going`, which `beside`
    /// says.
    async fn part_with(
        &self,
        going: &BTreeSet<Rows>,
        beside: Dependents,
    ) -> Result<(), Unanswered> {
        if beside == Dependents::Go {
            return Ok(());
        }
        // Nobody has to look again: an edge that comes until the end goes too.
        let (shards, space) = self.graph.home();
        let live = Live::new(shards, space, self.written.room());
        let latest = Arc::clone(&self.own.latest);
        live.part_with((&latest, going), Some(&self.written)).await
    }

    /// Whether anything has the label of `rows`.
    async fn is_occupied(&mut self, rows: Rows) -> Result<bool, Unanswered> {
        let extent = self.own.extent(rows);
        let mut draft = self.draft(&self.graph);
        let is_any = apart(|| draft.is_any(rows, extent)).await;
        let is_any = is_any.map_err(|broken| self.own.told(broken))?;
        self.written = draft.into_written();
        Ok(is_any)
    }

    /// Has a sequence count as `recounting` says, from where it came to on.
    async fn recount(&mut self, recounting: &Recounting) -> Result<(), Unanswered> {
        let (next, [before, after]) = recounting.done(&self.own.latest)?;
        let _latest = self.own.change(|_| Ok::<_, Undeclared>(next))?;
        let onto = |kept| {
            let kept = recounting.kept([&before, &after], kept);
            kept.map_err(|beyond| Fault::Beyond(after, beyond))
        };
        self.graph.hand_on([before, after], onto).await?;
        self.own.dropped.push(before);
        Ok(())
    }

    /// `graph` with what was written so far, which is to go by the latest
    /// catalog.
    fn draft<'g, G: Graph>(&self, graph: &'g G) -> Draft<'g, G> {
        Draft::resumed(graph, self.written.clone()).by(&self.own.latest)
    }
}

impl<S: Shards> Site for Within<'_, '_, S> {
    async fn read(&mut self) -> Result<Arc<Catalog>, Unanswered> {
        Ok(Arc::clone(&self.own.latest))
    }

    async fn change<E: Send>(
        &mut self,
        change: impl Fn(&Catalog) -> Result<Catalog, E> + Send + Sync,
    ) -> Result<Arc<Catalog>, Unanswered>
    where
        Error: From<E>,
    {
        self.own.change(change)
    }

    /// What the transaction writes from here on goes by its latest catalog
    /// anyway, and others hear of that in the end.
    async fn mark(&mut self, _catalog: &Arc<Catalog>) -> Result<(), Unanswered> {
        Ok(())
    }

    async fn tell(&mut self, _catalog: &Arc<Catalog>) -> Result<(), Unanswered> {
        Ok(())
    }

    async fn each(
        &mut self,
        rows: Rows,
        _catalog: &Arc<Catalog>,
        pass: Pass,
    ) -> Result<Greatest, Unanswered> {
        let of = (&*self.own.latest, rows);
        let extent = self.own.extent(rows);
        match pass {
            Pass::Look => {
                let graph = Looked::new(&self.graph);
                let mut draft = self.draft(&graph);
                let greatest = apart(|| draft.adapt(of, extent)).await;
                greatest.map_err(|broken| self.own.told(broken))
            }
            Pass::Adapt => {
                let mut draft = self.draft(&self.graph);
                let greatest = apart(|| draft.adapt(of, extent)).await;
                let greatest = greatest.map_err(|broken| self.own.told(broken))?;
                self.written = draft.into_written();
                Ok(greatest)
            }
        }
    }

    async fn vacate(&mut self, rows: Rows, beside: Dependents) -> Result<Left, Unanswered> {
        if self.own.extent(rows) == Whereabouts::Written {
            let work = Whole::Emptied(BTreeSet::from([rows]), beside);
            self.whole(work).await?;
            return Ok(Left::Nothing);
        }
        self.part_with(&BTreeSet::from([rows]), beside).await?;
        Ok(Left::Rows)
    }

    async fn whole(&mut self, work: Whole) -> Result<(), Unanswered> {
        let mut draft = self.draft(&self.graph);
        let told = |broken| self.own.told(broken);
        match work {
            Whole::Renamed(renaming) => return self.rename(&renaming).await,
            Whole::Recounted(recounting) => return self.recount(&recounting).await,
            Whole::Worked(rows, altered) => {
                let extent = self.own.extent(rows);
                let worked = apart(|| draft.work((rows, &altered), extent)).await;
                worked.map_err(told)?;
            }
            Whole::Emptied(tables, beside) => return apart(|| self.empty(tables, beside)).await,
        }
        self.written = draft.into_written();
        Ok(())
    }

    async fn fill(
        &mut self,
        (id, carriers): (IndexId, Carriers),
        catalog: &Arc<Catalog>,
    ) -> Result<(), Unanswered> {
        let extent = self.own.extent(Rows::under(carriers));
        let mut draft = self.draft(&self.graph);
        let filled = apart(|| draft.fill((id, carriers), extent)).await;
        filled.map_err(|broken| self.own.told(broken))?;
        let written = draft.into_written();
        if catalog
            .sharing(id)
            .is_some_and(|sharing| sharing != Sharing::Many)
        {
            // Whether two have the same is seen once all entries are there.
            let _changes = written.changes().map_err(Broken::from)?;
        }
        self.written = written;
        Ok(())
    }

    async fn end(&mut self, id: IndexId) -> Result<(), Unanswered> {
        let is_new = self.own.base.sharing(id).is_none();
        let gone = |held: &Catalog| {
            if is_new {
                let leaving = held.advance(id, Phase::Leaving)?;
                leaving.advance(id, Phase::Gone)?.forget(id)
            } else {
                // Something else may be called the same in the same transaction.
                held.unname(id)
            }
        };
        match self.own.change(gone) {
            Err(Unanswered::Catalog(Error::Unindexed(Unindexed::Missing(_)))) => return Ok(()),
            changed => {
                let _latest = changed?;
            }
        }
        if !is_new {
            let _more = self.own.ending.insert(id);
        }
        Ok(())
    }

    async fn go_on(&mut self, sequence: Sequence, onward: Onward) -> Result<(), Unanswered> {
        self.graph.go_on(sequence, onward).await
    }

    async fn forget(&mut self, sequences: Vec<Sequence>) -> Result<(), Unanswered> {
        self.own.dropped.extend(sequences);
        Ok(())
    }
}
