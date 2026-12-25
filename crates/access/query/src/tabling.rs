//! How a table comes to be, changes and goes, while everyone reads and
//! writes on (`specs/tables`).
//!
//! It is declared first, and every partition is marked: whoever changes
//! something from there on keeps to it. What was there before is looked
//! through then, which nobody makes worse meanwhile, and only once all of
//! it is as the table says does the table count as such. Each step may be
//! taken again, as for an [index](crate::indexing).

use std::collections::BTreeMap;
use std::sync::Arc;

use futures_util::future::try_join_all;
use oleaph_client::{Moment, Shards, Snapshot, Tries};
use oleaph_gql::{
    Catalog, Column, Defining, Dependents, IndexChange, Key, Mark, More, Otherwise, Part,
    Reference, Rows, Sequence, Sharing, Table, TableChange, Undeclared, Unfit, Unindexed, adapt,
    ends_from,
};
use oleaph_graph::{Ends, GlobalVertexId};
use oleaph_shard::NamespaceId;

use crate::catalogs::{Catalogs, Error};
use crate::indexing::{AT_ONCE, EACH, Indexing, Work};
use crate::numbers;
use crate::unanswered::{Broken, Unanswered};

/// The tables of a namespace, as they are made, changed and dropped.
#[derive(Debug)]
pub(crate) struct Tabling<'shards, S> {
    shards: &'shards S,
    namespace: NamespaceId,
    indexing: Indexing<'shards, S>,
}

impl<'shards, S: Shards> Tabling<'shards, S> {
    /// Those of `namespace` on `shards`.
    pub(crate) const fn new(shards: &'shards S, namespace: NamespaceId) -> Self {
        Self {
            shards,
            namespace,
            indexing: Indexing::new(shards, namespace),
        }
    }

    /// Makes the change that `defining` says.
    ///
    /// # Errors
    ///
    /// [`Unanswered`]: with [`Unanswered::Breach`] when what is there does
    /// not keep to what it declares, which is taken back then.
    pub(crate) async fn change(&self, defining: &Defining) -> Result<(), Unanswered> {
        let catalogs = Catalogs::new(self.shards);
        let mut catalog = catalogs.read(self.namespace).await?;
        let definition = defining.definition(&catalog).map_err(Unfit::from)?;
        let names = definition.names().map_err(Unfit::from)?;
        if !names.is_empty() {
            catalog = catalogs.learn(self.namespace, &names).await?;
        }
        let change = definition.change(&catalog).map_err(Unfit::from)?;
        loop {
            match (self.once(&change).await, change.dependents()) {
                (
                    Err(Unanswered::Catalog(Error::Undeclared(Undeclared::Referred(rows, name)))),
                    Dependents::Go,
                ) => {
                    let gone = self.without(rows, |held| held.unbind(rows, &name)).await;
                    // Someone else may have dropped it.
                    held(gone, Otherwise::Holds)?;
                }
                (done, _) => return done,
            }
        }
    }

    /// Makes `change`, unless something else is in its way.
    async fn once(&self, change: &TableChange) -> Result<(), Unanswered> {
        match change {
            TableChange::Make(rows, table, otherwise) => {
                held(self.make(*rows, table).await, *otherwise)
            }
            TableChange::Widen(rows, column, keys, references, otherwise) => {
                let more = More { keys, references };
                held(self.widen(*rows, column, more).await, *otherwise)
            }
            TableChange::Narrow(rows, column, _, otherwise) => {
                held(self.narrow(*rows, column).await, *otherwise)
            }
            TableChange::Bind(rows, key) => self.bind(*rows, key).await,
            TableChange::Refer(rows, reference) => self.refer(*rows, reference).await,
            TableChange::Unbind(rows, name, _, otherwise) => {
                let gone = self.without(*rows, |held| held.unbind(*rows, name)).await;
                held(gone, *otherwise)
            }
            TableChange::Drop(rows, _, otherwise) => held(self.drop(*rows).await, *otherwise),
            TableChange::Index(change) => self.indexing.change(change).await,
            TableChange::Astray(error, otherwise) => held(Err(error.clone().into()), *otherwise),
        }
    }

    /// Declares `table` of `rows`.
    async fn make(&self, rows: Rows, table: &Table) -> Result<(), Unanswered> {
        let catalog = self.with(|held| held.declare(rows, table)).await?;
        let since = since(&catalog, rows);
        let settled = self.settle(rows, table.keys(), catalog).await;
        let back = |held: &Catalog| held.undeclare(rows, since);
        self.or_back(settled, rows, back).await
    }

    /// Adds `column` to the table of `rows`, and `more` of it.
    async fn widen(&self, rows: Rows, column: &Column, more: More<'_>) -> Result<(), Unanswered> {
        let catalog = self.with(|held| held.widen(rows, column, more)).await?;
        let begun = since(&catalog, rows);
        let settled = self.settle(rows, more.keys, catalog).await;
        let back = |held: &Catalog| {
            if since(held, rows) == begun {
                held.narrow(rows, column.property())
            } else {
                Ok(held.clone())
            }
        };
        self.or_back(settled, rows, back).await
    }

    /// Has no two of `rows` have the same in the columns of `key` from here
    /// on. The index comes first, as if someone made it by itself, so that
    /// the table is told of what holds already.
    async fn bind(&self, rows: Rows, key: &Key) -> Result<(), Unanswered> {
        let catalog = Catalogs::new(self.shards).read(self.namespace).await?;
        match catalog.bind(rows, key) {
            Ok(_) | Err(Undeclared::Unkept(_)) => {}
            Err(error) => return Err(error.into()),
        }
        let before = catalog.index_called(key.name(), None);
        self.indexing
            .keep(key.name(), (rows.carriers(), key.by()))
            .await?;
        let bound = self.with(|held| held.bind(rows, key)).await;
        if bound.is_err() && before.is_none() {
            // Someone else changed the table meanwhile.
            let change = IndexChange::Drop {
                name: key.name().clone(),
                sharing: Some(Sharing::One),
                otherwise: Otherwise::Holds,
            };
            self.indexing.change(&change).await?;
        }
        bound.map(|_| ())
    }

    /// Has each of `rows` that names something by `reference` name what is there
    /// from here on (`specs/references`). Whoever writes keeps to it before the
    /// rows are looked at that there are.
    async fn refer(&self, rows: Rows, reference: &Reference) -> Result<(), Unanswered> {
        let catalog = self.with(|held| held.refer(rows, reference)).await?;
        let begun = since(&catalog, rows);
        let catalog = Arc::new(catalog);
        let settled = async {
            self.indexing.mark(&catalog).await?;
            self.indexing.serve().await?;
            let _greatest = self.each(rows, &catalog, Pass::Look).await?;
            let _settled = self.with(|held| held.settle(rows, begun)).await?;
            Ok(())
        };
        let settled = settled.await;
        let back = |held: &Catalog| {
            if since(held, rows) == begun {
                held.unbind(rows, reference.name())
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
        &self,
        done: Result<(), Unanswered>,
        rows: Rows,
        back: impl Fn(&Catalog) -> Result<Catalog, Undeclared> + Send + Sync,
    ) -> Result<(), Unanswered> {
        if let Err(
            Unanswered::Broken(Broken::Fault(_))
            | Unanswered::Breach { .. }
            | Unanswered::Catalog(Error::Unindexed(Unindexed::Named(_) | Unindexed::Alike(_))),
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
    async fn settle(&self, rows: Rows, keys: &[Key], catalog: Catalog) -> Result<(), Unanswered> {
        let since = since(&catalog, rows);
        let catalog = Arc::new(catalog);
        self.indexing.mark(&catalog).await?;
        // Nothing is written yet, so that nothing is when something there is
        // not as declared.
        let greatest = self.each(rows, &catalog, Pass::Look).await?;
        for (sequence, number) in greatest {
            let of = (self.shards, self.namespace);
            numbers::pass(of, sequence, number).await?;
        }
        for key in keys {
            let by = (rows.carriers(), key.by());
            self.indexing.keep(key.name(), by).await?;
        }
        self.indexing.serve().await?;
        let _greatest = self.each(rows, &catalog, Pass::Adapt).await?;
        let _settled = self.with(|held| held.settle(rows, since)).await?;
        Ok(())
    }

    /// Takes the column `column` off the table of `rows`, with its indexes:
    /// what the rows have there stays theirs, as a property like any other.
    async fn narrow(&self, rows: Rows, column: &Column) -> Result<(), Unanswered> {
        self.without(rows, |held| held.narrow(rows, column.property()))
            .await?;
        self.forget(rows, std::slice::from_ref(column)).await
    }

    /// Lets go of what is kept of the numbers of `columns`, which the table
    /// of `rows` had.
    async fn forget(&self, rows: Rows, columns: &[Column]) -> Result<(), Unanswered> {
        let sequences = columns.iter().filter_map(|column| column.sequence(rows));
        let keys: Vec<_> = sequences.map(numbers::key).collect();
        self.indexing.remove(&keys).await
    }

    /// Drops the table of `rows`, unless it has any.
    async fn drop(&self, rows: Rows) -> Result<(), Unanswered> {
        let catalog = Catalogs::new(self.shards).read(self.namespace).await?;
        if catalog.table(rows).is_some_and(Table::is_begun) {
            // It never held, so whoever has the label does not have it for it.
            let begun = since(&catalog, rows);
            return self.without(rows, |held| held.undeclare(rows, begun)).await;
        }
        let leaving = Arc::new(self.with(|held| held.leave(rows)).await?);
        let begun = since(&leaving, rows);
        self.indexing.mark(&leaving).await?;
        if self.is_occupied(rows).await? {
            let _stays = self.with(|held| held.settle(rows, begun)).await?;
            return Err(Undeclared::Occupied(catalog.called(rows)).into());
        }
        self.without(rows, |held| held.undeclare(rows, begun))
            .await?;
        let columns = leaving.table(rows).map(Table::columns);
        self.forget(rows, columns.unwrap_or_default()).await
    }

    /// Makes `change`, which leaves some indexes of the table of `rows` to
    /// go, and has them gone.
    async fn without(
        &self,
        rows: Rows,
        change: impl Fn(&Catalog) -> Result<Catalog, Undeclared> + Send + Sync,
    ) -> Result<(), Unanswered> {
        let catalog = self.with(change).await?;
        for id in catalog.leaving(rows) {
            self.indexing.end(id).await?;
        }
        // One that went may have found the rows that name others.
        self.indexing.serve().await
    }

    /// The catalog with `change` made to it.
    async fn with(
        &self,
        change: impl Fn(&Catalog) -> Result<Catalog, Undeclared> + Send + Sync,
    ) -> Result<Catalog, Unanswered> {
        let catalogs = Catalogs::new(self.shards);
        Ok(catalogs.table(self.namespace, change).await?)
    }

    /// Whether anything is of the table of `rows`.
    async fn is_occupied(&self, rows: Rows) -> Result<bool, Unanswered> {
        let mut left = vec![roster::<S>(rows)];
        while !left.is_empty() {
            let (pages, rest) = self.indexing.page(&left).await?;
            let vertices: Vec<_> = pages.into_iter().flat_map(|(_, page)| page).collect();
            let is_some = match rows {
                Rows::Nodes(_) => !vertices.is_empty(),
                Rows::Edges(_) => !self.ends(rows, &vertices).await?.is_empty(),
            };
            if is_some {
                return Ok(true);
            }
            left = rest;
        }
        Ok(false)
    }

    /// Goes through all that is of the table of `rows` as `pass` says: the
    /// greatest number that is in a column which numbers them, as far as it
    /// looked at that.
    async fn each(
        &self,
        rows: Rows,
        catalog: &Arc<Catalog>,
        pass: Pass,
    ) -> Result<Greatest, Unanswered> {
        let mut greatest = Greatest::new();
        let mut left = vec![roster::<S>(rows)];
        while !left.is_empty() {
            let (pages, rest) = self.indexing.page(&left).await?;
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
                    self.indexing
                        .carry_out(&work.collect::<Vec<_>>(), catalog)
                        .await
                        .map(|()| Vec::new())
                }
            };
            for (sequence, number) in done.map_err(|error| error.told(catalog))? {
                let most = greatest.entry(sequence).or_insert(number);
                *most = number.max(*most);
            }
            left = rest;
        }
        Ok(greatest)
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
        let mut tries = Tries::default();
        loop {
            let graph = Moment::now(self.shards, self.namespace);
            match adapt(&graph, (catalog, rows), part).await {
                Ok(adapted) => return Ok(adapted.greatest().clone()),
                Err(Broken::Unread(error)) => tries.again(self.shards, error.into()).await?,
                Err(other) => return Err(other.into()),
            }
        }
    }

    /// The ends of the edges of the table of `rows` that leave `vertices`.
    async fn ends(&self, rows: Rows, vertices: &[GlobalVertexId]) -> Result<Vec<Ends>, Unanswered> {
        let Rows::Edges(label) = rows else {
            return Ok(Vec::new());
        };
        let mut tries = Tries::default();
        loop {
            let graph = Moment::now(self.shards, self.namespace);
            match ends_from(&graph, label, vertices).await {
                Ok(ends) => return Ok(ends.into_iter().collect()),
                Err(Broken::Unread(error)) => tries.again(self.shards, error.into()).await?,
                Err(other) => return Err(other.into()),
            }
        }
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
                | Undeclared::NoKey(_),
            ))),
            Otherwise::Holds,
        ) => Ok(()),
        (done, _) => done,
    }
}

/// The greatest number that a row has already, by where new ones come from.
type Greatest = BTreeMap<Sequence, i64>;

/// What is done with each row of a table that is new.
#[derive(Debug, Clone, Copy)]
enum Pass {
    /// It is looked at.
    Look,
    /// It is made to keep to the table.
    Adapt,
}

/// What lists the vertices that `rows` are, or may leave.
const fn roster<S: Shards>(rows: Rows) -> oleaph_graph::Roster {
    Snapshot::<S>::roster(match rows {
        Rows::Nodes(label) => Some(label),
        Rows::Edges(_) => None,
    })
}

/// The mark that tells what the table of `rows` is at in `catalog` from what
/// it was at before and may be again.
fn since(catalog: &Catalog, rows: Rows) -> Mark {
    let table = catalog.table(rows);
    table.map_or_else(Mark::default, Table::since)
}
