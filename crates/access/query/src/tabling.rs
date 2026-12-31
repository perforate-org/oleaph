//! How a table comes to be, changes and goes, while everyone reads and
//! writes on (`specs/tables`).
//!
//! It is declared first, and every partition that has something is marked:
//! whoever changes something from there on keeps to it. What was there before is looked
//! through then, which nobody makes worse meanwhile, and only once all of
//! it is as the table says does the table count as such. Each step may be
//! taken again, as for an [index](crate::indexing).

use std::collections::BTreeSet;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use oleaph_data::PropertyId;
use oleaph_gql::{
    Alteration, Binds, Catalog, Column, Condition, Defining, Definition, Dependents, Fault,
    IndexChange, Key, Mark, More, Name, Occasion, Openness, Otherwise, Reference, Relabelling,
    Renaming, Rows, Sequence, Table, TableChange, Undeclared, Unfit, Unindexed, adopted,
    unenumerated,
};

use crate::catalogs::Error;
use crate::indexing::Indexing;
use crate::numbers::Onward;
use crate::site::{Pass, Site, Whole};
use crate::unanswered::{Broken, Unanswered};

/// The tables of a space, as they are made, changed and dropped.
#[derive(Debug)]
pub(crate) struct Tabling<L> {
    indexing: Indexing<L>,
    /// When all is changed, and by whom.
    occasion: Occasion,
}

impl<L: Site> Tabling<L> {
    /// Those of `site`, which are changed on that `occasion`.
    pub(crate) const fn new(site: L, occasion: Occasion) -> Self {
        Self {
            indexing: Indexing::new(site),
            occasion,
        }
    }

    /// Where they were changed.
    pub(crate) fn into_site(self) -> L {
        self.indexing.into_site()
    }

    /// What `defining` says of the tables that there are.
    pub(crate) async fn definition(
        &mut self,
        defining: &Defining,
    ) -> Result<Definition, Unanswered> {
        let catalog = self.read().await?;
        Ok(Definition::of(defining, &catalog).map_err(Unfit::from)?)
    }

    /// Makes the changes that `definition` says, one after another.
    ///
    /// # Errors
    ///
    /// [`Unanswered`]: with [`Unanswered::Breach`] when what is there does
    /// not keep to what it declares, which is taken back then.
    pub(crate) async fn change(&mut self, definition: &Definition) -> Result<(), Unanswered> {
        let names = definition.names().map_err(Unfit::from)?;
        if !names.is_empty() {
            let _latest = self.with(|held| held.learn(&names)).await?;
        }
        let together = definition.together(&*self.read().await?)?;
        if !together.is_empty() {
            for change in &together {
                self.one(change, &together).await?;
            }
            return Ok(());
        }
        for piece in definition.pieces() {
            let catalog = self.read().await?;
            let change = piece.change(&catalog)?;
            self.one(&change, &[]).await?;
        }
        Ok(())
    }

    /// Makes `change`, and what is in its way go if it says so or if that is
    /// `together` with it.
    async fn one(
        &mut self,
        change: &TableChange,
        together: &[TableChange],
    ) -> Result<(), Unanswered> {
        let mut cleared = None;
        loop {
            let done = self.once(change).await;
            if let Some(first) = self.first(&done, together).await? {
                Box::pin(self.one(first, together)).await?;
                continue;
            }
            if let Err(Unanswered::Catalog(Error::Undeclared(why))) = &done
                && cleared.replace(why.clone()).as_ref() == Some(why)
            {
                // It went already: whoever puts it back means to keep it.
                return done;
            }
            match (done, change.dependents()) {
                (
                    Err(Unanswered::Catalog(Error::Undeclared(Undeclared::Referred(rows, name)))),
                    dependents,
                ) if dependents == Dependents::Go
                    || together.iter().any(|other| other.is_of_table(rows)) =>
                {
                    let gone = self.without(rows, |held| held.unbind(rows, &name)).await;
                    // Someone else may have dropped it.
                    held(gone, Otherwise::Holds)?;
                }
                (
                    Err(Unanswered::Catalog(Error::Undeclared(Undeclared::Numbering(name)))),
                    Dependents::Go,
                ) => {
                    let unnumber = |held: &Catalog| Ok::<_, Undeclared>(held.unnumber(&name));
                    let _latest = self.with(unnumber).await?;
                }
                (
                    Err(Unanswered::Catalog(Error::Undeclared(Undeclared::Viewed(name)))),
                    Dependents::Go,
                ) => {
                    let held = self.read().await?;
                    let (goes, holds) = (Dependents::Go, Otherwise::Holds);
                    let gone = held.rows_called(&name).map_or_else(
                        || TableChange::Unshow(name.clone(), goes, holds),
                        |rows| TableChange::Drop(rows, goes, holds),
                    );
                    Box::pin(self.one(&gone, &[])).await?;
                }
                (
                    Err(Unanswered::Catalog(Error::Undeclared(Undeclared::Confined(name)))),
                    Dependents::Go,
                ) => {
                    let (goes, holds) = (Dependents::Go, Otherwise::Holds);
                    let gone = TableChange::Unenumerate(name, goes, holds);
                    Box::pin(self.one(&gone, &[])).await?;
                }
                (
                    Err(Unanswered::Catalog(Error::Undeclared(Undeclared::Typed(_, of, _)))),
                    Dependents::Go,
                ) => self.lose(of).await?,
                (done, _) => return done,
            }
        }
    }

    /// Has the table of the rows that `of` begins with be without the column for the
    /// property that it ends with, and without what needs that.
    async fn lose(&mut self, of: (Rows, PropertyId)) -> Result<(), Unanswered> {
        let (rows, property) = of;
        let catalog = self.read().await?;
        let table = catalog.table(rows);
        let Some((table, column)) = table.and_then(|table| Some((table, table.column(property)?)))
        else {
            return Ok(());
        };
        let (goes, holds) = (Dependents::Go, Otherwise::Holds);
        let gone = if table.openness().is_of_query() {
            TableChange::Drop(rows, goes, holds)
        } else {
            TableChange::Narrow(rows, column.clone(), goes, holds)
        };
        Box::pin(self.one(&gone, &[])).await
    }

    /// The change, of those that go `together`, to make before the one that
    /// came to `done`.
    async fn first<'c>(
        &mut self,
        done: &Result<(), Unanswered>,
        together: &'c [TableChange],
    ) -> Result<Option<&'c TableChange>, Unanswered> {
        let Err(Unanswered::Catalog(Error::Undeclared(why))) = done else {
            return Ok(None);
        };
        if together.is_empty() {
            return Ok(None);
        }
        let catalog = self.read().await?;
        Ok(together.iter().find(|one| one.goes_first(why, &catalog)))
    }

    /// Makes `change`, unless something else is in its way. Each kind is a future
    /// of its own on the heap, put there before any runs: together they would take
    /// a tenth of a thread's stack where the compiler does not optimize.
    fn once<'a>(&'a mut self, change: &'a TableChange) -> BoxFuture<'a, Result<(), Unanswered>> {
        match change {
            TableChange::Make(rows, table, otherwise) => {
                Box::pin(async move { held(self.make(*rows, table).await, *otherwise) })
            }
            TableChange::Widen(rows, column, more, otherwise) => {
                Box::pin(async move { held(self.widen(*rows, column, more).await, *otherwise) })
            }
            TableChange::Narrow(rows, column, _, otherwise) => {
                Box::pin(async move { held(self.narrow(*rows, column).await, *otherwise) })
            }
            TableChange::Alter(rows, altered) => Box::pin(self.alter(*rows, altered)),
            TableChange::Bind(rows, key) => Box::pin(self.bind(*rows, key, None)),
            TableChange::Refer(rows, reference) => Box::pin(self.refer(*rows, reference)),
            TableChange::Require(rows, condition) => Box::pin(self.require(*rows, condition)),
            TableChange::Prove(rows, name) => Box::pin(self.prove(*rows, name)),
            TableChange::Adopt(rows, key, index) => Box::pin(self.bind(*rows, key, Some(index))),
            TableChange::Unbind(rows, name, _, otherwise) => Box::pin(async move {
                let gone = self.without(*rows, |held| held.unbind(*rows, name)).await;
                held(gone, *otherwise)
            }),
            TableChange::Drop(rows, _, otherwise) => {
                Box::pin(async move { held(self.drop(*rows).await, *otherwise) })
            }
            TableChange::Index(change) => Box::pin(self.indexing.change(change)),
            TableChange::Count(name, separate, otherwise) => Box::pin(async move {
                let made = self.with(|held| held.count(name, separate)).await;
                held(made.map(|_| ()), *otherwise)
            }),
            TableChange::Own(name, owner) => self.made(|held| held.own(name, *owner)),
            TableChange::Restart(sequence, number) => Box::pin(async move {
                if !sequence.admits(*number) {
                    return Err(Broken::Fault(Fault::Beyond(*sequence, *number)).into());
                }
                self.site().go_on(*sequence, Onward::With(*number)).await
            }),
            TableChange::Recount(recounting) => Box::pin(async move {
                let work = Whole::Recounted(recounting.as_ref().clone());
                self.site().whole(work).await
            }),
            TableChange::Uncount(name, _, otherwise) => Box::pin(async move {
                let before = self.read().await?;
                let gone = self.with(|held| held.uncount(name)).await;
                held(gone.map(|_| ()), *otherwise)?;
                self.forget(&before).await
            }),
            TableChange::Show(name, view, instead) => {
                self.viewed(|held| held.show(name, view, *instead))
            }
            TableChange::Fill(rows, view, openness) => {
                self.made(|held| held.fill(*rows, view)?.open(*rows, *openness))
            }
            TableChange::Blank(rows) => Box::pin(async move {
                self.blank(*rows).await?;
                let _latest = self.with(|held| held.open(*rows, Openness::Blank)).await?;
                Ok(())
            }),
            TableChange::Unshow(name, _, otherwise) => {
                Box::pin(
                    async move { held(self.viewed(|held| held.unshow(name)).await, *otherwise) },
                )
            }
            TableChange::Enumerate(name, labels) => self.made(|held| held.enumerate(name, labels)),
            TableChange::Confine(name, domain) => self.made(|held| held.confine(name, domain)),
            TableChange::Relabel(change) => {
                Box::pin(async move { held(self.relabel(change).await, change.otherwise()) })
            }
            TableChange::Unenumerate(name, _, otherwise) => Box::pin(async move {
                held(
                    self.viewed(|held| unenumerated(held, name)).await,
                    *otherwise,
                )
            }),
            TableChange::Rename(change) => Box::pin(self.rename(change)),
            TableChange::House(name, otherwise) => Box::pin(async move {
                let made = self.with(|held| held.house(name)).await;
                held(made.map(|_| ()), *otherwise)
            }),
            TableChange::Unhouse(name, _, otherwise) => Box::pin(async move {
                let gone = self.with(|held| held.unhouse(name)).await;
                held(gone.map(|_| ()), *otherwise)
            }),
            TableChange::Empty(tables, sequences) => Box::pin(self.empty(tables, sequences)),
            TableChange::Remark(subject, text) => {
                self.made(|held| held.remark(subject, text.as_deref()))
            }
            TableChange::Astray(error, otherwise) => {
                Box::pin(async move { held(Err(error.clone().into()), *otherwise) })
            }
        }
    }

    /// Makes `change` to what the space declares.
    fn made<'a>(
        &'a mut self,
        change: impl Fn(&Catalog) -> Result<Catalog, Undeclared> + Send + Sync + 'a,
    ) -> BoxFuture<'a, Result<(), Unanswered>> {
        Box::pin(async move { self.with(change).await.map(|_| ()) })
    }

    /// Makes `change` to the views, and has everyone hear of it who may have
    /// read what is another thing by now.
    fn viewed<'a>(
        &'a mut self,
        change: impl Fn(&Catalog) -> Result<Catalog, Undeclared> + Send + Sync + 'a,
    ) -> BoxFuture<'a, Result<(), Unanswered>> {
        Box::pin(async move {
            let latest = self.with(change).await?;
            self.site().mark(&latest).await
        })
    }

    /// Has an enumerated type be as `change` says, and the rows that have labels of
    /// it.
    async fn relabel(&mut self, change: &Relabelling) -> Result<(), Unanswered> {
        self.viewed(|held| change.begun(held)).await?;
        let begun = self.read().await?;
        for (rows, altered) in change.columns(&begun) {
            self.alter(rows, &altered).await?;
        }
        self.viewed(|held| change.done(held)).await
    }

    /// Has something be called as `change` says. What had the name before without
    /// being declared goes without one, which nothing may be of then.
    async fn rename(&mut self, change: &Renaming) -> Result<(), Unanswered> {
        let held = self.read().await?;
        for (rows, name) in change.displaced(&held)? {
            if self.site().is_occupied(rows).await? {
                return Err(Undeclared::Occupied(name).into());
            }
        }
        self.site().whole(Whole::Renamed(change.clone())).await
    }

    /// Has none of `tables` have a row, and `sequences` begin again.
    async fn empty(
        &mut self,
        tables: &BTreeSet<Rows>,
        sequences: &[Sequence],
    ) -> Result<(), Unanswered> {
        self.site().whole(Whole::Emptied(tables.clone())).await?;
        for sequence in sequences {
            let first = Onward::With(sequence.steps().start());
            self.site().go_on(*sequence, first).await?;
        }
        Ok(())
    }

    /// Has the table of `rows`, which a query fills, have no row, and take some.
    async fn blank(&mut self, rows: Rows) -> Result<(), Unanswered> {
        let _latest = self.with(|held| held.open(rows, Openness::Strict)).await?;
        let work = Whole::Emptied(BTreeSet::from([rows]));
        Box::pin(self.site().whole(work)).await
    }

    /// Declares `table` of `rows`.
    async fn make(&mut self, rows: Rows, table: &Table) -> Result<(), Unanswered> {
        let catalog = self.with(|held| held.declare(rows, table)).await?;
        let since = since(&catalog, rows);
        let settled = self.settle(rows, table.keys(), &catalog).await;
        let back = |held: &Catalog| held.undeclare(rows, since);
        self.or_back(settled, rows, back).await
    }

    /// Adds `column` to the table of `rows`, and `more` of it.
    async fn widen(&mut self, rows: Rows, column: &Column, more: &More) -> Result<(), Unanswered> {
        let column = (column, &self.occasion.clone());
        let catalog = self.with(|held| held.widen(rows, column, more)).await?;
        let begun = since(&catalog, rows);
        let settled = self.settle(rows, &more.keys, &catalog).await;
        let back = |held: &Catalog| {
            if since(held, rows) == begun {
                held.narrow(rows, column.0.property())
            } else {
                Ok(held.clone())
            }
        };
        self.or_back(settled, rows, back).await
    }

    /// Has a column of `rows` be what `altered` has it be. Where that asks more of the rows, whoever writes keeps to it before those are
    /// looked at that there are.
    async fn alter(&mut self, rows: Rows, altered: &Alteration) -> Result<(), Unanswered> {
        let before = self.read().await?;
        if altered.is_worked() {
            let work = Whole::Worked(rows, Box::new(altered.clone()));
            self.site().whole(work).await?;
        }
        let catalog = self.with(|held| held.alter(rows, altered)).await?;
        let begun = since(&catalog, rows);
        let done = if catalog.table(rows).is_some_and(Table::is_settled) {
            self.site().mark(&catalog).await
        } else {
            self.settle(rows, &[], &catalog).await
        };
        let back = |held: &Catalog| {
            if since(held, rows) == begun {
                held.alter(rows, &altered.back())
            } else {
                Ok(held.clone())
            }
        };
        self.or_back(done, rows, back).await?;
        self.forget(&before).await
    }

    /// Has no two of `rows` have the same in the columns of `key` from here
    /// on, and each have something there if it is the primary one. The index
    /// called `there` sees to that, or else one that is made.
    async fn bind(
        &mut self,
        rows: Rows,
        key: &Key,
        there: Option<&Name>,
    ) -> Result<(), Unanswered> {
        let catalog = self.read().await?;
        let table = catalog.table(rows);
        let lax = table.into_iter().flat_map(|table| table.lax(key));
        let lax: Vec<_> = lax
            .map(|column| Alteration::new([column.clone(), column.required()]))
            .collect();
        if let Err(error @ Undeclared::Keyed(_)) = catalog.bind(rows, key) {
            return Err(error.into());
        }
        let mut bound = Ok(());
        for altered in &lax {
            bound = self.alter(rows, altered).await;
            if bound.is_err() {
                break;
            }
        }
        if bound.is_ok() {
            bound = if let Some(index) = there {
                let adopted = self.with(|held| adopted(held, (rows, key), index)).await;
                adopted.map(|_| ())
            } else {
                self.bind_all(rows, key).await
            };
        }
        if bound.is_err() {
            self.unalter(rows, &lax).await?;
        }
        bound
    }

    /// Has the columns of `rows` be what they were before each of `altered`, where
    /// they are what they were to be.
    async fn unalter(&mut self, rows: Rows, altered: &[Alteration]) -> Result<(), Unanswered> {
        for one in altered {
            let to = one.back();
            let back = self.with(|held| held.alter(rows, &to)).await;
            match back {
                // Someone else changed it meanwhile.
                Ok(_) | Err(Unanswered::Catalog(Error::Undeclared(_))) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// As [`Self::bind`], where each row has something in the columns that it is
    /// to. The index comes first, as if someone made it by itself, so that the
    /// table is told of what holds already.
    async fn bind_all(&mut self, rows: Rows, key: &Key) -> Result<(), Unanswered> {
        let catalog = self.read().await?;
        match catalog.bind(rows, key) {
            Ok(_) | Err(Undeclared::Unkept(_)) => {}
            Err(error) => return Err(error.into()),
        }
        let before = catalog.index_called(key.name(), None);
        self.indexing.keep(rows.carriers(), key).await?;
        let bound = self.with(|held| held.bind(rows, key)).await;
        if bound.is_err() && before.is_none() {
            // Someone else changed the table meanwhile.
            let change = IndexChange::Drop {
                name: key.name().clone(),
                finds: Some(key.sharing().into()),
                otherwise: Otherwise::Holds,
            };
            self.indexing.change(&change).await?;
        }
        bound.map(|_| ())
    }

    /// Has each of `rows` that names something by `reference` name what is there
    /// from here on (`specs/references`). Whoever writes keeps to it before the
    /// rows are looked at that there are.
    async fn refer(&mut self, rows: Rows, reference: &Reference) -> Result<(), Unanswered> {
        let catalog = self.with(|held| held.refer(rows, reference)).await?;
        let back = |held: &Catalog| held.unbind(rows, reference.name());
        self.hold(rows, back, &catalog).await
    }

    /// Has no row of `rows` for which `condition` is false from here on, as
    /// [`Self::refer`] does.
    async fn require(&mut self, rows: Rows, condition: &Condition) -> Result<(), Unanswered> {
        let catalog = self.with(|held| held.require(rows, condition)).await?;
        let back = |held: &Catalog| held.unbind(rows, condition.name());
        self.hold(rows, back, &catalog).await
    }

    /// Has all of `rows` keep to the constraint `name` of their table, which those
    /// do that were written since it was declared.
    async fn prove(&mut self, rows: Rows, name: &Name) -> Result<(), Unanswered> {
        let catalog = self.with(|held| held.prove(rows, name, Binds::All)).await?;
        if catalog.table(rows).is_some_and(Table::is_settled) {
            return Ok(());
        }
        let back = |held: &Catalog| held.prove(rows, name, Binds::Written);
        self.hold(rows, back, &catalog).await
    }

    /// Has the constraint of the table of `rows` hold that is coming in `catalog`
    /// and changes no row, or else what `back` makes of that. Where it binds only
    /// what is written, there is nothing to look at.
    async fn hold(
        &mut self,
        rows: Rows,
        back: impl Fn(&Catalog) -> Result<Catalog, Undeclared> + Send + Sync,
        catalog: &Arc<Catalog>,
    ) -> Result<(), Unanswered> {
        let begun = since(catalog, rows);
        let settled = async {
            self.site().mark(catalog).await?;
            self.indexing.serve().await?;
            if catalog.table(rows).is_some_and(Table::is_unproven) {
                let _greatest = self.site().each(rows, catalog, Pass::Look).await?;
            }
            self.settled(rows, begun).await
        };
        let settled = settled.await;
        let back = |held: &Catalog| {
            if since(held, rows) == begun {
                back(held)
            } else {
                Ok(held.clone())
            }
        };
        self.or_back(settled, rows, back).await
    }

    /// `done`, once `back` took back what was begun of the table of `rows`,
    /// if it came to nothing for what is there. When a shard was out of
    /// reach, it is to be tried again.
    async fn or_back(
        &mut self,
        done: Result<(), Unanswered>,
        rows: Rows,
        back: impl Fn(&Catalog) -> Result<Catalog, Undeclared> + Send + Sync,
    ) -> Result<(), Unanswered> {
        if let Err(
            Unanswered::Broken(Broken::Fault(_))
            | Unanswered::Breach { .. }
            | Unanswered::Taken(_)
            | Unanswered::Catalog(Error::Unindexed(Unindexed::Named(_))),
        ) = &done
        {
            match self.without(rows, back).await {
                // Someone else took it back, and maybe began another.
                Ok(()) | Err(Unanswered::Catalog(Error::Undeclared(_))) => {}
                Err(error) => return Err(error),
            }
        }
        done
    }

    /// Has the table of `rows` hold, whose `keys` are new in `catalog`.
    async fn settle(
        &mut self,
        rows: Rows,
        keys: &[Key],
        catalog: &Arc<Catalog>,
    ) -> Result<(), Unanswered> {
        let since = since(catalog, rows);
        self.site().mark(catalog).await?;
        // Nothing is written yet, so that nothing is when something there is
        // not as declared.
        let greatest = self.site().each(rows, catalog, Pass::Look).await?;
        for (sequence, number) in greatest {
            self.site().go_on(sequence, Onward::Past(number)).await?;
        }
        for key in keys {
            self.indexing.keep(rows.carriers(), key).await?;
        }
        self.indexing.serve().await?;
        let _greatest = self.site().each(rows, catalog, Pass::Adapt).await?;
        self.settled(rows, since).await
    }

    /// Has the table of `rows` hold, as all of them were found to be as it says
    /// since it `begun` to ask that.
    async fn settled(&mut self, rows: Rows, begun: Mark) -> Result<(), Unanswered> {
        let settled = self.with(|held| held.settle(rows, begun)).await?;
        // A query goes by the table where the graph says that it holds.
        self.site().tell(&settled).await
    }

    /// Takes the column `column` off the table of `rows`, with its indexes:
    /// what the rows have there stays theirs, as a property like any other.
    async fn narrow(&mut self, rows: Rows, column: &Column) -> Result<(), Unanswered> {
        let before = self.read().await?;
        self.without(rows, |held| held.narrow(rows, column.property()))
            .await?;
        self.forget(&before).await
    }

    /// Lets go of what is kept of the sequences that were there `before` and
    /// are no more.
    async fn forget(&mut self, before: &Catalog) -> Result<(), Unanswered> {
        let latest = self.read().await?;
        let gone: Vec<_> = before.sequences_without(&latest).collect();
        if gone.is_empty() {
            return Ok(());
        }
        self.site().forget(gone).await
    }

    /// Drops the table of `rows`, unless it has any that no query could say again.
    async fn drop(&mut self, rows: Rows) -> Result<(), Unanswered> {
        let mut catalog = self.read().await?;
        let table = catalog.table(rows);
        if table.is_some_and(|table| table.openness().is_of_query()) {
            // What has to stay for another is told before any row goes.
            let _left = catalog.leave(rows).map_err(Error::from)?;
            self.blank(rows).await?;
            catalog = self.read().await?;
        }
        if catalog.table(rows).is_some_and(Table::is_begun) {
            // It never held, so whoever has the label does not have it for it.
            let begun = since(&catalog, rows);
            return self.without(rows, |held| held.undeclare(rows, begun)).await;
        }
        let leaving = self.with(|held| held.leave(rows)).await?;
        let begun = since(&leaving, rows);
        self.site().mark(&leaving).await?;
        if self.site().is_occupied(rows).await? {
            self.settled(rows, begun).await?;
            return Err(Undeclared::Occupied(catalog.called(rows)).into());
        }
        self.without(rows, |held| held.undeclare(rows, begun))
            .await?;
        self.forget(&catalog).await
    }

    /// Makes `change`, which leaves some indexes of the table of `rows` to
    /// go, and has them gone.
    async fn without(
        &mut self,
        rows: Rows,
        change: impl Fn(&Catalog) -> Result<Catalog, Undeclared> + Send + Sync,
    ) -> Result<(), Unanswered> {
        let catalog = self.with(change).await?;
        for id in catalog.leaving(rows) {
            self.site().end(id).await?;
        }
        // One that went may have found the rows that name others.
        self.indexing.serve().await
    }

    /// The catalog with `change` made to it.
    ///
    /// Boxed, as many of these are within the poll of one future, which would
    /// take a megabyte of the stack without optimization.
    fn with<'a, E: Send + 'a>(
        &'a mut self,
        change: impl Fn(&Catalog) -> Result<Catalog, E> + Send + Sync + 'a,
    ) -> BoxFuture<'a, Result<Arc<Catalog>, Unanswered>>
    where
        Error: From<E>,
    {
        Box::pin(self.site().change(change))
    }

    /// The catalog as it is now.
    async fn read(&mut self) -> Result<Arc<Catalog>, Unanswered> {
        self.site().read().await
    }

    /// Where the tables are.
    const fn site(&mut self) -> &mut L {
        self.indexing.site()
    }
}

/// What a change comes to that was `done`, where there may have been nothing
/// to do.
fn held(done: Result<(), Unanswered>, otherwise: Otherwise) -> Result<(), Unanswered> {
    match (done, otherwise) {
        (
            Err(Unanswered::Catalog(Error::Undeclared(
                Undeclared::Exists(_)
                | Undeclared::Missing(_)
                | Undeclared::ColumnExists(_)
                | Undeclared::NoColumn(_)
                | Undeclared::NoKey(_)
                | Undeclared::NoIndex(_)
                | Undeclared::SequenceExists(_)
                | Undeclared::NoSequence(_)
                | Undeclared::ViewExists(_)
                | Undeclared::NoView(_)
                | Undeclared::NoType(_)
                | Undeclared::SchemaExists(_)
                | Undeclared::NoSchema(_)
                | Undeclared::LabelExists(_),
            ))),
            Otherwise::Holds,
        ) => Ok(()),
        (done, _) => done,
    }
}

/// The mark that tells what the table of `rows` is at in `catalog` from what
/// it was at before and may be again.
fn since(catalog: &Catalog, rows: Rows) -> Mark {
    let table = catalog.table(rows);
    table.map_or_else(Mark::default, Table::since)
}
